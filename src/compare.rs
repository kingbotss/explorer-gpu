//! Read-only recursive comparison. Symlinks are compared, never followed.
use crate::fs::Identity;
use std::os::unix::fs::OpenOptionsExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Difference {
    Same,
    LeftOnly,
    RightOnly,
    Changed,
    TypeConflict,
    Unreadable,
}
impl Difference {
    pub fn label(self) -> &'static str {
        match self {
            Self::Same => "Same",
            Self::LeftOnly => "Left only",
            Self::RightOnly => "Right only",
            Self::Changed => "Changed",
            Self::TypeConflict => "Different types",
            Self::Unreadable => "Unreadable",
        }
    }
}
#[derive(Clone, Debug)]
pub struct Item {
    pub relative: PathBuf,
    pub difference: Difference,
    pub detail: String,
}
#[derive(Default)]
pub struct Report {
    pub items: Vec<Item>,
    pub truncated: bool,
}
fn inventory(
    root: &Path,
    cancel: &AtomicBool,
) -> io::Result<(BTreeMap<PathBuf, fs::Metadata>, Vec<Item>, bool)> {
    fs::read_dir(root)?;
    let mut map = BTreeMap::new();
    let mut issues = Vec::new();
    let mut stack = vec![root.to_owned()];
    let mut truncated = false;
    while let Some(path) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match fs::read_dir(&path) {
            Ok(entries) => {
                for entry in entries {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    match entry {
                        Ok(entry) => {
                            let path = entry.path();
                            let relative = path.strip_prefix(root).unwrap().to_owned();
                            match fs::symlink_metadata(&path) {
                                Ok(meta) => {
                                    if meta.is_dir() {
                                        stack.push(path);
                                    }
                                    map.insert(relative, meta);
                                    if map.len() >= 100_000 {
                                        truncated = true;
                                        return Ok((map, issues, truncated));
                                    }
                                }
                                Err(e) => issues.push(Item {
                                    relative,
                                    difference: Difference::Unreadable,
                                    detail: e.to_string(),
                                }),
                            }
                        }
                        Err(e) => issues.push(Item {
                            relative: path.strip_prefix(root).unwrap_or(Path::new("")).to_owned(),
                            difference: Difference::Unreadable,
                            detail: e.to_string(),
                        }),
                    }
                }
            }
            Err(e) => issues.push(Item {
                relative: path.strip_prefix(root).unwrap_or(Path::new("")).to_owned(),
                difference: Difference::Unreadable,
                detail: e.to_string(),
            }),
        }
    }
    Ok((map, issues, truncated))
}
fn same(left: &Path, right: &Path, cancel: &AtomicBool) -> io::Result<bool> {
    let before = (
        Identity::read(left)?,
        Identity::read(right)?,
        fs::metadata(left)?.modified()?,
        fs::metadata(right)?.modified()?,
    );
    let (mut a, mut b) = (
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x104)
            .open(left)?,
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x104)
            .open(right)?,
    );
    if !a.metadata()?.is_file() || !b.metadata()?.is_file() {
        return Err(io::Error::other("File type changed during comparison."));
    }
    let mut x = vec![0; 128 * 1024];
    let mut y = vec![0; 128 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Comparison cancelled",
            ));
        }
        let n = a.read(&mut x)?;
        let mut m = 0;
        while m < n {
            let count = b.read(&mut y[m..n])?;
            if count == 0 {
                break;
            }
            m += count;
        }
        if n != m || x[..n] != y[..m] {
            return Ok(false);
        }
        if n == 0 {
            if b.read(&mut y[..1])? != 0 {
                return Ok(false);
            }
            break;
        }
    }
    if !before.0.matches(left)
        || !before.1.matches(right)
        || before.2 != fs::metadata(left)?.modified()?
        || before.3 != fs::metadata(right)?.modified()?
    {
        return Err(io::Error::other(
            "File changed during comparison; run Compare again.",
        ));
    }
    Ok(true)
}
pub fn scan(left: &Path, right: &Path, cancel: &AtomicBool) -> io::Result<Report> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Comparison cancelled",
        ));
    }
    let left = fs::canonicalize(left)?;
    let right = fs::canonicalize(right)?;
    let (a, mut issues, ta) = inventory(&left, cancel)?;
    let (b, other, tb) = inventory(&right, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Comparison cancelled",
        ));
    }
    issues.extend(other);
    let names: BTreeSet<_> = a.keys().chain(b.keys()).cloned().collect();
    let mut result = Report {
        items: issues,
        truncated: ta || tb,
    };
    for relative in names {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Comparison cancelled",
            ));
        }
        let mut detail = String::new();
        let difference = match (a.get(&relative), b.get(&relative)) {
            (Some(_), None) => Difference::LeftOnly,
            (None, Some(_)) => Difference::RightOnly,
            (Some(a), Some(b)) => {
                if a.file_type() != b.file_type() {
                    Difference::TypeConflict
                } else if a.is_symlink() {
                    if fs::read_link(left.join(&relative))? == fs::read_link(right.join(&relative))?
                    {
                        Difference::Same
                    } else {
                        Difference::Changed
                    }
                } else if a.is_dir() {
                    Difference::Same
                } else if !a.is_file() {
                    Difference::Unreadable
                } else if a.len() != b.len() {
                    Difference::Changed
                } else {
                    match same(&left.join(&relative), &right.join(&relative), cancel) {
                        Ok(true) => Difference::Same,
                        Ok(false) => Difference::Changed,
                        Err(e) => {
                            detail = e.to_string();
                            Difference::Unreadable
                        }
                    }
                }
            }
            _ => unreachable!(),
        };
        result.items.push(Item {
            relative,
            difference,
            detail,
        });
    }
    result.items.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(result)
}
