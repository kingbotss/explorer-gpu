use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
#[derive(Clone, Debug, Default)]
pub struct Session {
    pub tabs: Vec<PathBuf>,
    pub active: usize,
    pub favorites: Vec<PathBuf>,
    pub hidden: bool,
    pub grid: bool,
    pub preview: bool,
    pub dark: bool,
    pub split: bool,
    pub layouts: Vec<FolderLayout>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderLayout {
    pub path: PathBuf,
    pub sort: u8,
    pub descending: bool,
    pub grid: bool,
    pub columns: [u16; 4],
    pub presentation: crate::views::Presentation,
}
impl Session {
    pub fn location() -> PathBuf {
        home().join("Library/Application Support/Explorer/session")
    }
    pub fn load(path: &Path) -> Self {
        let mut text = String::new();
        if fs::File::open(path)
            .and_then(|f| f.take(1024 * 1024).read_to_string(&mut text))
            .is_err()
        {
            return Self::default();
        }
        Self::decode(&text)
    }
    fn decode(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once(' ') else {
                continue;
            };
            match key {
                "tab" if s.tabs.len() < 64 => {
                    if let Some(p) = decode_path(value) {
                        if p.is_absolute() {
                            s.tabs.push(p);
                        }
                    }
                }
                "pin" if s.favorites.len() < 128 => {
                    if let Some(p) = decode_path(value) {
                        if p.is_absolute() && !s.favorites.contains(&p) {
                            s.favorites.push(p);
                        }
                    }
                }
                "active" => s.active = value.parse().unwrap_or(0),
                "hidden" => s.hidden = value == "1",
                "grid" => s.grid = value == "1",
                "preview" => s.preview = value == "1",
                "dark" => s.dark = value == "1",
                "split" => s.split = value == "1",
                "layout" if s.layouts.len() < 128 => {
                    let parts: Vec<_> = value.split_whitespace().collect();
                    if parts.len() == 8 {
                        if let Some(path) = decode_path(parts[0]).filter(|p| p.is_absolute()) {
                            let mut columns = [260, 160, 110, 90];
                            for (index, column) in columns.iter_mut().enumerate() {
                                *column = parts[index + 4]
                                    .parse::<u16>()
                                    .unwrap_or(*column)
                                    .clamp(64, 1000);
                            }
                            s.layouts.push(FolderLayout {
                                path,
                                sort: parts[1].parse::<u8>().unwrap_or(0).min(7),
                                descending: parts[2] == "1",
                                grid: parts[3] == "1",
                                columns,
                                presentation: crate::views::Presentation {
                                    view: if parts[3] == "1" {
                                        crate::views::View::LargeIcons
                                    } else {
                                        crate::views::View::Details
                                    },
                                    ..Default::default()
                                },
                            });
                        }
                    }
                }
                "presentation" => {
                    let parts: Vec<_> = value.split_whitespace().collect();
                    if parts.len() == 9 {
                        if let Some(layout) = decode_path(parts[0])
                            .and_then(|path| s.layouts.iter_mut().find(|l| l.path == path))
                        {
                            let mut presentation = crate::views::Presentation {
                                view: crate::views::View::decode(parts[1].parse().unwrap_or(0)),
                                group: crate::views::Group::decode(parts[2].parse().unwrap_or(0)),
                                group_descending: parts[3] == "1",
                                order: parts[4]
                                    .split(',')
                                    .filter_map(|s| {
                                        s.parse().ok().and_then(crate::views::Column::decode)
                                    })
                                    .collect(),
                                widths: std::array::from_fn(|i| {
                                    parts[i + 5].parse().unwrap_or(160)
                                }),
                            };
                            presentation.normalize();
                            layout.presentation = presentation;
                        }
                    }
                }
                _ => {}
            }
        }
        s.active = s.active.min(s.tabs.len().saturating_sub(1));
        s
    }
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Missing settings directory"))?;
        fs::create_dir_all(parent)?;
        let mut text = format!(
            "explorer-session 1\nactive {}\nhidden {}\ngrid {}\npreview {}\ndark {}\n",
            self.active,
            u8::from(self.hidden),
            u8::from(self.grid),
            u8::from(self.preview),
            u8::from(self.dark)
        );
        for p in self.tabs.iter().take(64) {
            text.push_str(&format!("tab {}\n", encode_path(p)));
        }
        for p in self.favorites.iter().take(128) {
            text.push_str(&format!("pin {}\n", encode_path(p)));
        }
        text.push_str(&format!("split {}\n", u8::from(self.split)));
        for layout in self.layouts.iter().rev().take(128) {
            text.push_str(&format!(
                "layout {} {} {} {} {} {} {} {}\n",
                encode_path(&layout.path),
                layout.sort,
                u8::from(layout.descending),
                u8::from(layout.grid),
                layout.columns[0],
                layout.columns[1],
                layout.columns[2],
                layout.columns[3]
            ));
            let p = &layout.presentation;
            text.push_str(&format!(
                "presentation {} {} {} {} {} {} {} {} {}\n",
                encode_path(&layout.path),
                p.view as u8,
                p.group as u8,
                u8::from(p.group_descending),
                p.order
                    .iter()
                    .map(|c| (*c as u8).to_string())
                    .collect::<Vec<_>>()
                    .join(","),
                p.widths[0],
                p.widths[1],
                p.widths[2],
                p.widths[3]
            ));
        }
        let tmp = parent.join(format!(
            ".session-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let result = (|| {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}
pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}
pub fn expand_path(text: &str, current: &Path) -> PathBuf {
    let text = text.trim();
    if text == "~" {
        home()
    } else if let Some(tail) = text.strip_prefix("~/") {
        home().join(tail)
    } else {
        let p = PathBuf::from(text);
        if p.is_absolute() { p } else { current.join(p) }
    }
}
pub(crate) fn encode_path(p: &Path) -> String {
    p.as_os_str()
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
pub fn decode_path(s: &str) -> Option<PathBuf> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect();
    let bytes = bytes?;
    if bytes.contains(&0) {
        return None;
    }
    Some(std::ffi::OsString::from_vec(bytes).into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_unicode_newlines_and_raw_paths() {
        for p in [
            PathBuf::from("/tmp/hello\nworld 你好"),
            PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/\xff".to_vec())),
        ] {
            assert_eq!(decode_path(&encode_path(&p)), Some(p));
        }
    }
    #[test]
    fn corrupt_settings_are_tolerated() {
        let s = Session::decode("active 999\ntab nonsense\ntab 2f746d70\npin 00\ndark 1");
        assert_eq!(s.tabs, [PathBuf::from("/tmp")]);
        assert_eq!(s.active, 0);
        assert!(s.favorites.is_empty());
        assert!(s.dark);
    }
    #[test]
    fn relative_settings_paths_are_rejected() {
        assert!(Session::decode("tab 68656c6c6f").tabs.is_empty());
    }
    #[test]
    fn relative_navigation_uses_current_directory() {
        assert_eq!(
            expand_path("folder", Path::new("/tmp")),
            PathBuf::from("/tmp/folder")
        );
    }
    #[test]
    fn old_folder_layouts_migrate_without_losing_icon_mode_or_widths() {
        let s = Session::decode("layout 2f746d70 3 1 1 300 180 120 100\n");
        let layout = &s.layouts[0];
        assert_eq!(layout.columns, [300, 180, 120, 100]);
        assert_eq!(layout.presentation.view, crate::views::View::LargeIcons);
        assert_eq!(layout.presentation.group, crate::views::Group::None);
    }
    #[test]
    fn malformed_presentation_is_bounded_and_name_remains_visible() {
        let s = Session::decode(
            "layout 2f746d70 0 0 0 260 160 110 90\npresentation 2f746d70 255 255 0 3,3,99 0 65535 100 200\n",
        );
        let p = &s.layouts[0].presentation;
        assert_eq!(p.view, crate::views::View::Details);
        assert_eq!(p.group, crate::views::Group::None);
        assert_eq!(
            p.order,
            [crate::views::Column::Name, crate::views::Column::Size]
        );
        assert_eq!(p.widths, [64, 1000, 100, 200]);
    }
}
