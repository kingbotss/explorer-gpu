//! Read-only duplicate discovery. Files use SHA-256; folders hash a sorted,
//! length-delimited tree of names, entry types, and child digests.
use crate::checksum::{Sha256, hex};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, Metadata, OpenOptions},
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Name,
    Checksum,
    Both,
}
impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Checksum => "SHA-256",
            Self::Both => "Name + SHA-256",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Files,
    Folders,
    Both,
}
impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Folders => "Folders",
            Self::Both => "Files and folders",
        }
    }
    fn accepts(self, kind: Kind) -> bool {
        match kind {
            Kind::File => self != Self::Folders,
            Kind::Folder => self != Self::Files,
            Kind::Link => false,
        }
    }
}
#[derive(Clone, Copy)]
pub struct Options {
    pub mode: Mode,
    pub scope: Scope,
    pub recursive: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            mode: Mode::Checksum,
            scope: Scope::Both,
            recursive: true,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Group {
    pub folder: bool,
    pub name: Option<OsString>,
    pub checksum: Option<String>,
    pub paths: Vec<PathBuf>,
}
#[derive(Default)]
pub struct Report {
    pub groups: Vec<Group>,
    pub scanned: usize,
    pub checked: usize,
    pub skipped: usize,
    pub issues: Vec<(PathBuf, String)>,
    pub truncated: bool,
    pub stopped: bool,
}
impl Report {
    fn issue(&mut self, path: &Path, detail: impl ToString) {
        self.skipped += 1;
        if self.issues.len() < 100 {
            self.issues.push((path.to_owned(), detail.to_string()));
        }
    }
}
#[derive(Clone, Copy, Default)]
pub struct Progress {
    pub visited: usize,
    pub hashed: usize,
    pub bytes: u64,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Folder,
    Link,
}
struct Node {
    path: PathBuf,
    kind: Kind,
    meta: Metadata,
    children: Vec<usize>,
    depth: usize,
    complete: bool,
    digest: Option<[u8; 32]>,
}
fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    (
        a.dev(),
        a.ino(),
        a.len(),
        a.mtime(),
        a.mtime_nsec(),
        a.ctime(),
        a.ctime_nsec(),
        a.mode(),
    ) == (
        b.dev(),
        b.ino(),
        b.len(),
        b.mtime(),
        b.mtime_nsec(),
        b.ctime(),
        b.ctime_nsec(),
        b.mode(),
    )
}
fn checkpoint(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Duplicate scan cancelled",
        ))
    } else {
        Ok(())
    }
}
fn file_digest(
    node: &Node,
    cancel: &AtomicBool,
    progress: &mut Progress,
    update: &mut impl FnMut(Progress),
) -> io::Result<[u8; 32]> {
    checkpoint(cancel)?;
    // macOS O_NOFOLLOW | O_NONBLOCK: a replacement symlink or FIFO is never read.
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(0x104)
        .open(&node.path)?;
    if !file.metadata()?.is_file() || !unchanged(&node.meta, &file.metadata()?) {
        return Err(io::Error::other("File changed before hashing"));
    }
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut remaining = node.meta.len();
    while remaining > 0 {
        checkpoint(cancel)?;
        let wanted = buffer.len().min(remaining as usize);
        let n = file.read(&mut buffer[..wanted])?;
        if n == 0 {
            return Err(io::Error::other("File changed while hashing"));
        }
        remaining -= n as u64;
        hash.update(&buffer[..n]);
        progress.bytes = progress.bytes.saturating_add(n as u64);
        update(*progress);
    }
    if !unchanged(&node.meta, &file.metadata()?)
        || !unchanged(&node.meta, &fs::symlink_metadata(&node.path)?)
    {
        return Err(io::Error::other("File changed while hashing"));
    }
    Ok(hash.finish())
}
/// Recursion controls which items are candidates. Folder checksums always include
/// their entire tree, including hidden entries and literal symlink targets.
pub fn scan(
    root: &Path,
    options: Options,
    cancel: &AtomicBool,
    mut update: impl FnMut(Progress),
) -> io::Result<Report> {
    scan_limit(root, options, cancel, &mut update, 100_000)
}
fn scan_limit(
    root: &Path,
    options: Options,
    cancel: &AtomicBool,
    update: &mut impl FnMut(Progress),
    limit: usize,
) -> io::Result<Report> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(Report {
            stopped: true,
            ..Default::default()
        });
    }
    let root = fs::canonicalize(root)?;
    let meta = fs::symlink_metadata(&root)?;
    if !meta.is_dir() {
        return Err(io::Error::other("Choose a folder to scan"));
    }
    let mut nodes = vec![Node {
        path: root,
        kind: Kind::Folder,
        meta,
        children: vec![],
        depth: 0,
        complete: false,
        digest: None,
    }];
    let mut report = Report::default();
    let mut progress = Progress::default();
    let hash = options.mode != Mode::Name;
    let mut stack = vec![0];
    'inventory: while let Some(index) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            report.stopped = true;
            break;
        }
        if nodes[index].depth > 0 && !options.recursive && !(hash && options.scope != Scope::Files)
        {
            continue;
        }
        // Reject directories replaced with links before traversal.
        let before = match fs::symlink_metadata(&nodes[index].path) {
            Ok(meta) => meta,
            Err(error) => {
                if index == 0 {
                    return Err(error);
                }
                report.issue(&nodes[index].path, error);
                continue;
            }
        };
        if !before.is_dir() || !unchanged(&nodes[index].meta, &before) {
            report.issue(&nodes[index].path, "Folder changed before scanning");
            continue;
        }
        let entries = match fs::read_dir(&nodes[index].path) {
            Ok(entries) => entries,
            Err(error) => {
                if index == 0 {
                    return Err(error);
                }
                report.issue(&nodes[index].path, error);
                continue;
            }
        };
        nodes[index].complete = true;
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                report.stopped = true;
                nodes[index].complete = false;
                break 'inventory;
            }
            if nodes.len() - 1 >= limit {
                report.truncated = true;
                nodes[index].complete = false;
                break 'inventory;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    nodes[index].complete = false;
                    report.issue(&nodes[index].path, error);
                    continue;
                }
            };
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(error) => {
                    nodes[index].complete = false;
                    report.issue(&path, error);
                    continue;
                }
            };
            let kind = if meta.is_symlink() {
                Kind::Link
            } else if meta.is_dir() {
                Kind::Folder
            } else if meta.is_file() {
                Kind::File
            } else {
                nodes[index].complete = false;
                report.issue(&path, "Special file skipped");
                continue;
            };
            let child = nodes.len();
            let depth = nodes[index].depth + 1;
            nodes.push(Node {
                path,
                kind,
                meta,
                depth,
                children: vec![],
                complete: kind != Kind::Folder,
                digest: None,
            });
            nodes[index].children.push(child);
            if kind == Kind::Folder {
                stack.push(child);
            }
            progress.visited += 1;
            if progress.visited % 128 == 0 {
                update(progress);
            }
        }
    }
    report.scanned = progress.visited;
    'hash: for index in (1..nodes.len()).rev() {
        if cancel.load(Ordering::Relaxed) {
            report.stopped = true;
            break;
        }
        if !hash {
            continue;
        }
        let result = match nodes[index].kind {
            Kind::File => file_digest(&nodes[index], cancel, &mut progress, update),
            Kind::Link => fs::read_link(&nodes[index].path).map(|target| {
                let mut h = Sha256::new();
                h.update(b"Explorer link v1\0");
                h.update(target.as_os_str().as_bytes());
                h.finish()
            }),
            Kind::Folder => {
                if !nodes[index].complete
                    || nodes[index]
                        .children
                        .iter()
                        .any(|&child| nodes[child].digest.is_none())
                {
                    continue;
                }
                let mut children = nodes[index].children.clone();
                children
                    .sort_by(|&a, &b| nodes[a].path.file_name().cmp(&nodes[b].path.file_name()));
                let mut h = Sha256::new();
                h.update(b"Explorer folder v1\0");
                for child in children {
                    if cancel.load(Ordering::Relaxed) {
                        report.stopped = true;
                        break 'hash;
                    }
                    let child = &nodes[child];
                    let name = child.path.file_name().unwrap().as_bytes();
                    h.update(&[match child.kind {
                        Kind::File => 0,
                        Kind::Folder => 1,
                        Kind::Link => 2,
                    }]);
                    h.update(&(name.len() as u64).to_be_bytes());
                    h.update(name);
                    h.update(&child.digest.unwrap());
                }
                Ok(h.finish())
            }
        };
        match result {
            Ok(digest) => {
                nodes[index].digest = Some(digest);
                progress.hashed += 1;
                update(progress);
            }
            Err(error)
                if error.kind() == io::ErrorKind::Interrupted && cancel.load(Ordering::Relaxed) =>
            {
                report.stopped = true;
                break;
            }
            Err(error) => report.issue(&nodes[index].path, error),
        }
    }
    // Finalize only completed checks after Stop. Never hash another file, but
    // recheck completed results so changed files cannot enter partial groups.
    for index in (1..nodes.len()).rev() {
        if hash && nodes[index].digest.is_some() {
            match fs::symlink_metadata(&nodes[index].path) {
                Ok(meta) if unchanged(&nodes[index].meta, &meta) => {}
                _ => {
                    nodes[index].digest = None;
                    report.issue(&nodes[index].path, "Changed during scan; scan again");
                }
            }
            if nodes[index].kind == Kind::Folder
                && nodes[index]
                    .children
                    .iter()
                    .any(|&child| nodes[child].digest.is_none())
            {
                nodes[index].digest = None;
            }
        }
    }
    type Key = (bool, Option<OsString>, Option<[u8; 32]>);
    let mut groups: BTreeMap<Key, Vec<PathBuf>> = BTreeMap::new();
    for node in nodes.into_iter().skip(1) {
        if !options.scope.accepts(node.kind)
            || (!options.recursive && node.depth != 1)
            || (hash && node.digest.is_none())
        {
            continue;
        }
        report.checked += 1;
        let name =
            (options.mode != Mode::Checksum).then(|| node.path.file_name().unwrap().to_owned());
        let digest = hash.then_some(node.digest).flatten();
        groups
            .entry((node.kind == Kind::Folder, name, digest))
            .or_default()
            .push(node.path);
    }
    for ((folder, name, digest), mut paths) in groups {
        if paths.len() < 2 {
            continue;
        }
        paths.sort();
        report.groups.push(Group {
            folder,
            name,
            checksum: digest.as_ref().map(hex),
            paths,
        });
    }
    update(progress);
    report.stopped |= cancel.load(Ordering::Relaxed);
    Ok(report)
}
#[cfg(test)]
mod tests;
