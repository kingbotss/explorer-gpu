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
#[derive(Clone, Debug)]
pub struct Rules {
    pub pattern: String,
    pub find: String,
    pub replacement: String,
    pub start: usize,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            pattern: "{name}{ext}".into(),
            find: String::new(),
            replacement: String::new(),
            start: 1,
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
        let changed = if rules.find.is_empty() {
            stem.into()
        } else {
            stem.replace(&rules.find, &rules.replacement)
        };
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
