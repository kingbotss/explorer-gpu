//! Classify local media without changing how folders or application bundles open.
use std::path::Path;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum MediaKind {
    Image = 1,
    Video = 2,
    Pdf = 3,
    Audio = 4,
}
pub(crate) fn extension(path: &Path) -> Option<MediaKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "tif" | "tiff" | "heic" | "heif" | "webp"
        | "ico" | "icns" | "svg" | "avif" | "jxl" | "jpe" | "jfif" | "jif" | "pjpeg" | "pjp"
        | "apng" | "dib" | "tga" | "dds" | "exr" | "hdr" | "psd" | "jp2" | "j2k" | "jpf"
        | "jpx" | "pbm" | "pgm" | "ppm" | "pnm" | "qoi" | "dng" | "cr2" | "cr3" | "nef" | "nrw"
        | "arw" | "orf" | "rw2" | "raf" | "pef" | "srw" => Some(MediaKind::Image),
        "mp4" | "mov" | "m4v" | "avi" | "mkv" | "webm" | "mpg" | "mpeg" | "mpe" | "mpv" | "m2v"
        | "mts" | "m2ts" | "vob" | "ogv" | "3gp" | "3g2" | "flv" | "f4v" | "wmv" | "asf"
        | "mxf" | "divx" => Some(MediaKind::Video),
        "mp3" | "wav" | "wave" | "m4a" | "m4b" | "aac" | "aif" | "aiff" | "aifc" | "caf"
        | "flac" | "opus" | "ogg" | "oga" | "wma" | "ac3" | "amr" | "ape" | "alac" | "aax" => {
            Some(MediaKind::Audio)
        }
        "pdf" => Some(MediaKind::Pdf),
        _ => None,
    }
}
pub fn kind(path: &Path) -> Option<MediaKind> {
    std::fs::canonicalize(path)
        .ok()
        .and_then(|p| extension(&p))
        .or_else(|| extension(path))
}

/// A snapshot of media in the opened file's folder. Keep symlink locations so
/// navigation stays in that folder even when a link targets another directory.
#[derive(Debug)]
pub struct MediaFile {
    pub path: std::path::PathBuf,
    pub kind: MediaKind,
}
#[derive(Debug)]
pub struct Playlist {
    pub files: Vec<MediaFile>,
    pub index: usize,
}
pub fn playlist(path: &Path, opened_kind: MediaKind) -> std::io::Result<Playlist> {
    let opened = std::path::absolute(path)?;
    let mut files = Vec::new();
    if opened_kind != MediaKind::Pdf {
        if let Some(parent) = opened.parent() {
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path
                        .file_name()
                        .is_some_and(|s| s.as_encoded_bytes().starts_with(b"."))
                        || !path.is_file()
                    {
                        continue;
                    }
                    if let Some(kind) = kind(&path).filter(|k| *k != MediaKind::Pdf) {
                        files.push(MediaFile { path, kind });
                    }
                }
            }
        }
    }
    if !files.iter().any(|f| f.path == opened) {
        files.push(MediaFile {
            path: opened.clone(),
            kind: opened_kind,
        });
    }
    files.sort_by(|a, b| {
        crate::fs::natural_cmp(
            &a.path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase(),
            &b.path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase(),
        )
        .then_with(|| a.path.cmp(&b.path))
    });
    let index = files.iter().position(|f| f.path == opened).unwrap();
    Ok(Playlist { files, index })
}
pub mod conversion;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classifies_images_case_insensitively() {
        for p in ["photo.JPG", "image.heic", "pic.webp", "animation.gif"] {
            assert_eq!(kind(Path::new(p)), Some(MediaKind::Image));
        }
    }
    #[test]
    fn classifies_video_containers() {
        for p in ["movie.mp4", "clip.MOV", "video.m4v", "recording.mkv"] {
            assert_eq!(kind(Path::new(p)), Some(MediaKind::Video));
        }
    }
    #[test]
    fn pdf_and_other_files() {
        assert_eq!(kind(Path::new("document.PDF")), Some(MediaKind::Pdf));
        assert_eq!(kind(Path::new("notes.txt")), None);
        assert_eq!(kind(Path::new("data")), None);
    }
    #[test]
    fn extensionless_symlink_uses_target_kind() {
        let root = std::env::temp_dir().join(format!("explorer-media-kind-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("photo.jpg"), b"test").unwrap();
        std::os::unix::fs::symlink("photo.jpg", root.join("link")).unwrap();
        assert_eq!(kind(&root.join("link")), Some(MediaKind::Image));
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn misleading_symlink_name_uses_target_kind() {
        let root =
            std::env::temp_dir().join(format!("explorer-media-link-kind-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("photo.jpg"), b"test").unwrap();
        std::os::unix::fs::symlink("photo.jpg", root.join("link.pdf")).unwrap();
        assert_eq!(kind(&root.join("link.pdf")), Some(MediaKind::Image));
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn expanded_formats_include_audio_and_do_not_capture_source_code() {
        for name in [
            "image.AVIF",
            "raw.dng",
            "photo.NEF",
            "texture.dds",
            "image.jp2",
        ] {
            assert_eq!(kind(Path::new(name)), Some(MediaKind::Image));
        }
        for name in ["clip.MTS", "clip.m2ts", "clip.WMV", "clip.flv", "clip.3gp"] {
            assert_eq!(kind(Path::new(name)), Some(MediaKind::Video));
        }
        for name in [
            "sound.FLAC",
            "sound.opus",
            "sound.ogg",
            "sound.wav",
            "sound.m4a",
        ] {
            assert_eq!(kind(Path::new(name)), Some(MediaKind::Audio));
        }
        for name in ["source.ts", "source.rs", "source.js", "file.html"] {
            assert_eq!(kind(Path::new(name)), None);
        }
    }
    #[test]
    fn playlist_mixes_media_in_natural_order_and_stays_in_symlink_folder() {
        let root = std::env::temp_dir().join(format!("explorer-playlist-{}", std::process::id()));
        std::fs::create_dir_all(root.join("elsewhere")).unwrap();
        for name in [
            "photo10.jpg",
            "photo2.png",
            "photo1.mkv",
            "photo3.flac",
            "notes.txt",
            "document.pdf",
            ".hidden.png",
            "elsewhere/original.webp",
        ] {
            std::fs::write(root.join(name), b"test").unwrap();
        }
        std::fs::create_dir(root.join("folder.jpg")).unwrap();
        std::os::unix::fs::symlink("elsewhere/original.webp", root.join("photo4-link")).unwrap();
        std::os::unix::fs::symlink("missing.png", root.join("photo5-broken.png")).unwrap();
        let list = playlist(&root.join("photo4-link"), MediaKind::Image).unwrap();
        assert_eq!(
            list.files
                .iter()
                .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            [
                "photo1.mkv",
                "photo2.png",
                "photo3.flac",
                "photo4-link",
                "photo10.jpg"
            ]
        );
        assert_eq!(list.index, 3);
        assert_eq!(list.files[3].path, root.join("photo4-link"));
        assert_eq!(list.files[0].kind, MediaKind::Video);
        assert_eq!(list.files[2].kind, MediaKind::Audio);
        let hidden = playlist(&root.join(".hidden.png"), MediaKind::Image).unwrap();
        assert_eq!(hidden.files[hidden.index].path, root.join(".hidden.png"));
        let pdf = playlist(&root.join("document.pdf"), MediaKind::Pdf).unwrap();
        assert_eq!(pdf.files.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
