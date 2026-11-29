//! Screenshot files and preferences. macOS performs capture; Explorer publishes
//! complete PNGs atomically into a dedicated folder and reaps cancelled workers.
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
static CAPTURING: AtomicBool = AtomicBool::new(false);
pub struct Permit;
impl Permit {
    pub fn acquire() -> io::Result<Self> {
        CAPTURING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| {
                io::Error::other("A screenshot is already in progress. Finish or cancel it first.")
            })
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        CAPTURING.store(false, Ordering::Release);
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Area,
    Window,
    Screen,
}
impl Mode {
    pub const ALL: [Self; 3] = [Self::Area, Self::Window, Self::Screen];
    pub fn label(self) -> &'static str {
        match self {
            Self::Area => "Selected area",
            Self::Window => "Window",
            Self::Screen => "Main screen",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Self::Area => "Drag to select an area. Press Escape to cancel.",
            Self::Window => "Click a window to capture it. Press Escape to cancel.",
            Self::Screen => "Captures the main display.",
        }
    }
    fn arguments(self) -> Vec<OsString> {
        let mut args = vec!["-x".into(), "-t".into(), "png".into()];
        match self {
            Self::Area => args.extend(["-i".into(), "-s".into()]),
            Self::Window => args.extend(["-i".into(), "-w".into()]),
            Self::Screen => args.push("-m".into()),
        }
        args
    }
}
#[derive(Clone, Debug)]
pub struct Options {
    pub directory: PathBuf,
    pub mode: Mode,
    pub delay: Duration,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub directory: PathBuf,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            directory: crate::session::home().join("Pictures/Explorer Screenshots"),
        }
    }
}
impl Preferences {
    pub fn location() -> PathBuf {
        crate::session::home().join("Library/Application Support/Explorer/screenshots")
    }
    pub fn load(path: &Path) -> Self {
        let mut value = String::new();
        let result = File::open(path).and_then(|f| f.take(64 * 1024).read_to_string(&mut value));
        if result.is_ok() {
            if let Some(directory) = value
                .lines()
                .find_map(|line| {
                    line.strip_prefix("folder ")
                        .and_then(crate::session::decode_path)
                })
                .filter(|p| p.is_absolute())
            {
                return Self { directory };
            }
        }
        Self::default()
    }
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if !self.directory.is_absolute() {
            return Err(io::Error::other("Choose an absolute screenshot folder."));
        }
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Missing preferences directory"))?;
        fs::create_dir_all(parent)?;
        let stage = Stage::new(parent)?;
        let file = stage.path.join("preferences");
        let mut output = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&file)?;
        writeln!(
            output,
            "explorer-screenshots 1\nfolder {}",
            crate::session::encode_path(&self.directory)
        )?;
        output.sync_all()?;
        fs::rename(file, path)
    }
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}
/// Request permission only in response to the user's Capture command.
pub fn request_access() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() }
}
pub const PERMISSION_HELP: &str = "Screen capture needs permission. Enable Explorer in System Settings → Privacy & Security → Screen Recording (or Screen & System Audio Recording), then reopen Explorer if macOS asks.";
struct Stage {
    path: PathBuf,
}
impl Stage {
    fn new(parent: &Path) -> io::Result<Self> {
        for _ in 0..100 {
            let path = parent.join(format!(
                ".explorer-capture-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("Could not reserve a screenshot file"))
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
fn stopped(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Acquire)
}
/// Run on a worker thread while the UI owns a Permit. No shell is used.
pub fn capture(options: Options, cancel: &AtomicBool) -> io::Result<Option<PathBuf>> {
    capture_with_program(options, cancel, Path::new("/usr/sbin/screencapture"))
}
fn capture_with_program(
    options: Options,
    cancel: &AtomicBool,
    program: &Path,
) -> io::Result<Option<PathBuf>> {
    if !options.directory.is_absolute() {
        return Err(io::Error::other("Screenshot folder must be absolute."));
    }
    if options.delay > Duration::from_secs(10) {
        return Err(io::Error::other(
            "Screenshot delay must be at most 10 seconds.",
        ));
    }
    // Let Explorer hide and the menu close before starting a capture.
    let ready = Instant::now() + options.delay + Duration::from_millis(250);
    while Instant::now() < ready {
        if stopped(cancel) {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if stopped(cancel) {
        return Ok(None);
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&options.directory)?;
    let stage = Stage::new(&options.directory)?;
    let image = stage.path.join("capture.png");
    let diagnostic = stage.path.join("error");
    let errors = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&diagnostic)?;
    let mut child = Command::new(program)
        .args(options.mode.arguments())
        .arg(&image)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(errors))
        .spawn()?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
        if stopped(cancel) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if stopped(cancel) {
        return Ok(None);
    }
    let mut error = String::new();
    File::open(&diagnostic)?
        .take(8192)
        .read_to_string(&mut error)?;
    let has_image = fs::symlink_metadata(&image).is_ok();
    if !status.success() {
        if status.code() == Some(1) && !has_image && error.trim().is_empty() {
            return Ok(None);
        }
        return Err(io::Error::other(format!(
            "Screenshot failed: {}. {}",
            if error.trim().is_empty() {
                status.to_string()
            } else {
                error.trim().to_owned()
            },
            PERMISSION_HELP
        )));
    }
    if !has_image {
        return Ok(None);
    } // Escape or Control-to-clipboard: no empty file.
    validate_png(&image)?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&image, fs::Permissions::from_mode(0o600))?;
    if stopped(cancel) {
        return Ok(None);
    }
    publish(&image, &options.directory, SystemTime::now()).map(Some)
}
fn validate_png(path: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    let invalid = || io::Error::other("Screen capture did not produce a complete PNG image.");
    if !m.is_file() || m.is_symlink() || m.len() < 45 {
        return Err(invalid());
    }
    let mut f = File::open(path)?;
    let mut header = [0u8; 24];
    f.read_exact(&mut header)?;
    if &header[..8] != b"\x89PNG\r\n\x1a\n"
        || header[8..12] != [0, 0, 0, 13]
        || &header[12..16] != b"IHDR"
        || header[16..20] == [0; 4]
        || header[20..24] == [0; 4]
    {
        return Err(invalid());
    }
    let mut end = [0; 12];
    f.seek(SeekFrom::End(-12))?;
    f.read_exact(&mut end)?;
    if end != *b"\0\0\0\0IEND\xaeB`\x82" {
        return Err(invalid());
    }
    f.sync_all()
}
fn publish(image: &Path, directory: &Path, time: SystemTime) -> io::Result<PathBuf> {
    let mut timestamp = crate::local_time::filename_timestamp(time);
    if timestamp == "Unavailable" {
        timestamp = time
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .to_string();
    }
    for n in 0..10000 {
        let suffix = if n == 0 {
            String::new()
        } else {
            format!("_{n}")
        };
        let path = directory.join(format!("Screenshot_{timestamp}{suffix}.png"));
        match crate::fs::rename_exclusive(image, &path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("Too many screenshots with this filename."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{ffi::OsStringExt, fs::PermissionsExt};
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "explorer-capture-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
        fn program(&self, body: &str) -> PathBuf {
            let p = self.path("fake-capture");
            fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
            p
        }
        fn options(&self) -> Options {
            Options {
                directory: self.path("Screenshots ' $ 你好"),
                mode: Mode::Area,
                delay: Duration::ZERO,
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    // Valid 1x1 PNG, used only by fake workers; tests never capture the desktop.
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4,
        0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 252, 255, 31, 0, 3, 3,
        2, 0, 239, 191, 103, 181, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    #[test]
    fn mode_arguments_keep_selection_window_and_main_display_separate() {
        assert!(Mode::Area.arguments().contains(&"-s".into()));
        assert!(Mode::Window.arguments().contains(&"-w".into()));
        assert!(!Mode::Window.arguments().contains(&"-m".into()));
        assert!(Mode::Screen.arguments().contains(&"-m".into()));
        assert!(!Mode::Screen.arguments().contains(&"-i".into()));
    }
    #[test]
    fn preference_roundtrip_supports_raw_paths_and_rejects_relative_paths() {
        let f = Fixture::new();
        let path = f.path("prefs");
        let p = Preferences {
            directory: PathBuf::from(OsString::from_vec(b"/tmp/screen \xff\nfolder".to_vec())),
        };
        p.save(&path).unwrap();
        assert_eq!(Preferences::load(&path), p);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(&path, "folder 72656c6174697665\n").unwrap();
        assert_eq!(Preferences::load(&path), Preferences::default());
        assert!(
            Preferences {
                directory: "relative".into()
            }
            .save(&path)
            .is_err()
        );
    }
    #[test]
    fn screenshots_publish_with_unique_names_and_never_replace_existing_files() {
        let f = Fixture::new();
        let source = f.path("capture.png");
        let time = UNIX_EPOCH + Duration::from_secs(1700000000);
        fs::write(&source, PNG).unwrap();
        let a = publish(&source, &f.0, time).unwrap();
        fs::write(&source, PNG).unwrap();
        let b = publish(&source, &f.0, time).unwrap();
        assert_ne!(a, b);
        assert!(b.file_name().unwrap().to_string_lossy().ends_with("_1.png"));
        assert!(!a.file_name().unwrap().to_string_lossy().contains(' '));
        assert!(!b.file_name().unwrap().to_string_lossy().contains(' '));
        assert!(
            a.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("Screenshot_")
        );
        assert_eq!(a.file_name().unwrap().to_string_lossy().len(), 30);
        fs::write(&source, PNG).unwrap();
        let c = publish(&source, &f.0, time).unwrap();
        assert!(c.file_name().unwrap().to_string_lossy().ends_with("_2.png"));
        assert!(!c.file_name().unwrap().to_string_lossy().contains(' '));
        assert_eq!(fs::read(a).unwrap(), PNG);
    }
    #[test]
    fn fake_capture_saves_png_to_dedicated_folder_and_cleans_staging() {
        let f = Fixture::new();
        fs::write(f.path("fixture.png"), PNG).unwrap();
        let program = f.program(
            "for output do :; done\n/bin/cp \"$(/usr/bin/dirname \"$0\")/fixture.png\" \"$output\"",
        );
        let options = f.options();
        let folder = options.directory.clone();
        let result = capture_with_program(options, &AtomicBool::new(false), &program)
            .unwrap()
            .unwrap();
        assert_eq!(result.parent(), Some(folder.as_path()));
        assert_eq!(fs::read(result).unwrap(), PNG);
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
    }
    #[test]
    fn cancellation_and_clipboard_only_leave_no_empty_screenshot() {
        let f = Fixture::new();
        let program = f.program("exit 1");
        let options = f.options();
        let folder = options.directory.clone();
        assert!(
            capture_with_program(options.clone(), &AtomicBool::new(true), &program)
                .unwrap()
                .is_none()
        );
        assert!(!folder.exists());
        assert!(
            capture_with_program(options.clone(), &AtomicBool::new(false), &program)
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        let program = f.program("exit 0");
        assert!(
            capture_with_program(options, &AtomicBool::new(false), &program)
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    }
    #[test]
    fn running_capture_is_cancelled_and_reaped() {
        let f = Fixture::new();
        let program = f.program("exec /bin/sleep 30");
        let options = f.options();
        let folder = options.directory.clone();
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let worker = std::thread::spawn(move || capture_with_program(options, &stop, &program));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !folder.exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        cancel.store(true, Ordering::Release);
        assert!(worker.join().unwrap().unwrap().is_none());
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    }
    #[test]
    fn malformed_png_or_failed_capture_never_publishes_an_image() {
        let f = Fixture::new();
        let program = f.program("for output do :; done\nprintf broken > \"$output\"");
        let folder = f.options().directory.clone();
        assert!(capture_with_program(f.options(), &AtomicBool::new(false), &program).is_err());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        let program = f.program("echo 'could not create image from display' >&2\nexit 1");
        let e = capture_with_program(f.options(), &AtomicBool::new(false), &program).unwrap_err();
        assert!(e.to_string().contains("Screen Recording"));
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    }
    #[test]
    fn symlink_or_truncated_png_cannot_be_published() {
        let f = Fixture::new();
        let image = f.path("real.png");
        fs::write(&image, PNG).unwrap();
        validate_png(&image).unwrap();
        std::os::unix::fs::symlink(&image, f.path("link")).unwrap();
        assert!(validate_png(&f.path("link")).is_err());
        fs::write(&image, &PNG[..30]).unwrap();
        assert!(validate_png(&image).is_err());
    }
    #[test]
    fn a_file_cannot_be_used_as_screenshot_folder() {
        let f = Fixture::new();
        let mut o = f.options();
        fs::write(&o.directory, b"keep").unwrap();
        let folder = o.directory.clone();
        o.delay = Duration::ZERO;
        assert!(capture_with_program(o, &AtomicBool::new(false), &f.program("exit 0")).is_err());
        assert_eq!(fs::read(folder).unwrap(), b"keep");
    }
    #[test]
    fn only_one_capture_per_app_is_allowed() {
        let permit = Permit::acquire().unwrap();
        assert!(Permit::acquire().is_err());
        drop(permit);
        assert!(Permit::acquire().is_ok());
    }
}
