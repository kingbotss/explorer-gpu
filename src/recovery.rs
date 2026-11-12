//! Private, atomic snapshots. Recovery never writes to the original file.
use crate::{
    editor::{Document, Encoding, MAX_BYTES},
    session::{decode_path, encode_path},
};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
pub fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, b| {
        (h ^ *b as u64).wrapping_mul(0x100000001b3)
    })
}
#[derive(Clone)]
pub struct Snapshot {
    pub stamp: u128,
    pub path: PathBuf,
    pub encoding: Encoding,
    pub base: u64,
    pub text: String,
}
#[derive(Clone, Debug)]
pub struct Record {
    pub file: PathBuf,
    pub original: PathBuf,
    pub modified: SystemTime,
}
#[derive(Clone)]
pub struct Store {
    pub root: PathBuf,
}
fn writer() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, u128>> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, u128>>> =
        std::sync::OnceLock::new();
    LOCK.get_or_init(Default::default)
}
impl Store {
    pub fn user() -> Self {
        Self {
            root: crate::session::home().join("Library/Application Support/Explorer/Recovery"),
        }
    }
    pub fn for_directory(root: PathBuf) -> Self {
        Self { root }
    }
    pub fn file_for(&self, path: &Path) -> PathBuf {
        self.root.join(format!(
            "{:016x}.recovery",
            fingerprint(encode_path(path).as_bytes())
        ))
    }
    fn prepare(&self) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.root)?;
        if fs::symlink_metadata(&self.root)?.is_symlink() {
            return Err(io::Error::other(
                "Recovery directory cannot be a symbolic link.",
            ));
        }
        Ok(())
    }
    pub fn save(&self, snapshot: &Snapshot) -> io::Result<()> {
        let barriers = writer().lock().unwrap_or_else(|e| e.into_inner());
        if !snapshot.path.is_absolute() || snapshot.text.len() > MAX_BYTES {
            return Err(io::Error::other("Recovery snapshot exceeds limits."));
        }
        self.prepare()?;
        let file = self.file_for(&snapshot.path);
        if barriers
            .get(&file)
            .is_some_and(|stamp| *stamp >= snapshot.stamp)
        {
            return Ok(());
        }
        if !file.exists() && self.list()?.len() >= 64 {
            return Err(io::Error::other(
                "Recovery storage has 64 documents. Review recovered documents before adding more.",
            ));
        }
        if file.exists() {
            let previous = self.read(&file)?;
            if previous.path != snapshot.path {
                return Err(io::Error::other(
                    "Recovery filename collision; snapshot was not replaced.",
                ));
            }
            if previous.stamp > snapshot.stamp {
                return Ok(());
            }
        }
        let stage = crate::fs::PrivateStage::new(&self.root, "recovery")?;
        let temp = stage.path.join("snapshot");
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        writeln!(
            output,
            "explorer-recovery 1\n{}\n{}\n{:016x}\n{}",
            encode_path(&snapshot.path),
            match snapshot.encoding {
                Encoding::Utf8 => 0,
                Encoding::Utf8Bom => 1,
                Encoding::Utf16Le => 2,
                Encoding::Utf16Be => 3,
            },
            snapshot.base,
            snapshot.stamp
        )?;
        output.write_all(snapshot.text.as_bytes())?;
        output.sync_all()?;
        fs::rename(temp, file)
    }
    pub fn read(&self, file: &Path) -> io::Result<Snapshot> {
        if file.parent() != Some(self.root.as_path()) || !fs::symlink_metadata(file)?.is_file() {
            return Err(io::Error::other("Invalid recovery record."));
        }
        let mut bytes = Vec::new();
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x100 | 0x4)
            .open(file)?
            .take((MAX_BYTES + 65536) as u64)
            .read_to_end(&mut bytes)?;
        let text = String::from_utf8(bytes).map_err(io::Error::other)?;
        let mut parts = text.splitn(6, '\n');
        if parts.next() != Some("explorer-recovery 1") {
            return Err(io::Error::other("Unsupported recovery record."));
        }
        let path = parts
            .next()
            .and_then(decode_path)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other("Invalid recovery path"))?;
        let encoding = match parts.next() {
            Some("0") => Encoding::Utf8,
            Some("1") => Encoding::Utf8Bom,
            Some("2") => Encoding::Utf16Le,
            Some("3") => Encoding::Utf16Be,
            _ => return Err(io::Error::other("Invalid recovery encoding")),
        };
        let base = u64::from_str_radix(parts.next().unwrap_or(""), 16).map_err(io::Error::other)?;
        let stamp = parts
            .next()
            .unwrap_or("0")
            .parse::<u128>()
            .map_err(io::Error::other)?;
        let text = parts.next().unwrap_or("").to_owned();
        if text.len() > MAX_BYTES {
            return Err(io::Error::other("Oversized recovery record."));
        }
        Ok(Snapshot {
            stamp,
            path,
            encoding,
            base,
            text,
        })
    }
    pub fn list(&self) -> io::Result<Vec<Record>> {
        let entries = match fs::read_dir(&self.root) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e),
        };
        let mut records = Vec::new();
        for entry in entries {
            let entry = entry?;
            let file = entry.path();
            if file.extension().is_none_or(|e| e != "recovery") || !entry.file_type()?.is_file() {
                continue;
            }
            let mut header = Vec::new();
            fs::OpenOptions::new()
                .read(true)
                .custom_flags(0x100 | 0x4)
                .open(&file)?
                .take(16384)
                .read_to_end(&mut header)
                .ok();
            if let Some(original) = String::from_utf8_lossy(&header)
                .lines()
                .nth(1)
                .and_then(decode_path)
                .filter(|p| p.is_absolute())
            {
                records.push(Record {
                    file,
                    original,
                    modified: entry.metadata()?.modified().unwrap_or(UNIX_EPOCH),
                });
                if records.len() >= 64 {
                    break;
                }
            }
        }
        records.sort_by(|a, b| b.modified.cmp(&a.modified));
        Ok(records)
    }
    pub fn remove(&self, path: &Path) -> io::Result<()> {
        let file = self.file_for(path);
        let mut barriers = writer().lock().unwrap_or_else(|e| e.into_inner());
        barriers.insert(
            file.clone(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        match fs::remove_file(file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}
impl Document {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            stamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            path: self.path.clone(),
            encoding: self.encoding,
            base: self.recovery_base_fingerprint(),
            text: self.buffer.text.value.clone(),
        }
    }
}
