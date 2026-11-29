//! Folder presentation and grouping, independent of the GUI.
use crate::fs::{self, Entry};
use std::{ops::Range, time::SystemTime};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum View {
    #[default]
    Details,
    LargeIcons,
    ExtraLargeIcons,
    MediumIcons,
    SmallIcons,
    List,
    Tiles,
    Content,
    Compact,
}
impl View {
    pub const ALL: [Self; 9] = [
        Self::ExtraLargeIcons,
        Self::LargeIcons,
        Self::MediumIcons,
        Self::SmallIcons,
        Self::List,
        Self::Details,
        Self::Tiles,
        Self::Content,
        Self::Compact,
    ];
    pub fn decode(n: u8) -> Self {
        [
            Self::Details,
            Self::LargeIcons,
            Self::ExtraLargeIcons,
            Self::MediumIcons,
            Self::SmallIcons,
            Self::List,
            Self::Tiles,
            Self::Content,
            Self::Compact,
        ]
        .get(n as usize)
        .copied()
        .unwrap_or_default()
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Details => "Details",
            Self::Compact => "Compact details",
            Self::LargeIcons => "Large icons",
            Self::ExtraLargeIcons => "Extra large icons",
            Self::MediumIcons => "Medium icons",
            Self::SmallIcons => "Small icons",
            Self::List => "List",
            Self::Tiles => "Tiles",
            Self::Content => "Content",
        }
    }
    pub fn details(self) -> bool {
        matches!(self, Self::Details | Self::Compact)
    }
    pub fn columns(self) -> usize {
        match self {
            Self::LargeIcons => 4,
            Self::ExtraLargeIcons => 3,
            Self::MediumIcons => 6,
            Self::SmallIcons => 4,
            Self::List => 3,
            Self::Tiles => 2,
            _ => 1,
        }
    }
    pub fn height(self) -> f32 {
        match self {
            Self::LargeIcons => 154.,
            Self::ExtraLargeIcons => 204.,
            Self::MediumIcons => 122.,
            Self::SmallIcons => 42.,
            Self::List => 33.,
            Self::Tiles => 76.,
            Self::Content => 86.,
            Self::Compact => 25.,
            Self::Details => 33.,
        }
    }
    pub fn icon(self) -> f32 {
        match self {
            Self::ExtraLargeIcons => 88.,
            Self::LargeIcons => 48.,
            Self::MediumIcons => 36.,
            Self::Tiles | Self::Content => 40.,
            _ => 20.,
        }
    }
    pub fn vertical(self) -> bool {
        matches!(
            self,
            Self::ExtraLargeIcons | Self::LargeIcons | Self::MediumIcons
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Group {
    #[default]
    None,
    Kind,
    Extension,
    Modified,
    Size,
}
impl Group {
    pub const ALL: [Self; 5] = [
        Self::None,
        Self::Kind,
        Self::Extension,
        Self::Modified,
        Self::Size,
    ];
    pub fn decode(n: u8) -> Self {
        Self::ALL.get(n as usize).copied().unwrap_or_default()
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Kind => "Type",
            Self::Extension => "Extension",
            Self::Modified => "Date modified",
            Self::Size => "Size",
        }
    }
    pub fn key(self, e: &Entry, bytes: Option<u64>, now: SystemTime) -> (String, String) {
        match self {
            Self::None => (String::new(), String::new()),
            Self::Kind => (e.kind.to_lowercase(), e.kind.clone()),
            Self::Extension => {
                let label = if e.directory {
                    "Folders".into()
                } else {
                    e.path
                        .extension()
                        .filter(|s| !s.is_empty())
                        .map(|s| format!(".{}", s.to_string_lossy().to_lowercase()))
                        .unwrap_or_else(|| "No extension".into())
                };
                (
                    if e.directory {
                        String::new()
                    } else {
                        label.clone()
                    },
                    label,
                )
            }
            Self::Size => {
                let (rank, label) = match bytes {
                    None => (5, "Not calculated"),
                    Some(0) => (0, "Empty"),
                    Some(n) if n < 1024 * 1024 => (1, "Small — under 1 MB"),
                    Some(n) if n < 100 * 1024 * 1024 => (2, "Medium — 1–100 MB"),
                    Some(n) if n < 1024 * 1024 * 1024 => (3, "Large — 100 MB–1 GB"),
                    Some(_) => (4, "Huge — 1 GB or more"),
                };
                (rank.to_string(), label.into())
            }
            Self::Modified => {
                let date = fs::date(e.modified);
                let today = fs::date(now);
                let day = |s: &str| s.get(..10).unwrap_or(s).to_owned();
                let yesterday = previous_day(&day(&today));
                let (rank, label) = if !date.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                    (6, "Unknown date")
                } else if e.modified > now && day(&date) != day(&today) {
                    (0, "Future")
                } else if day(&date) == day(&today) {
                    (1, "Today")
                } else if Some(day(&date)) == yesterday {
                    (2, "Yesterday")
                } else {
                    match now.duration_since(e.modified).unwrap_or_default().as_secs() / 86400 {
                        0..=6 => (3, "Previous 7 days"),
                        7..=29 => (4, "Previous 30 days"),
                        _ => (5, "Older"),
                    }
                };
                (rank.to_string(), label.into())
            }
        }
    }
}

