//! Files opened in Explorer's separate text editor window.
use crate::text::Text;
use std::path::Path;
use std::{
    fs,
    io::{self, Read, Write},
    ops::Range,
    path::PathBuf,
};

pub const MAX_BYTES: usize = 16 * 1024 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}
impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
        }
    }
    pub fn decode(bytes: &[u8]) -> io::Result<(Self, String)> {
        if bytes.len() > MAX_BYTES {
            return Err(io::Error::other("The editor supports files up to 16 MB."));
        }
        if bytes.starts_with(&[0xff, 0xfe, 0, 0]) || bytes.starts_with(&[0, 0, 0xfe, 0xff]) {
            return Err(io::Error::other(
                "UTF-32 is unsupported; convert this file to UTF-8 first.",
            ));
        }
        let (encoding, body) = if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
            (Self::Utf8Bom, &bytes[3..])
        } else if bytes.starts_with(&[0xff, 0xfe]) {
            (Self::Utf16Le, &bytes[2..])
        } else if bytes.starts_with(&[0xfe, 0xff]) {
            (Self::Utf16Be, &bytes[2..])
        } else {
            (Self::Utf8, bytes)
        };
        let invalid = || {
            io::Error::other(
                "This is not valid UTF-8 or BOM-marked UTF-16 text. Use Open externally.",
            )
        };
        let text = match encoding {
            Self::Utf8 | Self::Utf8Bom => {
                String::from_utf8(body.to_vec()).map_err(|_| invalid())?
            }
            Self::Utf16Le | Self::Utf16Be => {
                if body.len() % 2 != 0 {
                    return Err(invalid());
                }
                let units: Vec<_> = body
                    .chunks_exact(2)
                    .map(|b| {
                        if encoding == Self::Utf16Le {
                            u16::from_le_bytes([b[0], b[1]])
                        } else {
                            u16::from_be_bytes([b[0], b[1]])
                        }
                    })
                    .collect();
                String::from_utf16(&units).map_err(|_| invalid())?
            }
        };
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r' | '\u{c}'))
        {
            return Err(io::Error::other(
                "This appears to be a binary file and cannot be edited as text.",
            ));
        }
        Ok((encoding, text))
    }
    pub fn encode(self, text: &str) -> io::Result<Vec<u8>> {
        let mut bytes = match self {
            Self::Utf8 => Vec::new(),
            Self::Utf8Bom => vec![0xef, 0xbb, 0xbf],
            Self::Utf16Le => vec![0xff, 0xfe],
            Self::Utf16Be => vec![0xfe, 0xff],
        };
        match self {
            Self::Utf8 | Self::Utf8Bom => bytes.extend(text.as_bytes()),
            Self::Utf16Le | Self::Utf16Be => {
                for unit in text.encode_utf16() {
                    bytes.extend(if self == Self::Utf16Le {
                        unit.to_le_bytes()
                    } else {
                        unit.to_be_bytes()
                    });
                }
            }
        }
        if bytes.len() > MAX_BYTES {
            return Err(io::Error::other(
                "The document exceeds the editor's 16 MB limit.",
            ));
        }
        Ok(bytes)
    }
}
fn read(path: &Path) -> io::Result<Vec<u8>> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("Choose a regular text file."));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "macos")]
    options.custom_flags(0x100 | 0x4); // O_NOFOLLOW | O_NONBLOCK: never wait on a substituted FIFO.
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Choose a regular text file."));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::other(
            "The editor supports files up to 16 MB. Use Open externally for larger files.",
        ));
    }
    Ok(bytes)
}
pub struct Document {
    pub path: PathBuf,
    pub encoding: Encoding,
    pub newline: &'static str,
    pub buffer: Buffer,
    saved: String,
    disk: Vec<u8>,
    identity: (u64, u64),
    recovery_conflict: bool,
    recovery_base: Option<u64>,
}
impl Document {
    pub fn open(path: &Path) -> io::Result<Self> {
        let path = fs::canonicalize(path)?;
        let identity = identity(&path)?;
        let disk = read(&path)?;
        let (encoding, saved) = Encoding::decode(&disk)?;
        let newline = saved
            .find(['\r', '\n'])
            .map(|i| {
                if saved[i..].starts_with("\r\n") {
                    "\r\n"
                } else if saved[i..].starts_with('\r') {
                    "\r"
                } else {
                    "\n"
                }
            })
            .unwrap_or("\n");
        Ok(Self {
            path,
            encoding,
            newline,
            buffer: Buffer::new(saved.clone()),
            saved,
            disk,
            identity,
            recovery_conflict: false,
            recovery_base: None,
        })
    }
    pub fn dirty(&self) -> bool {
        self.buffer.text.value != self.saved
    }
    pub fn recovery_base_fingerprint(&self) -> u64 {
        self.recovery_base
            .unwrap_or_else(|| crate::recovery::fingerprint(&self.disk))
    }
    pub fn from_recovery(snapshot: crate::recovery::Snapshot) -> io::Result<Self> {
        let mut document = match Self::open(&snapshot.path) {
            Ok(d) => d,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self {
                path: snapshot.path.clone(),
                encoding: snapshot.encoding,
                newline: if snapshot.text.contains("\r\n") {
                    "\r\n"
                } else {
                    "\n"
                },
                buffer: Buffer::new(String::new()),
                saved: String::new(),
                disk: Vec::new(),
                identity: (0, 0),
                recovery_conflict: false,
                recovery_base: None,
            },
            Err(error) => return Err(error),
        };
        document.recovery_conflict =
            document.path.exists() && crate::recovery::fingerprint(&document.disk) != snapshot.base;
        document.encoding = snapshot.encoding;
        document.recovery_base = Some(snapshot.base);
        document.buffer = Buffer::new(snapshot.text);
        Ok(document)
    }
    pub fn recovery_conflict(&self) -> bool {
        self.recovery_conflict
    }
    pub fn save(&mut self) -> io::Result<()> {
        let path = self.path.clone();
        if self.recovery_conflict {
            return Err(io::Error::other(
                "The original changed since recovery. Use Save As to keep both versions.",
            ));
        }
        self.write(&path, !path.try_exists()?)
    }
    /// Save As requires a new destination; replacing another file is deliberately
    /// explicit and is handled by choosing/opening that file first.
    pub fn save_as(&mut self, path: &Path) -> io::Result<()> {
        if path == self.path {
            return self.save();
        }
        self.write(path, true)
    }
    fn write(&mut self, path: &Path, new: bool) -> io::Result<()> {
        let bytes = self.encoding.encode(&self.buffer.text.value)?;
        if !new && (identity(path)? != self.identity || read(path)? != self.disk) {
            return Err(io::Error::other(
                "This file changed on disk. Reload it, or use Save As to keep your edits.",
            ));
        }
        if !new && !self.dirty() {
            return Ok(());
        }
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Missing destination folder"))?;
        let stage = crate::fs::PrivateStage::new(parent, "editor")?;
        let payload = stage.path.join("text");
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&payload)?;
        output.write_all(&bytes)?;
        if !new {
            let permissions = fs::metadata(path)?.permissions();
            if permissions.readonly() {
                return Err(io::Error::other(
                    "This file is read-only. Use Save As to save an editable copy.",
                ));
            }
            copy_metadata(path, &payload)?;
            fs::set_permissions(&payload, permissions)?;
        }
        output.sync_all()?;
        if new {
            crate::fs::rename_exclusive(&payload, path)?;
        } else {
            if identity(path)? != self.identity || read(path)? != self.disk {
                return Err(io::Error::other(
                    "This file changed while saving. Use Save As to keep your edits.",
                ));
            }
            fs::rename(&payload, path)?;
        }
        self.path = fs::canonicalize(path)?;
        self.identity = identity(&self.path)?;
        self.disk = bytes;
        self.saved = self.buffer.text.value.clone();
        self.recovery_conflict = false;
        self.recovery_base = None;
        Ok(())
    }
}
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
};
fn identity(path: &Path) -> io::Result<(u64, u64)> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(io::Error::other(
            "The file was replaced with a folder or symlink. Reload it first.",
        ));
    }
    Ok((metadata.dev(), metadata.ino()))
}
#[cfg(target_os = "macos")]
fn copy_metadata(from: &Path, to: &Path) -> io::Result<()> {
    unsafe extern "C" {
        fn copyfile(
            from: *const std::ffi::c_char,
            to: *const std::ffi::c_char,
            state: *mut std::ffi::c_void,
            flags: u32,
        ) -> i32;
    }
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // Preserve ACLs and extended attributes (Finder tags, quarantine, etc.) while
    // allowing the content's modification time to reflect this save.
    if unsafe {
        copyfile(
            from.as_ptr(),
            to.as_ptr(),
            std::ptr::null_mut(),
            1 | 4 | (1 << 18) | (1 << 19),
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(not(target_os = "macos"))]
fn copy_metadata(_from: &Path, _to: &Path) -> io::Result<()> {
    Ok(())
}
#[derive(Clone)]
struct Edit {
    start: usize,
    removed: String,
    inserted: String,
    before: (usize, usize),
    after: (usize, usize),
}
pub struct Buffer {
    pub text: Text,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    history_bytes: usize,
}
impl Buffer {
    pub fn new(value: String) -> Self {
        let mut text = Text::new(value);
        text.cursor = 0;
        text.anchor = 0;
        Self {
            text,
            undo: Vec::new(),
            redo: Vec::new(),
            history_bytes: 0,
        }
    }
    pub fn replace(&mut self, range: Option<Range<usize>>, value: &str) {
        let range = range
            .or(self.text.marked.clone())
            .unwrap_or_else(|| self.text.selection());
        let range = self.text.boundary(range.start)..self.text.boundary(range.end.max(range.start));
        if self.text.value[range.clone()] == *value {
            self.text.cursor = range.start + value.len();
            self.text.anchor = self.text.cursor;
            self.text.marked = None;
            return;
        }
        let mut edit = Edit {
            start: range.start,
            removed: self.text.value[range.clone()].to_owned(),
            inserted: value.to_owned(),
            before: (self.text.anchor, self.text.cursor),
            after: (0, 0),
        };
        self.text.replace_multiline(Some(range), value);
        edit.after = (self.text.anchor, self.text.cursor);
        self.history_bytes += edit.removed.len() + edit.inserted.len();
        self.undo.push(edit);
        self.redo.clear();
        while self.history_bytes > 64 * 1024 * 1024 && self.undo.len() > 1 {
            let old = self.undo.remove(0);
            self.history_bytes -= old.removed.len() + old.inserted.len();
        }
    }
    pub fn undo(&mut self) {
        if let Some(edit) = self.undo.pop() {
            self.text.replace_multiline(
                Some(edit.start..edit.start + edit.inserted.len()),
                &edit.removed,
            );
            (self.text.anchor, self.text.cursor) = edit.before;
            self.redo.push(edit);
        }
    }
    pub fn redo(&mut self) {
        if let Some(edit) = self.redo.pop() {
            self.text.replace_multiline(
                Some(edit.start..edit.start + edit.removed.len()),
                &edit.inserted,
            );
            (self.text.anchor, self.text.cursor) = edit.after;
            self.undo.push(edit);
        }
    }
    pub fn delete(&mut self, backward: bool) {
        if self.text.selection().is_empty() {
            self.move_horizontal(!backward, true);
        }
        self.replace(None, "");
    }
    pub fn move_horizontal(&mut self, right: bool, select: bool) {
        if right {
            self.text.right(select);
        } else {
            self.text.left(select);
        }
        let pos = self.text.cursor;
        if pos > 0
            && self.text.value.as_bytes().get(pos) == Some(&b'\n')
            && self.text.value.as_bytes()[pos - 1] == b'\r'
        {
            self.text.cursor = if right { pos + 1 } else { pos - 1 };
            if !select {
                self.text.anchor = self.text.cursor;
            }
        }
    }
    pub fn line_range(&self) -> Range<usize> {
        let pos = self.text.cursor;
        let start = self.text.value[..pos]
            .rfind(['\r', '\n'])
            .map_or(0, |i| i + 1);
        let end = self.text.value[pos..]
            .find(['\r', '\n'])
            .map_or(self.text.value.len(), |i| pos + i);
        start..end
    }
    pub fn move_vertical(&mut self, down: bool, select: bool) {
        let value = &self.text.value;
        let range = self.line_range();
        let column = value[range.start..self.text.cursor].chars().count();
        let target = if down {
            let mut start = range.end;
            if value[start..].starts_with("\r\n") {
                start += 2;
            } else if start < value.len() {
                start += 1;
            }
            let end = value[start..]
                .find(['\r', '\n'])
                .map_or(value.len(), |i| start + i);
            start..end
        } else {
            let mut end = range.start.saturating_sub(1);
            if end > 0 && value.as_bytes()[end] == b'\n' && value.as_bytes()[end - 1] == b'\r' {
                end -= 1;
            }
            let start = value[..end].rfind(['\r', '\n']).map_or(0, |i| i + 1);
            start..end
        };
        self.text.cursor = value[target.clone()]
            .char_indices()
            .nth(column)
            .map_or(target.end, |(i, _)| target.start + i);
        if !select {
            self.text.anchor = self.text.cursor;
        }
    }
    pub fn newline(&mut self, ending: &str) {
        let line = self.line_range();
        let indent: String = self.text.value[line.start..self.text.cursor]
            .chars()
            .take_while(|c| matches!(c, ' ' | '\t'))
            .collect();
        self.replace(None, &format!("{ending}{indent}"));
    }
    pub fn find_next(&mut self, query: &str) -> bool {
        if query.is_empty() {
            return false;
        }
        let start = self.text.selection().end;
        if let Some(index) = self.text.value[start..]
            .find(query)
            .map(|i| start + i)
            .or_else(|| self.text.value[..start].find(query))
        {
            self.text.anchor = index;
            self.text.cursor = index + query.len();
            true
        } else {
            false
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub range: Range<usize>,
    pub line: usize,
    pub first: bool,
}
pub fn rows(text: &str, wrap: Option<usize>) -> Vec<Row> {
    let limit = wrap.unwrap_or(4096).max(1);
    let mut rows = Vec::new();
    let mut start = 0;
    let mut logical = 1;
    loop {
        let end = text[start..]
            .find(['\r', '\n'])
            .map_or(text.len(), |i| start + i);
        let mut part = start;
        let mut count = 0;
        let mut first = true;
        for (offset, _) in text[start..end].char_indices() {
            if count == limit {
                let split = start + offset;
                rows.push(Row {
                    range: part..split,
                    line: logical,
                    first,
                });
                first = false;
                part = split;
                count = 0;
            }
            count += 1;
        }
        rows.push(Row {
            range: part..end,
            line: logical,
            first,
        });
        if end == text.len() {
            break;
        }
        start = end
            + if text[end..].starts_with("\r\n") {
                2
            } else {
                1
            };
        logical += 1;
    }
    rows
}

fn supported(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        name.as_str(),
        "makefile"
            | "dockerfile"
            | "gemfile"
            | "rakefile"
            | "justfile"
            | "readme"
            | "license"
            | "copying"
            | "authors"
            | ".gitignore"
            | ".gitattributes"
            | ".gitmodules"
            | ".editorconfig"
            | ".npmrc"
            | ".bashrc"
            | ".zshrc"
            | ".profile"
            | ".env"
    ) || name.starts_with(".env.")
    {
        return true;
    }
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "txt"
            | "text"
            | "json"
            | "jsonc"
            | "jsonl"
            | "html"
            | "htm"
            | "xhtml"
            | "css"
            | "scss"
            | "sass"
            | "less"
            | "js"
            | "mjs"
            | "cjs"
            | "jsx"
            | "ts"
            | "tsx"
            | "rs"
            | "py"
            | "pyw"
            | "pyi"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hxx"
            | "m"
            | "mm"
            | "java"
            | "kt"
            | "kts"
            | "swift"
            | "go"
            | "rb"
            | "php"
            | "r"
            | "sql"
            | "xml"
            | "xsl"
            | "yaml"
            | "yml"
            | "toml"
            | "ini"
            | "conf"
            | "cfg"
            | "config"
            | "csv"
            | "tsv"
            | "md"
            | "markdown"
            | "rst"
            | "log"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "ps1"
            | "bat"
            | "cmd"
            | "lua"
            | "dart"
            | "vue"
            | "svelte"
            | "ex"
            | "exs"
            | "erl"
            | "hrl"
            | "hs"
            | "scala"
            | "clj"
            | "cljs"
            | "cs"
            | "fs"
            | "fsx"
            | "vb"
            | "pl"
            | "pm"
            | "proto"
            | "graphql"
            | "gql"
            | "prisma"
            | "cmake"
            | "gradle"
            | "properties"
            | "env"
            | "lock"
            | "diff"
            | "patch"
            | "tex"
            | "srt"
            | "vtt"
            | "ipynb"
    )
}

pub fn supports(path: &Path) -> bool {
    // Prefer the target's type: a misleading link name must not turn media into text.
    supported(&std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "explorer-editor-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn encodings_roundtrip_without_changing_line_endings() {
        let original = "Hello 🌍 తెలుగు\r\nsecond\nlast\r";
        for encoding in [
            Encoding::Utf8,
            Encoding::Utf8Bom,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
        ] {
            let bytes = encoding.encode(original).unwrap();
            let (decoded, text) = Encoding::decode(&bytes).unwrap();
            assert_eq!(encoding, decoded);
            assert_eq!(text, original);
            assert_eq!(decoded.encode(&text).unwrap(), bytes);
        }
    }
    #[test]
    fn binary_and_invalid_encodings_are_rejected() {
        for bytes in [
            b"a\0b".as_slice(),
            b"\xff\x80",
            b"\xff\xfe\x61",
            b"\xff\xfe\0\xd8",
            b"\xff\xfe\0\0a\0\0\0",
            b"\x01data",
        ] {
            assert!(Encoding::decode(bytes).is_err(), "{bytes:?}");
        }
        assert!(Encoding::decode(&vec![b'a'; MAX_BYTES + 1]).is_err());
    }
    #[test]
    fn multiline_edit_undo_redo_preserves_unicode_and_selection() {
        let mut buffer = Buffer::new("a😀\r\nnext".into());
        buffer.text.anchor = 1;
        buffer.text.cursor = 5;
        buffer.replace(None, "中文\n");
        assert_eq!(buffer.text.value, "a中文\n\r\nnext");
        buffer.undo();
        assert_eq!(buffer.text.value, "a😀\r\nnext");
        assert_eq!(buffer.text.selection(), 1..5);
        buffer.redo();
        assert_eq!(buffer.text.value, "a中文\n\r\nnext");
        buffer.undo();
        buffer.replace(None, "new");
        buffer.redo();
        assert_eq!(buffer.text.value, "anew\r\nnext");
    }
    #[test]
    fn crlf_deletes_as_one_newline_and_autoindent_is_preserved() {
        let mut buffer = Buffer::new("    code\r\nnext".into());
        buffer.text.cursor = 10;
        buffer.text.anchor = 10;
        buffer.delete(true);
        assert_eq!(buffer.text.value, "    codenext");
        buffer.undo();
        assert_eq!(buffer.text.value, "    code\r\nnext");
        buffer.text.cursor = 8;
        buffer.text.anchor = 8;
        buffer.newline("\r\n");
        assert_eq!(buffer.text.value, "    code\r\n    \r\nnext");
    }
    #[test]
    fn vertical_navigation_and_find_cross_lines() {
        let mut buffer = Buffer::new("ab🌍c\r\nx\nlonger".into());
        buffer.text.cursor = 6;
        buffer.text.anchor = 6;
        buffer.move_vertical(true, false);
        assert_eq!(buffer.text.cursor, 10);
        buffer.move_vertical(true, true);
        assert_eq!(&buffer.text.value[buffer.text.cursor..], "onger");
        assert!(buffer.find_next("🌍c\r\nx"));
        assert_eq!(&buffer.text.value[buffer.text.selection()], "🌍c\r\nx");
        assert!(!buffer.find_next("missing"));
    }
    #[test]
    fn visual_rows_preserve_utf8_crlf_and_empty_final_line() {
        let text = "a😀b\r\n\nlast\n";
        let rows = rows(text, Some(2));
        let values: Vec<_> = rows
            .iter()
            .map(|row| (&text[row.range.clone()], row.line, row.first))
            .collect();
        assert_eq!(
            values,
            vec![
                ("a😀", 1, true),
                ("b", 1, false),
                ("", 2, true),
                ("la", 3, true),
                ("st", 3, false),
                ("", 4, true)
            ]
        );
    }
    #[test]
    fn saving_preserves_encoding_and_permissions_without_temporary_leftovers() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new();
        let file = f.path("code ' $ ` 🦀.json");
        let bytes = Encoding::Utf16Le.encode("original\r\n").unwrap();
        fs::write(&file, &bytes).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();
        let mut document = Document::open(&file).unwrap();
        assert!(!document.dirty());
        document
            .buffer
            .replace(Some(0..document.buffer.text.value.len()), "更新\r\n");
        assert!(document.dirty());
        document.save().unwrap();
        assert!(!document.dirty());
        assert_eq!(
            fs::read(&file).unwrap(),
            Encoding::Utf16Le.encode("更新\r\n").unwrap()
        );
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o750
        );
        assert_eq!(fs::read_dir(&f.0).unwrap().count(), 1);
        document.buffer.undo();
        assert!(document.dirty());
        document.buffer.redo();
        assert!(!document.dirty());
    }
    #[test]
    fn external_changes_are_not_overwritten_and_save_as_is_exclusive() {
        let f = Fixture::new();
        let file = f.path("code.txt");
        fs::write(&file, "original").unwrap();
        let mut document = Document::open(&file).unwrap();
        document.buffer.replace(None, "edited");
        fs::write(&file, "external changes").unwrap();
        assert!(document.save().is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "external changes");
        assert!(document.dirty());
        let target = f.path("copy.txt");
        document.save_as(&target).unwrap();
        assert_eq!(document.path, fs::canonicalize(&target).unwrap());
        assert!(!document.dirty());
        document.buffer.replace(None, "more");
        assert!(document.save_as(&file).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "external changes");
        assert!(document.dirty());
    }
    #[test]
    fn symlink_edits_update_target_and_keep_link() {
        let f = Fixture::new();
        let file = f.path("code.txt");
        let link = f.path("link");
        fs::write(&file, "original").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let mut document = Document::open(&link).unwrap();
        document.buffer.replace(Some(0..8), "updated");
        document.save().unwrap();
        assert!(fs::symlink_metadata(link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(file).unwrap(), "updated");
    }
    #[test]
    fn read_only_files_require_save_as_and_replaced_files_require_reload() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new();
        let file = f.path("readonly.txt");
        fs::write(&file, "original").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        let mut document = Document::open(&file).unwrap();
        document.buffer.replace(None, "edited ");
        assert!(
            document
                .save()
                .unwrap_err()
                .to_string()
                .contains("read-only")
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");
        document.save_as(&f.path("editable.txt")).unwrap();
        assert!(!document.dirty());
        let replacement = f.path("replacement.txt");
        fs::write(&replacement, "edited original").unwrap();
        fs::rename(replacement, f.path("editable.txt")).unwrap();
        document.buffer.replace(None, "more");
        assert!(document.save().is_err());
        assert_eq!(fs::read_dir(&f.0).unwrap().count(), 2);
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn saving_preserves_macos_extended_attributes() {
        use std::ffi::{CString, c_char, c_void};
        unsafe extern "C" {
            fn setxattr(
                path: *const c_char,
                name: *const c_char,
                value: *const c_void,
                size: usize,
                position: u32,
                options: i32,
            ) -> i32;
            fn getxattr(
                path: *const c_char,
                name: *const c_char,
                value: *mut c_void,
                size: usize,
                position: u32,
                options: i32,
            ) -> isize;
        }
        let f = Fixture::new();
        let file = f.path("attributes.txt");
        fs::write(&file, "original").unwrap();
        let path = CString::new(file.as_os_str().as_bytes()).unwrap();
        let value = b"test file metadata";
        assert_eq!(
            unsafe {
                setxattr(
                    path.as_ptr(),
                    c"com.explorer.editor-test".as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                    0,
                )
            },
            0
        );
        let mut document = Document::open(&file).unwrap();
        document.buffer.replace(None, "edited ");
        document.save().unwrap();
        let mut result = [0u8; 64];
        let length = unsafe {
            getxattr(
                path.as_ptr(),
                c"com.explorer.editor-test".as_ptr(),
                result.as_mut_ptr().cast(),
                result.len(),
                0,
                0,
            )
        };
        assert_eq!(length, value.len() as isize);
        assert_eq!(&result[..length as usize], value);
    }
    #[test]
    fn common_text_and_source_files() {
        for file in [
            "notes.TXT",
            "data.json",
            "index.html",
            "main.rs",
            "App.TSX",
            "script.py",
            "Cargo.toml",
            "README.md",
            ".env.local",
            ".gitignore",
            "Dockerfile",
            "Makefile",
        ] {
            assert!(supports(Path::new(file)), "{file}");
        }
        for file in [
            "photo.png",
            "drawing.svg",
            "movie.mp4",
            "file.pdf",
            "app.exe",
            "archive.zip",
            "unknown",
        ] {
            assert!(!supports(Path::new(file)), "{file}");
        }
    }
    #[test]
    fn symlinks_use_target_type() {
        let root =
            std::env::temp_dir().join(format!("explorer-editor-kind-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("code.rs"), "fn main() {}\n").unwrap();
        std::fs::write(root.join("photo.png"), b"image").unwrap();
        std::os::unix::fs::symlink("code.rs", root.join("source")).unwrap();
        std::os::unix::fs::symlink("photo.png", root.join("misleading.txt")).unwrap();
        assert!(supports(&root.join("source")));
        assert!(!supports(&root.join("misleading.txt")));
        std::fs::remove_dir_all(root).unwrap();
    }
}
