//! Reviewable batch rename plans; all targets remain exclusive.
use crate::fs::{self, Identity};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};
#[derive(Clone, Debug)]
pub struct Rename {
    pub from: PathBuf,
    pub to: PathBuf,
    pub identity: Identity,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchScope {
    #[default]
    First,
    Last,
    All,
    Prefix,
    Suffix,
}
impl MatchScope {
    pub const ALL: [Self; 5] = [
        Self::First,
        Self::Last,
        Self::All,
        Self::Prefix,
        Self::Suffix,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::First => "First",
            Self::Last => "Last",
            Self::All => "All",
            Self::Prefix => "Beginning",
            Self::Suffix => "End",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Self::First => "Replace only the first match in each base name.",
            Self::Last => "Replace only the last match in each base name.",
            Self::All => "Replace every non-overlapping match in each base name.",
            Self::Prefix => "Replace once, only when the base name begins with the match.",
            Self::Suffix => "Replace once, only when the base name ends with the match.",
        }
    }
    fn replace(self, name: &str, find: &str, replacement: &str) -> String {
        if find.is_empty() {
            return name.into();
        }
        match self {
            Self::All => name.replace(find, replacement),
            Self::First => name.replacen(find, replacement, 1),
            Self::Last => {
                if let Some(start) = name.rfind(find) {
                    format!(
                        "{}{}{}",
                        &name[..start],
                        replacement,
                        &name[start + find.len()..]
                    )
                } else {
                    name.into()
                }
            }
            Self::Prefix => {
                if let Some(rest) = name.strip_prefix(find) {
                    format!("{replacement}{rest}")
                } else {
                    name.into()
                }
            }
            Self::Suffix => {
                if let Some(rest) = name.strip_suffix(find) {
                    format!("{rest}{replacement}")
                } else {
                    name.into()
                }
            }
        }
    }
}
#[derive(Clone, Debug)]
pub struct Rules {
    pub pattern: String,
    pub find: String,
    pub replacement: String,
    pub start: usize,
    pub scope: MatchScope,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            pattern: "{name}{ext}".into(),
            find: String::new(),
            replacement: String::new(),
            start: 1,
            scope: MatchScope::default(),
        }
    }
}
pub fn plan(paths: &[PathBuf], rules: &Rules) -> io::Result<Vec<Rename>> {
    if paths.len() > 4096 {
        return Err(io::Error::other(
            "Batch rename supports up to 4,096 selected items.",
        ));
    }
    let mut result = Vec::new();
    let mut targets = HashSet::new();
    for (index, path) in paths.iter().enumerate() {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| io::Error::other("Batch rename requires Unicode filenames."))?;
        let is_dir = std::fs::symlink_metadata(path)?.is_dir();
        let stem = if is_dir {
            name
        } else {
            path.file_stem().and_then(|s| s.to_str()).unwrap_or(name)
        };
        let ext = if is_dir {
            String::new()
        } else {
            path.extension()
                .map(|s| format!(".{}", s.to_string_lossy()))
                .unwrap_or_default()
        };
        let changed = rules.scope.replace(stem, &rules.find, &rules.replacement);
        let mut output = String::new();
        let mut rest = rules.pattern.as_str();
        while let Some(start) = rest.find('{') {
            output.push_str(&rest[..start]);
            let end = rest[start..]
                .find('}')
                .ok_or_else(|| io::Error::other("Close the rename token with }."))?
                + start;
            let token = &rest[start + 1..end];
            match token {
                "name" => output.push_str(&changed),
                "ext" => output.push_str(&ext),
                "date" => output.push_str(
                    &fs::date(std::fs::metadata(path)?.modified()?)
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .replace('-', ""),
                ),
                "n" => output.push_str(
                    &rules
                        .start
                        .checked_add(index)
                        .ok_or_else(|| io::Error::other("Number overflow"))?
                        .to_string(),
                ),
                _ if token.starts_with("n:") => {
                    let width = token[2..]
                        .parse::<usize>()
                        .ok()
                        .filter(|n| *n <= 12)
                        .ok_or_else(|| {
                            io::Error::other("Number width must be between 0 and 12.")
                        })?;
                    output.push_str(&format!(
                        "{:0width$}",
                        rules
                            .start
                            .checked_add(index)
                            .ok_or_else(|| io::Error::other("Number overflow"))?
                    ));
                }
                _ => {
                    return Err(io::Error::other(
                        "Use {name}, {ext}, {date}, {n}, or {n:03}.",
                    ));
                }
            }
            rest = &rest[end + 1..];
        }
        output.push_str(rest);
        fs::validate_name(&output)?;
        let to = path.parent().unwrap_or(Path::new("/")).join(output);
        let key = to.to_string_lossy().to_lowercase();
        if !targets.insert(key) {
            return Err(io::Error::other("Two items would receive the same name."));
        }
        if to == *path {
            continue;
        }
        match std::fs::symlink_metadata(&to) {
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "{} already exists; choose another pattern.",
                    to.display()
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        result.push(Rename {
            from: path.clone(),
            to,
            identity: Identity::read(path)?,
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "explorer-rename-matches-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&root).unwrap();
            Self(root)
        }
        fn file(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, b"original").unwrap();
            path
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn repeated_zeros_have_explicit_first_last_all_and_anchored_results() {
        let f = Fixture::new();
        let source = f.file("0001200.txt");
        for (scope, expected) in [
            (MatchScope::First, "01200.txt"),
            (MatchScope::Last, "00012.txt"),
            (MatchScope::All, "012.txt"),
            (MatchScope::Prefix, "01200.txt"),
            (MatchScope::Suffix, "00012.txt"),
        ] {
            let rules = Rules {
                find: "00".into(),
                scope,
                ..Default::default()
            };
            let result = plan(&[source.clone()], &rules).unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].to, f.0.join(expected));
            assert!(source.exists());
        }
        assert_eq!(Rules::default().scope, MatchScope::First);
    }
    #[test]
    fn only_all_replaces_every_non_overlapping_match_and_never_reprocesses_replacement() {
        assert_eq!(MatchScope::First.replace("000", "00", "X"), "X0");
        assert_eq!(MatchScope::Last.replace("000", "00", "X"), "0X");
        assert_eq!(MatchScope::All.replace("0000", "00", "X"), "XX");
        assert_eq!(
            MatchScope::First.replace("0001200", "00", "0000"),
            "000001200"
        );
        assert_eq!(
            MatchScope::All.replace("0001200", "00", "0000"),
            "00000120000"
        );
    }
    #[test]
    fn anchored_matches_do_not_replace_internal_matches_and_empty_find_is_disabled() {
        for scope in MatchScope::ALL {
            assert_eq!(scope.replace("0001200", "", "X"), "0001200");
            assert_eq!(scope.replace("0001200", "missing", "X"), "0001200");
        }
        assert_eq!(MatchScope::Prefix.replace("a00b", "00", "X"), "a00b");
        assert_eq!(MatchScope::Suffix.replace("a00b", "00", "X"), "a00b");
    }
    #[test]
    fn unicode_literals_and_extensions_are_preserved() {
        let f = Fixture::new();
        let source = f.file("猫00猫00😀.00");
        for (scope, expected) in [
            (MatchScope::First, "猫X猫00😀.00"),
            (MatchScope::Last, "猫00猫X😀.00"),
            (MatchScope::All, "猫X猫X😀.00"),
        ] {
            let rules = Rules {
                find: "00".into(),
                replacement: "X".into(),
                scope,
                ..Default::default()
            };
            assert_eq!(
                plan(&[source.clone()], &rules).unwrap()[0].to,
                f.0.join(expected)
            );
        }
        assert_eq!(MatchScope::Last.replace("猫😀猫😀", "猫", "犬"), "猫😀犬😀");
        assert_eq!(MatchScope::First.replace("ABCabc", "abc", "X"), "ABCX");
    }
    #[test]
    fn match_scopes_apply_to_whole_directory_names_and_literal_replacements() {
        let f = Fixture::new();
        let source = f.0.join("00.folder00");
        std::fs::create_dir(&source).unwrap();
        let rules = Rules {
            find: "00".into(),
            replacement: "{n}".into(),
            scope: MatchScope::Suffix,
            ..Default::default()
        };
        assert_eq!(
            plan(&[source], &rules).unwrap()[0].to,
            f.0.join("00.folder{n}")
        );
    }
    #[test]
    fn scoped_replacements_still_reject_existing_and_duplicate_targets() {
        let f = Fixture::new();
        let a = f.file("00a.txt");
        let b = f.file("a00.txt");
        let rules = Rules {
            find: "00".into(),
            scope: MatchScope::All,
            ..Default::default()
        };
        assert!(
            plan(&[a.clone(), b], &rules)
                .unwrap_err()
                .to_string()
                .contains("same name")
        );
        let target = f.file("a.txt");
        assert!(
            plan(
                &[a.clone()],
                &Rules {
                    scope: MatchScope::First,
                    ..rules
                }
            )
            .is_err()
        );
        assert_eq!(std::fs::read(a).unwrap(), b"original");
        assert_eq!(std::fs::read(target).unwrap(), b"original");
    }
}