// Yesterday is a local calendar date, rather than a timestamp 24 hours ago:
// the latter can skip a day at the start of a daylight-saving transition.
fn previous_day(date: &str) -> Option<String> {
    let mut parts = date.split('-');
    let mut year = parts.next()?.parse::<u32>().ok()?;
    let mut month = parts.next()?.parse::<u32>().ok()?;
    let mut day = parts.next()?.parse::<u32>().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if day > 1 {
        day -= 1;
    } else {
        if month == 1 {
            year = year.checked_sub(1)?;
            month = 12;
        } else {
            month -= 1;
        }
        day = match month {
            4 | 6 | 9 | 11 => 30,
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            _ => 31,
        };
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Column {
    Name,
    Modified,
    Kind,
    Size,
    Created,
    Extension,
    Permissions,
    Location,
}
impl Column {
    pub const ALL: [Self; 8] = [
        Self::Name,
        Self::Modified,
        Self::Kind,
        Self::Size,
        Self::Created,
        Self::Extension,
        Self::Permissions,
        Self::Location,
    ];
    pub fn decode(n: u8) -> Option<Self> {
        Self::ALL.get(n as usize).copied()
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Modified => "Date modified",
            Self::Kind => "Type",
            Self::Size => "Size",
            Self::Created => "Date created",
            Self::Extension => "Extension",
            Self::Permissions => "Permissions",
            Self::Location => "Folder path",
        }
    }
    pub fn text(self, e: &Entry) -> String {
        match self {
            Self::Name => e.name.clone(),
            Self::Modified => fs::date(e.modified),
            Self::Created => e.created.map(fs::date).unwrap_or_else(|| "—".into()),
            Self::Kind => e.kind.clone(),
            Self::Size => fs::human_size(e.bytes),
            Self::Extension => {
                if e.directory {
                    String::new()
                } else {
                    e.path
                        .extension()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                }
            }
            Self::Permissions => format!("{:04o}", e.mode & 0o7777),
            Self::Location => e
                .path
                .parent()
                .unwrap_or(&e.path)
                .to_string_lossy()
                .into_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub view: View,
    pub group: Group,
    pub group_descending: bool,
    pub order: Vec<Column>,
    pub widths: [u16; 4],
}
impl Default for Presentation {
    fn default() -> Self {
        Self {
            view: View::Details,
            group: Group::None,
            group_descending: false,
            order: Column::ALL[..4].to_vec(),
            widths: [160, 100, 110, 240],
        }
    }
}
impl Presentation {
    pub fn normalize(&mut self) {
        let mut seen = Vec::new();
        self.order.retain(|c| {
            if seen.contains(c) {
                false
            } else {
                seen.push(*c);
                true
            }
        });
        if !self.order.contains(&Column::Name) {
            self.order.insert(0, Column::Name);
        }
        self.widths = self.widths.map(|w| w.clamp(64, 1000));
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Header {
        key: String,
        label: String,
        count: usize,
    },
    Items(Range<usize>),
}
pub fn rows(
    keys: &[(String, String)],
    columns: usize,
    collapsed: &std::collections::HashSet<String>,
    grouped: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut start = 0;
    while start < keys.len() {
        let mut end = start + 1;
        if grouped {
            while end < keys.len() && keys[end].0 == keys[start].0 {
                end += 1;
            }
        } else {
            end = keys.len();
        }
        if grouped {
            rows.push(Row::Header {
                key: keys[start].0.clone(),
                label: keys[start].1.clone(),
                count: end - start,
            });
        }
        if !grouped || !collapsed.contains(&keys[start].0) {
            let mut i = start;
            while i < end {
                let next = (i + columns.max(1)).min(end);
                rows.push(Row::Items(i..next));
                i = next;
            }
        }
        start = end;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn yesterday_uses_calendar_arithmetic_across_month_year_and_leap_boundaries() {
        for (date, expected) in [
            ("2026-03-01", "2026-02-28"),
            ("2024-03-01", "2024-02-29"),
            ("2100-03-01", "2100-02-28"),
            ("2000-03-01", "2000-02-29"),
            ("2026-01-01", "2025-12-31"),
            ("2026-03-09", "2026-03-08"),
        ] {
            assert_eq!(previous_day(date).as_deref(), Some(expected));
        }
    }
    #[test]
    fn groups_do_not_mix_in_icon_rows_and_can_collapse() {
        let keys = vec![("a".into(), "A".into()); 3]
            .into_iter()
            .chain(vec![("b".into(), "B".into()); 2])
            .collect::<Vec<_>>();
        let r = rows(&keys, 4, &Default::default(), true);
        assert_eq!(r.len(), 4);
        assert_eq!(r[1], Row::Items(0..3));
        assert_eq!(r[3], Row::Items(3..5));
        let r = rows(
            &keys,
            4,
            &std::collections::HashSet::from(["a".into()]),
            true,
        );
        assert_eq!(r.len(), 3);
        assert_eq!(r[2], Row::Items(3..5));
    }
    #[test]
    fn invalid_column_preferences_keep_name_and_remove_duplicates() {
        let mut p = Presentation::default();
        p.order = vec![Column::Size, Column::Size];
        p.widths = [0, 65535, 200, 100];
        p.normalize();
        assert_eq!(p.order, vec![Column::Name, Column::Size]);
        assert_eq!(p.widths, [64, 1000, 200, 100]);
    }
}
