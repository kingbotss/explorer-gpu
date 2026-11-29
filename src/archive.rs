//! Read-only archive catalogs and staged extraction using macOS's libarchive.
use std::{
    collections::{BTreeMap, HashSet},
    ffi::{CStr, CString, OsString, c_char, c_int, c_void},
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
const MAX_ENTRIES: usize = 100_000;
const MAX_BYTES: u64 = 16 * 1024 * 1024 * 1024;
static NEXT: AtomicU64 = AtomicU64::new(0);
#[link(name = "archive")]
unsafe extern "C" {
    fn archive_read_new() -> *mut c_void;
    fn archive_read_support_filter_all(a: *mut c_void) -> c_int;
    fn archive_read_support_format_all(a: *mut c_void) -> c_int;
    fn archive_read_open_filename(a: *mut c_void, path: *const c_char, block: usize) -> c_int;
    fn archive_read_next_header(a: *mut c_void, entry: *mut *mut c_void) -> c_int;
    fn archive_read_data(a: *mut c_void, buffer: *mut c_void, length: usize) -> isize;
    fn archive_read_free(a: *mut c_void) -> c_int;
    fn archive_error_string(a: *mut c_void) -> *const c_char;
    fn archive_entry_pathname(e: *mut c_void) -> *const c_char;
    fn archive_entry_filetype(e: *mut c_void) -> u16;
    fn archive_entry_size(e: *mut c_void) -> i64;
    fn archive_entry_mtime(e: *mut c_void) -> i64;
    fn archive_entry_symlink(e: *mut c_void) -> *const c_char;
    fn archive_entry_hardlink(e: *mut c_void) -> *const c_char;
}
struct Reader(*mut c_void);
impl Drop for Reader {
    fn drop(&mut self) {
        unsafe {
            archive_read_free(self.0);
        }
    }
}
impl Reader {
    fn open(path: &Path) -> io::Result<Self> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        let pointer = unsafe { archive_read_new() };
        if pointer.is_null() {
            return Err(io::Error::other("Cannot allocate archive reader"));
        }
        let reader = Self(pointer);
        unsafe {
            archive_read_support_filter_all(pointer);
            archive_read_support_format_all(pointer);
        }
        if unsafe { archive_read_open_filename(pointer, path.as_ptr(), 64 * 1024) } != 0 {
            return Err(reader.error());
        }
        Ok(reader)
    }
    fn error(&self) -> io::Error {
        let p = unsafe { archive_error_string(self.0) };
        io::Error::other(if p.is_null() {
            "Archive could not be read".into()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        })
    }
    fn next(&self) -> io::Result<Option<Member>> {
        let mut e = std::ptr::null_mut();
        let status = unsafe { archive_read_next_header(self.0, &mut e) };
        if status == 1 {
            return Ok(None);
        } // ARCHIVE_EOF
        if status != 0 || e.is_null() {
            return Err(self.error());
        }
        let raw = unsafe { archive_entry_pathname(e) };
        if raw.is_null() {
            return Err(io::Error::other("Archive member has no name"));
        }
        let path = normalize(unsafe { CStr::from_ptr(raw) }.to_bytes())?;
        let kind = unsafe { archive_entry_filetype(e) };
        let linked =
            unsafe { !archive_entry_symlink(e).is_null() || !archive_entry_hardlink(e).is_null() };
        let timestamp = unsafe { archive_entry_mtime(e) };
        let modified = if timestamp >= 0 {
            UNIX_EPOCH.checked_add(Duration::from_secs(timestamp as u64))
        } else {
            UNIX_EPOCH.checked_sub(Duration::from_secs(timestamp.unsigned_abs()))
        }
        .unwrap_or(UNIX_EPOCH);
        Ok(Some(Member {
            path,
            directory: kind == 0o040000,
            regular: kind == 0o100000 && !linked,
            bytes: unsafe { archive_entry_size(e) }.max(0) as u64,
            modified,
        }))
    }
}
#[derive(Clone, Debug)]
pub struct Member {
    pub path: PathBuf,
    pub directory: bool,
    pub regular: bool,
    pub bytes: u64,
    pub modified: SystemTime,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    dev: u64,
    ino: u64,
    len: u64,
    modified: Option<SystemTime>,
    changed: (i64, i64),
}
fn identity(path: &Path) -> io::Result<Identity> {
    let m = fs::metadata(path)?;
    Ok(Identity {
        dev: m.dev(),
        ino: m.ino(),
        len: m.len(),
        modified: m.modified().ok(),
        changed: (m.ctime(), m.ctime_nsec()),
    })
}
#[derive(Clone, Debug)]
pub struct Catalog {
    pub source: PathBuf,
    pub members: Vec<Member>,
    identity: Identity,
}
pub fn supports(path: &Path) -> bool {
    path.extension().is_some_and(|s| {
        matches!(
            s.to_string_lossy().to_ascii_lowercase().as_str(),
            "zip"
                | "tar"
                | "tgz"
                | "gz"
                | "bz2"
                | "tbz"
                | "tbz2"
                | "xz"
                | "txz"
                | "7z"
                | "rar"
                | "cpio"
        )
    })
}
/// Reject absolute paths, traversal, Windows drive prefixes, and ambiguous separators.
fn normalize(raw: &[u8]) -> io::Result<PathBuf> {
    let invalid = || io::Error::other("Archive contains an unsafe or excessively long path");
    if raw.len() > 4096
        || raw.contains(&b'\\')
        || raw.starts_with(b"/")
        || raw.get(1) == Some(&b':')
    {
        return Err(invalid());
    }
    let path = PathBuf::from(OsString::from_vec(raw.to_vec()));
    let mut result = PathBuf::new();
    let mut depth = 0;
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::Normal(name) => {
                depth += 1;
                if depth > 128 {
                    return Err(invalid());
                }
                result.push(name);
            }
            _ => return Err(invalid()),
        }
    }
    Ok(result)
}
fn cancelled(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Archive operation stopped",
        ))
    } else {
        Ok(())
    }
}
impl Catalog {
    pub fn read(source: &Path, cancel: &AtomicBool) -> io::Result<Self> {
        cancelled(cancel)?;
        let before = identity(source)?;
        let reader = Reader::open(source)?;
        let mut members = Vec::new();
        let mut seen = HashSet::new();
        while let Some(member) = reader.next()? {
            cancelled(cancel)?;
            if members.len() >= MAX_ENTRIES {
                return Err(io::Error::other("Archive exceeds the 100,000 item limit"));
            }
            if member.path.as_os_str().is_empty() {
                continue;
            }
            if !seen.insert(member.path.clone()) {
                return Err(io::Error::other(format!(
                    "Archive contains duplicate paths: {}",
                    member.path.display()
                )));
            }
            members.push(member);
        }
        if identity(source)? != before {
            return Err(io::Error::other(
                "Archive changed while being read. Reopen it.",
            ));
        }
        // A file or link cannot also be a directory containing other entries.
        let files: HashSet<_> = members
            .iter()
            .filter(|m| !m.directory)
            .map(|m| &m.path)
            .collect();
        for m in &members {
            let mut parent = m.path.parent();
            while let Some(p) = parent {
                if files.contains(&p.to_path_buf()) {
                    return Err(io::Error::other(
                        "Archive has conflicting file and directory paths",
                    ));
                }
                parent = p.parent();
            }
        }
        Ok(Self {
            source: source.to_path_buf(),
            members,
            identity: before,
        })
    }
    pub fn children(&self, parent: &Path) -> Vec<Member> {
        let mut result = BTreeMap::new();
        for m in &self.members {
            let Ok(relative) = m.path.strip_prefix(parent) else {
                continue;
            };
            let Some(Component::Normal(first)) = relative.components().next() else {
                continue;
            };
            let child = parent.join(first);
            if child == m.path {
                result.insert(child, m.clone());
            } else {
                result.entry(child.clone()).or_insert(Member {
                    path: child,
                    directory: true,
                    regular: false,
                    bytes: 0,
                    modified: m.modified,
                });
            }
        }
        let mut result: Vec<_> = result.into_values().collect();
        result.sort_by(|a, b| {
            b.directory.cmp(&a.directory).then_with(|| {
                a.path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .cmp(
                        &b.path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_lowercase()),
                    )
            })
        });
        result
    }
    pub fn unchanged(&self) -> io::Result<()> {
        if identity(&self.source)? != self.identity {
            Err(io::Error::other(
                "Archive changed. Close and reopen this tab.",
            ))
        } else {
            Ok(())
        }
    }
    /// Always publish a fresh destination folder; never merge or replace user data.
    /// Links and special files are listed but never extracted or followed.
    pub fn extract(
        &self,
        selected: &[PathBuf],
        destination: &Path,
        cancel: &AtomicBool,
        limit: Option<u64>,
    ) -> io::Result<Extraction> {
        self.unchanged()?;
        cancelled(cancel)?;
        let mut staging = Extraction::create(destination)?;
        let reader = Reader::open(&self.source)?;
        let mut total = 0u64;
        let mut files = 0;
        let mut links = 0;
        let mut count = 0;
        let mut seen = HashSet::new();
        let limit = limit.unwrap_or(MAX_BYTES).min(MAX_BYTES);
        while let Some(member) = reader.next()? {
            cancelled(cancel)?;
            count += 1;
            if count > MAX_ENTRIES {
                return Err(io::Error::other("Archive exceeds the item limit"));
            }
            if member.path.as_os_str().is_empty() {
                continue;
            }
            if !seen.insert(member.path.clone()) {
                return Err(io::Error::other("Duplicate archive path"));
            }
            if !selected.is_empty()
                && !selected
                    .iter()
                    .any(|p| member.path == *p || member.path.starts_with(p))
            {
                continue;
            }
            let target = staging.path.join(&member.path);
            if member.directory {
                fs::create_dir_all(&target)?;
                continue;
            }
            if !member.regular {
                links += 1;
                continue;
            }
            if member.bytes > limit.saturating_sub(total) {
                return Err(io::Error::other(
                    "Archive extraction exceeds the size limit",
                ));
            }
            fs::create_dir_all(target.parent().unwrap())?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(target)?;
            let mut buffer = [0u8; 64 * 1024];
            loop {
                cancelled(cancel)?;
                let n = unsafe {
                    archive_read_data(reader.0, buffer.as_mut_ptr().cast(), buffer.len())
                };
                if n < 0 {
                    return Err(reader.error());
                }
                if n == 0 {
                    break;
                }
                total = total
                    .checked_add(n as u64)
                    .ok_or_else(|| io::Error::other("Archive is too large"))?;
                if total > limit {
                    return Err(io::Error::other(
                        "Archive extraction exceeds the size limit",
                    ));
                }
                file.write_all(&buffer[..n as usize])?;
            }
            file.sync_all()?;
            file.set_times(fs::FileTimes::new().set_modified(member.modified))?;
            files += 1;
        }
        self.unchanged()?;
        cancelled(cancel)?;
        staging.files = files;
        staging.skipped = links;
        Ok(staging)
    }
}
/// Own a private extracted tree until it is explicitly published.
#[derive(Debug)]
pub struct Extraction {
    pub path: PathBuf,
    pub files: usize,
    pub skipped: usize,
    keep: bool,
}
impl Extraction {
    fn create(parent: &Path) -> io::Result<Self> {
        for _ in 0..100 {
            let path = parent.join(format!(
                ".explorer-archive-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    return Ok(Self {
                        path,
                        files: 0,
                        skipped: 0,
                        keep: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("Cannot reserve extraction folder"))
    }
    pub fn publish(mut self, source: &Path) -> io::Result<PathBuf> {
        let parent = self.path.parent().unwrap();
        let name = source
            .file_stem()
            .unwrap_or_else(|| std::ffi::OsStr::new("Extracted archive"));
        for n in 0..10000 {
            let mut filename = name.to_os_string();
            if n > 0 {
                filename.push(format!(" ({n})"));
            }
            let target = parent.join(filename);
            match crate::fs::rename_exclusive(&self.path, &target) {
                Ok(()) => {
                    self.keep = true;
                    return Ok(target);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other(
            "Cannot find an unused extraction folder name",
        ))
    }
}
impl Drop for Extraction {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "explorer-archive-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
        fn path(&self, n: &str) -> PathBuf {
            self.0.join(n)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn tar(path: &Path, entries: &[(&str, &[u8], u8)]) {
        let mut out = Vec::new();
        for (name, data, kind) in entries {
            let mut h = [0u8; 512];
            h[..name.len()].copy_from_slice(name.as_bytes());
            h[100..108].copy_from_slice(b"0000644\0");
            h[108..116].copy_from_slice(b"0000000\0");
            h[116..124].copy_from_slice(b"0000000\0");
            h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
            h[136..148].copy_from_slice(b"00000000000\0");
            h[148..156].fill(b' ');
            h[156] = *kind;
            if *kind == b'2' {
                h[157..164].copy_from_slice(b"/tmp/no");
            }
            h[257..263].copy_from_slice(b"ustar\0");
            h[263..265].copy_from_slice(b"00");
            let sum: u32 = h.iter().map(|b| *b as u32).sum();
            h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
            out.extend(h);
            out.extend(*data);
            out.resize(out.len().div_ceil(512) * 512, 0);
        }
        out.resize(out.len() + 1024, 0);
        fs::write(path, out).unwrap();
    }
    #[test]
    fn browses_implicit_directories_and_extracts_selection() {
        let f = Fixture::new();
        let source = f.path("test.tar");
        tar(
            &source,
            &[
                ("folder/one.txt", b"one", b'0'),
                ("folder/two.txt", b"two", b'0'),
                ("other.txt", b"other", b'0'),
            ],
        );
        let cancel = AtomicBool::new(false);
        let c = Catalog::read(&source, &cancel).unwrap();
        assert_eq!(c.children(Path::new("")).len(), 2);
        assert!(c.children(Path::new(""))[0].directory);
        assert_eq!(c.children(Path::new("folder")).len(), 2);
        let e = c
            .extract(&["folder/one.txt".into()], &f.0, &cancel, None)
            .unwrap();
        assert_eq!(fs::read(e.path.join("folder/one.txt")).unwrap(), b"one");
        assert!(!e.path.join("folder/two.txt").exists());
        let published = e.publish(&source).unwrap();
        assert!(published.join("folder/one.txt").exists());
    }
    #[test]
    fn refuses_traversal_absolute_paths_and_path_conflicts() {
        let f = Fixture::new();
        let p = f.path("bad.tar");
        for name in [
            "../escape",
            "/absolute",
            "a/../../escape",
            "C:/escape",
            "a\\..\\escape",
        ] {
            tar(&p, &[(name, b"bad", b'0')]);
            assert!(
                Catalog::read(&p, &AtomicBool::new(false)).is_err(),
                "{name}"
            );
        }
        tar(&p, &[("x", b"file", b'0'), ("x/child", b"file", b'0')]);
        assert!(Catalog::read(&p, &AtomicBool::new(false)).is_err());
    }
    #[test]
    fn skips_links_honors_limit_and_cleans_failed_staging() {
        let f = Fixture::new();
        let p = f.path("test.tar");
        tar(&p, &[("link", b"", b'2'), ("regular", b"content", b'0')]);
        let cancel = AtomicBool::new(false);
        let c = Catalog::read(&p, &cancel).unwrap();
        let e = c.extract(&[], &f.0, &cancel, None).unwrap();
        assert_eq!(e.skipped, 1);
        assert!(!e.path.join("link").exists());
        drop(e);
        assert!(c.extract(&[], &f.0, &cancel, Some(2)).is_err());
        assert_eq!(fs::read_dir(&f.0).unwrap().count(), 1);
        cancel.store(true, Ordering::Relaxed);
        assert!(c.extract(&[], &f.0, &cancel, None).is_err());
    }
    #[test]
    fn detects_changed_archive_and_keeps_existing_destination() {
        let f = Fixture::new();
        let p = f.path("test.tar");
        tar(&p, &[("file", b"one", b'0')]);
        let cancel = AtomicBool::new(false);
        let c = Catalog::read(&p, &cancel).unwrap();
        fs::create_dir(f.path("test")).unwrap();
        fs::write(f.path("test/keep"), b"keep").unwrap();
        let published = c
            .extract(&[], &f.0, &cancel, None)
            .unwrap()
            .publish(&p)
            .unwrap();
        assert_eq!(published, f.path("test (1)"));
        assert_eq!(fs::read(f.path("test/keep")).unwrap(), b"keep");
        fs::write(&p, b"changed").unwrap();
        assert!(c.extract(&[], &f.0, &cancel, None).is_err());
    }
}
