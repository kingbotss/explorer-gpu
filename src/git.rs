//! Lightweight Git repository detection, branch reading, and porcelain status badges.
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GitBadge {
    Untracked,
    Added,
    Renamed,
    Modified,
    Deleted,
    Conflict,
}

impl GitBadge {
    pub fn code(self) -> &'static str {
        match self {
            Self::Untracked => "?",
            Self::Added => "A",
            Self::Renamed => "R",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Conflict => "!",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Untracked => "Untracked",
            Self::Added => "Added",
            Self::Renamed => "Renamed",
            Self::Modified => "Modified",
            Self::Deleted => "Deleted",
            Self::Conflict => "Conflicted",
        }
    }
    pub fn color(self) -> u32 {
        match self {
            Self::Untracked | Self::Added => 0x4ec994,
            Self::Renamed => 0xb388eb,
            Self::Modified => 0xe2a03f,
            Self::Deleted | Self::Conflict => 0xe06c75,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RepoStatus {
    pub root: PathBuf,
    pub branch: String,
    pub dirty_count: usize,
    pub badges: HashMap<PathBuf, GitBadge>,
}

impl RepoStatus {
    pub fn badge(&self, path: &Path) -> Option<GitBadge> {
        self.badges.get(path).copied()
    }
}

fn find_repo_root(start: &Path) -> Option<(PathBuf, PathBuf)> {
    let canonical = fs::canonicalize(start).ok()?;
    for ancestor in canonical.ancestors() {
        let dot_git = ancestor.join(".git");
        let Ok(meta) = fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() {
            return Some((ancestor.to_path_buf(), dot_git));
        }
        if meta.is_file() {
            if let Ok(text) = fs::read_to_string(&dot_git) {
                if let Some(gitdir) = text.trim().strip_prefix("gitdir:") {
                    let gitdir = Path::new(gitdir.trim());
                    let resolved = if gitdir.is_absolute() {
                        gitdir.to_path_buf()
                    } else {
                        ancestor.join(gitdir)
                    };
                    return Some((ancestor.to_path_buf(), resolved));
                }
            }
        }
    }
    None
}

fn read_branch(git_dir: &Path) -> String {
    let Ok(head) = fs::read_to_string(git_dir.join("HEAD")) else {
        return "HEAD".into();
    };
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        reference
            .strip_prefix("refs/heads/")
            .or_else(|| reference.rsplit('/').next())
            .unwrap_or(reference)
            .to_owned()
    } else if head.len() >= 7 {
        head[..7].to_owned()
    } else if !head.is_empty() {
        head.to_owned()
    } else {
        "HEAD".into()
    }
}

pub fn parse_porcelain_z(root: &Path, output: &[u8]) -> (usize, HashMap<PathBuf, GitBadge>) {
    let mut badges: HashMap<PathBuf, GitBadge> = HashMap::new();
    let mut dirty_count = 0usize;
    let mut entries = output.split(|&b| b == 0).filter(|s| !s.is_empty());
    while let Some(record) = entries.next() {
        if record.len() < 4 {
            continue;
        }
        let xy = (record[0], record[1]);
        let badge = match xy {
            (b'?', b'?') => GitBadge::Untracked,
            (b'!', b'!') => continue,
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => GitBadge::Conflict,
            (b'R', _) | (_, b'R') | (b'C', _) | (_, b'C') => GitBadge::Renamed,
            (b'D', _) | (_, b'D') => GitBadge::Deleted,
            (b'A', _) => GitBadge::Added,
            (b'M', _) | (_, b'M') | (b'T', _) | (_, b'T') => GitBadge::Modified,
            _ => continue,
        };
        let rel_bytes = &record[3..];
        // In -z mode, renames/copies have the destination path first and original path in next NUL token.
        if matches!(xy.0, b'R' | b'C') || matches!(xy.1, b'R' | b'C') {
            let _ = entries.next();
        }
        let Ok(rel_str) = std::str::from_utf8(rel_bytes) else {
            continue;
        };
        let rel_trimmed = rel_str.trim_end_matches('/');
        if rel_trimmed.is_empty() {
            continue;
        }
        dirty_count += 1;
        let full = root.join(rel_trimmed);
        let mut current = Some(full.as_path());
        while let Some(path) = current {
            if path == root || !path.starts_with(root) {
                break;
            }
            badges
                .entry(path.to_path_buf())
                .and_modify(|existing| {
                    if badge > *existing {
                        *existing = badge;
                    }
                })
                .or_insert(badge);
            current = path.parent();
        }
    }
    (dirty_count, badges)
}

pub fn status(dir: &Path) -> Option<RepoStatus> {
    let (root, git_dir) = find_repo_root(dir)?;
    let branch = read_branch(&git_dir);
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(&root)
        .arg("status")
        .arg("--porcelain=v1")
        .arg("-z")
        .arg("--untracked-files=normal")
        .output()
        .ok();
    let (dirty_count, badges) = match output {
        Some(out) if out.status.success() => parse_porcelain_z(&root, &out.stdout),
        _ => (0, HashMap::new()),
    };
    Some(RepoStatus {
        root,
        branch,
        dirty_count,
        badges,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_and_rolls_up_to_parent_folders() {
        let root = Path::new("/tmp/repo");
        let raw = b" M src/app.rs\0?? src/new/file.rs\0A  README.md\0";
        let (dirty, badges) = parse_porcelain_z(root, raw);
        assert_eq!(dirty, 3);
        assert_eq!(
            badges.get(Path::new("/tmp/repo/src/app.rs")),
            Some(&GitBadge::Modified)
        );
        assert_eq!(
            badges.get(Path::new("/tmp/repo/src/new/file.rs")),
            Some(&GitBadge::Untracked)
        );
        // Parent folder 'src' rolls up Modified (higher priority than Untracked)
        assert_eq!(
            badges.get(Path::new("/tmp/repo/src")),
            Some(&GitBadge::Modified)
        );
        assert_eq!(
            badges.get(Path::new("/tmp/repo/src/new")),
            Some(&GitBadge::Untracked)
        );
        assert_eq!(
            badges.get(Path::new("/tmp/repo/README.md")),
            Some(&GitBadge::Added)
        );
    }

    #[test]
    fn reads_branch_from_head_file() {
        let dir = std::env::temp_dir().join(format!("explorer-git-test-{}", std::process::id()));
        let git_dir = dir.join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        fs::write(git_dir.join("HEAD"), "ref: refs/heads/feature/palette\n").unwrap();
        assert_eq!(read_branch(&git_dir), "feature/palette");
        fs::write(git_dir.join("HEAD"), "abcdef1234567890\n").unwrap();
        assert_eq!(read_branch(&git_dir), "abcdef1");
        let _ = fs::remove_dir_all(&dir);
    }
}
