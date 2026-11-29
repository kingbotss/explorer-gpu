//! Cancellable subfolder size analyzer up to 10 child folder levels deep.
//! Symlinks are never traversed; their own link length is counted once.
use std::{
    fs::{self, Metadata},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub const MAX_CHILD_DEPTH: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub max_depth: usize,
    pub min_bytes: u64,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            max_depth: MAX_CHILD_DEPTH,
            min_bytes: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FolderItem {
    pub path: PathBuf,
    pub name: String,
    pub relative: String,
    pub depth: usize,
    pub bytes: u64,
    pub files: usize,
    pub folders: usize,
    pub partial: bool,
}

#[derive(Default, Clone, Debug)]
pub struct Report {
    pub root_bytes: u64,
    pub root_files: usize,
    pub root_folders: usize,
    pub folders: Vec<FolderItem>,
    pub scanned: usize,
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

#[derive(Clone, Copy, Default, Debug)]
pub struct Progress {
    pub visited: usize,
    pub folders: usize,
    pub bytes: u64,
}

struct Node {
    path: PathBuf,
    parent: Option<usize>,
    meta: Metadata,
    depth: usize,
    bytes: u64,
    files: usize,
    folders: usize,
    complete: bool,
}

fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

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
        return Err(io::Error::other("Choose a folder to analyze"));
    }
    let max_depth = options.max_depth.clamp(1, MAX_CHILD_DEPTH);
    let mut nodes = vec![Node {
        path: root.clone(),
        parent: None,
        meta,
        depth: 0,
        bytes: 0,
        files: 0,
        folders: 0,
        complete: false,
    }];
    let mut report = Report::default();
    let mut progress = Progress::default();
    let mut stack = vec![0usize];

    'walk: while let Some(index) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            report.stopped = true;
            break;
        }
        let before = match fs::symlink_metadata(&nodes[index].path) {
            Ok(m) => m,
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
                break 'walk;
            }
            if progress.visited >= limit {
                report.truncated = true;
                nodes[index].complete = false;
                break 'walk;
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
            progress.visited += 1;
            if meta.is_symlink() {
                let len = fs::read_link(&path)
                    .map(|target| target.as_os_str().len() as u64)
                    .unwrap_or(meta.len());
                nodes[index].bytes = nodes[index].bytes.saturating_add(len);
                nodes[index].files += 1;
                progress.bytes = progress.bytes.saturating_add(len);
            } else if meta.is_dir() {
                let child = nodes.len();
                let depth = nodes[index].depth + 1;
                nodes.push(Node {
                    path,
                    parent: Some(index),
                    meta,
                    depth,
                    bytes: 0,
                    files: 0,
                    folders: 0,
                    complete: false,
                });
                nodes[index].folders += 1;
                progress.folders += 1;
                stack.push(child);
            } else if meta.is_file() {
                let len = meta.len();
                nodes[index].bytes = nodes[index].bytes.saturating_add(len);
                nodes[index].files += 1;
                progress.bytes = progress.bytes.saturating_add(len);
            }
            if progress.visited % 128 == 0 {
                update(progress);
            }
        }
    }

    report.scanned = progress.visited;
    for index in (1..nodes.len()).rev() {
        let (bytes, files, folders, complete) = (
            nodes[index].bytes,
            nodes[index].files,
            nodes[index].folders,
            nodes[index].complete,
        );
        if let Some(parent) = nodes[index].parent {
            nodes[parent].bytes = nodes[parent].bytes.saturating_add(bytes);
            nodes[parent].files = nodes[parent].files.saturating_add(files);
            nodes[parent].folders = nodes[parent].folders.saturating_add(folders);
            if !complete {
                nodes[parent].complete = false;
            }
        }
    }

    report.root_bytes = nodes[0].bytes;
    report.root_files = nodes[0].files;
    report.root_folders = nodes[0].folders;

    for node in nodes.into_iter().skip(1) {
        if node.depth > max_depth || node.bytes < options.min_bytes {
            continue;
        }
        let name = node
            .path
            .file_name()
            .unwrap_or(node.path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let relative = node
            .path
            .strip_prefix(&root)
            .unwrap_or(&node.path)
            .to_string_lossy()
            .into_owned();
        report.folders.push(FolderItem {
            path: node.path,
            name,
            relative,
            depth: node.depth,
            bytes: node.bytes,
            files: node.files,
            folders: node.folders,
            partial: !node.complete,
        });
    }

    report.folders.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.depth.cmp(&b.depth))
            .then_with(|| a.path.cmp(&b.path))
    });
    update(progress);
    report.stopped |= cancel.load(Ordering::Relaxed);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn scans_up_to_ten_levels_and_aggregates_nested_sizes() {
        let dir = std::env::temp_dir().join(format!(
            "explorer-storage-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let mut current = dir.clone();
        for level in 1..=12 {
            current = current.join(format!("level-{level}"));
            fs::create_dir_all(&current).unwrap();
            fs::write(current.join("payload.bin"), vec![b'x'; level * 100]).unwrap();
        }
        symlink(dir.join("level-1"), dir.join("loop-link")).unwrap();

        let report = scan(
            &dir,
            Options {
                max_depth: 10,
                min_bytes: 0,
            },
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();

        assert_eq!(report.folders.len(), 10);
        assert!(report.folders.iter().all(|f| (1..=10).contains(&f.depth)));
        // Level 1 folder includes bytes from all 12 levels inside it
        let expected_nested: u64 = (1..=12).map(|l| (l * 100) as u64).sum();
        assert_eq!(report.folders[0].depth, 1);
        assert_eq!(report.folders[0].bytes, expected_nested);

        // Respect custom depth limit (e.g. 3 levels) and min_bytes filter
        let filtered = scan(
            &dir,
            Options {
                max_depth: 3,
                min_bytes: 7600,
            },
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        assert_eq!(filtered.folders.len(), 2); // level-1 (7800 B) and level-2 (7700 B)
        let _ = fs::remove_dir_all(&dir);
    }
}
