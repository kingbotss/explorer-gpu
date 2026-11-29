//! Structured, cancellable filename/content search, without following links.
use crate::fs::{self, Entry, Listing};
use std::os::unix::fs::OpenOptionsExt;
use std::{
    io::{self, Read},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
#[derive(Clone, Debug, Default)]
pub struct Query {
    pub name: String,
    pub content: Option<String>,
    pub extensions: Vec<String>,
    pub min: Option<u64>,
    pub max: Option<u64>,
    pub after: Option<SystemTime>,
    pub before: Option<SystemTime>,
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn tokens(text: &str) -> io::Result<Vec<String>> {
    let mut result = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    for c in text.chars() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                token.push(c);
            }
        } else if matches!(c, '\'' | '"') {
            quote = Some(c);
        } else if c.is_whitespace() {
            if !token.is_empty() {
                result.push(std::mem::take(&mut token));
            }
        } else {
            token.push(c);
        }
    }
    if quote.is_some() {
        return Err(invalid("Close the quoted search phrase."));
    }
    if !token.is_empty() {
        result.push(token);
    }
    Ok(result)
}
fn size(value: &str) -> io::Result<u64> {
    let value = value.to_ascii_lowercase();
    let (digits, factor) = if let Some(s) = value.strip_suffix("gb") {
        (s, 1024u64.pow(3))
    } else if let Some(s) = value.strip_suffix("mb") {
        (s, 1024u64.pow(2))
    } else if let Some(s) = value.strip_suffix("kb") {
        (s, 1024)
    } else {
        (value.strip_suffix('b').unwrap_or(&value), 1)
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(factor))
        .ok_or_else(|| invalid("Size must be an integer, optionally followed by KB, MB, or GB."))
}
fn date(value: &str) -> io::Result<SystemTime> {
    let parts: Vec<_> = value.split('-').collect();
    if parts.len() != 3 {
        return Err(invalid("Dates use YYYY-MM-DD."));
    }
    let (y, m, d) = (
        parts[0].parse::<i64>().unwrap_or(0),
        parts[1].parse::<i64>().unwrap_or(0),
        parts[2].parse::<i64>().unwrap_or(0),
    );
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=days).contains(&d) {
        return Err(invalid("Enter a valid date between 1970 and 9999."));
    }
    let y = y - i64::from(m <= 2);
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    Ok(UNIX_EPOCH + std::time::Duration::from_secs(days as u64 * 86400))
}
impl Query {
    pub fn parse(text: &str) -> io::Result<Self> {
        let mut q = Self::default();
        for token in tokens(text)? {
            let Some((key, value)) = token.split_once(':') else {
                if !q.name.is_empty() {
                    q.name.push(' ');
                }
                q.name.push_str(&token);
                continue;
            };
            match key {
                "name" => q.name = value.into(),
                "content" => {
                    if value.is_empty() {
                        return Err(invalid("Enter text after content:."));
                    }
                    q.content = Some(value.to_lowercase());
                }
                "ext" => {
                    q.extensions = value
                        .split(',')
                        .map(|s| s.trim_start_matches('.').to_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                }
                "min" => q.min = Some(size(value)?),
                "max" => q.max = Some(size(value)?),
                "after" => q.after = Some(date(value)?),
                "before" => q.before = Some(date(value)?),
                _ => {
                    if !q.name.is_empty() {
                        q.name.push(' ');
                    }
                    q.name.push_str(&token);
                }
            }
        }
        if q.min.zip(q.max).is_some_and(|(a, b)| a > b) {
            return Err(invalid("Minimum size exceeds maximum size."));
        }
        if q.after.zip(q.before).is_some_and(|(a, b)| a > b) {
            return Err(invalid("The date range is reversed."));
        }
        Ok(q)
    }
    pub fn metadata_matches(&self, e: &Entry) -> bool {
        e.name.to_lowercase().contains(&self.name.to_lowercase())
            && (self.extensions.is_empty()
                || e.path.extension().is_some_and(|ext| {
                    self.extensions
                        .contains(&ext.to_string_lossy().to_lowercase())
                }))
            && self.min.is_none_or(|n| !e.directory && e.bytes >= n)
            && self.max.is_none_or(|n| !e.directory && e.bytes <= n)
            && self.after.is_none_or(|d| e.modified >= d)
            && self
                .before
                .is_none_or(|d| e.modified < d + std::time::Duration::from_secs(86400))
    }
}
pub fn find_content_match(text: &str, needle_lower: &str) -> Option<(usize, usize)> {
    if needle_lower.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    let byte_offset = lower.find(needle_lower)?;
    let prefix = &lower[..byte_offset];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map_or(0, |i| i + 1);
    let col = prefix[line_start..].chars().count() + 1;
    Some((line, col))
}

pub fn search(
    root: &Path,
    query: &Query,
    hidden: bool,
    cancel: &AtomicBool,
) -> io::Result<Listing> {
    std::fs::read_dir(root)?;
    let mut stack = vec![root.to_owned()];
    let mut result = Listing::default();
    while let Some(path) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match fs::list(&path, hidden, cancel) {
            Ok(listing) => {
                result.skipped += listing.skipped;
                for mut entry in listing.entries {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if entry.navigable() && !entry.symlink {
                        stack.push(entry.path.clone());
                    }
                    if !query.metadata_matches(&entry) {
                        continue;
                    }
                    if let Some(needle) = &query.content {
                        if entry.directory
                            || entry.symlink
                            || entry.bytes > crate::editor::MAX_BYTES as u64
                        {
                            continue;
                        }
                        let mut bytes = Vec::new();
                        match std::fs::OpenOptions::new()
                            .read(true)
                            .custom_flags(0x104)
                            .open(&entry.path)
                            .and_then(|f| {
                                f.take(crate::editor::MAX_BYTES as u64 + 1)
                                    .read_to_end(&mut bytes)
                            }) {
                            Ok(_) => match crate::editor::Encoding::decode(&bytes) {
                                Ok((_, text)) => {
                                    if let Some(loc) = find_content_match(&text, needle) {
                                        entry.content_match = Some(loc);
                                    } else {
                                        continue;
                                    }
                                }
                                Err(_) => continue,
                            },
                            Err(_) => {
                                result.skipped += 1;
                                continue;
                            }
                        }
                    }
                    result.entries.push(entry);
                    if result.entries.len() >= 10_000 {
                        result.truncated = true;
                        return Ok(result);
                    }
                }
            }
            Err(_) => result.skipped += 1,
        }
    }
    Ok(result)
}
