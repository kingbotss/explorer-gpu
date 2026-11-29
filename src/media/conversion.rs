//! Optional FFmpeg decoding into a temporary file. Cancellation and child reaping
//! stay on the worker, including when a viewer switches files or closes.
use super::MediaKind;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver},
    },
    time::Duration,
};
static NEXT: AtomicU64 = AtomicU64::new(0);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
pub fn active() -> usize {
    ACTIVE.load(Ordering::Acquire)
}
struct WorkerGuard;
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}
pub struct Prepared {
    pub path: PathBuf,
    directory: PathBuf,
}
impl Drop for Prepared {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}
pub struct Conversion {
    cancel: Arc<AtomicBool>,
    rx: Receiver<io::Result<Prepared>>,
    result: Option<io::Result<Prepared>>,
}
impl Conversion {
    pub fn start(path: &Path, kind: MediaKind) -> io::Result<Self> {
        let program = find_ffmpeg().ok_or_else(|| {
            io::Error::other("This format needs FFmpeg. Install FFmpeg or choose Open externally.")
        })?;
        Self::with_program(path, kind, &program)
    }
    fn with_program(path: &Path, kind: MediaKind, program: &Path) -> io::Result<Self> {
        if kind == MediaKind::Pdf {
            return Err(io::Error::other("PDF conversion is not supported."));
        }
        let source = fs::canonicalize(path)?;
        let directory = loop {
            let p = std::env::temp_dir().join(format!(
                "explorer-media-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&p) {
                Ok(()) => break p,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        let prepared = Prepared {
            path: directory.join(match kind {
                MediaKind::Image => "preview.png",
                MediaKind::Audio => "playback.m4a",
                _ => "playback.mp4",
            }),
            directory,
        };
        let mut cmd = Command::new(program);
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
            .arg(source);
        match kind {
            MediaKind::Image => {
                cmd.args(["-map", "0:v:0", "-frames:v", "1", "-threads", "2"]);
            }
            MediaKind::Audio => {
                cmd.args(["-vn", "-map", "0:a:0", "-c:a", "aac", "-b:a", "192k"]);
            }
            _ => {
                cmd.args([
                    "-map",
                    "0:v:0?",
                    "-map",
                    "0:a:0?",
                    "-c:v",
                    "libx264",
                    "-threads",
                    "2",
                    "-preset",
                    "veryfast",
                    "-crf",
                    "20",
                    "-vf",
                    "scale=trunc(iw/2)*2:trunc(ih/2)*2",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "192k",
                    "-movflags",
                    "+faststart",
                ]);
            }
        }
        let errors = prepared.directory.join("errors.log");
        cmd.arg(&prepared.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&errors)?);
        let mut child = cmd.spawn()?;
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (tx, rx) = mpsc::channel();
        ACTIVE.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || {
            let _guard = WorkerGuard;
            let mut prepared = Some(prepared);
            let result = loop {
                if stop.load(Ordering::Acquire) {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "Media preparation cancelled.",
                    ));
                }
                match child.try_wait() {
                    Ok(Some(status))
                        if status.success()
                            && prepared
                                .as_ref()
                                .unwrap()
                                .path
                                .metadata()
                                .is_ok_and(|m| m.len() > 0) =>
                    {
                        break Ok(prepared.take().unwrap());
                    }
                    Ok(Some(_)) => {
                        let mut message = String::new();
                        if let Ok(file) = File::open(errors) {
                            let _ = file.take(4096).read_to_string(&mut message);
                        }
                        break Err(io::Error::other(if message.trim().is_empty() {
                            "FFmpeg could not decode this file.".to_string()
                        } else {
                            message.trim().to_string()
                        }));
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(e);
                    }
                }
            };
            drop(prepared);
            let _ = tx.send(result);
        });
        Ok(Self {
            cancel,
            rx,
            result: None,
        })
    }
    pub fn poll(&mut self) -> Option<&io::Result<Prepared>> {
        if self.result.is_none() {
            match self.rx.try_recv() {
                Ok(result) => self.result = Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.result = Some(Err(io::Error::other("Media worker stopped.")))
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        self.result.as_ref()
    }
}
impl Drop for Conversion {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
fn find_ffmpeg() -> Option<PathBuf> {
    std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .map(|p| p.join("ffmpeg"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
        .into_iter()
        .chain([
            PathBuf::from("/opt/homebrew/bin/ffmpeg"),
            PathBuf::from("/usr/local/bin/ffmpeg"),
        ])
        .find(|p| p.is_absolute() && p.is_file())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn fixture(script: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "explorer-conversion-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("source with $ and ' chars.mkv");
        fs::write(&source, b"original").unwrap();
        let program = dir.join("converter");
        fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        (dir, source, program)
    }
    #[test]
    fn conversion_keeps_original_and_removes_temporary_output_on_drop() {
        let (dir, source, program) = fixture("for output do :; done; /bin/cp \"$7\" \"$output\"");
        let mut job = Conversion::with_program(&source, MediaKind::Video, &program).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(3);
        let output = loop {
            if let Some(result) = job.poll() {
                break result.as_ref().unwrap().path.clone();
            }
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(fs::read(&output).unwrap(), b"original");
        assert_eq!(fs::read(source).unwrap(), b"original");
        drop(job);
        assert!(!output.exists());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn dropping_conversion_cancels_worker_and_reaps_child_without_blocking() {
        let (dir, source, program) = fixture(
            "for output do :; done; /bin/echo \"$output\" > \"${7}.output\"; /bin/echo $$ > \"${7}.pid\"; exec /bin/sleep 30",
        );
        let job = Conversion::with_program(&source, MediaKind::Video, &program).unwrap();
        let pidfile = source.with_extension("mkv.pid");
        let outputfile = source.with_extension("mkv.output");
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let pid = loop {
            if let Some(pid) = fs::read_to_string(&pidfile)
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
            {
                break pid;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        };
        let output = PathBuf::from(fs::read_to_string(outputfile).unwrap().trim());
        let now = std::time::Instant::now();
        drop(job);
        assert!(now.elapsed() < Duration::from_millis(100));
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        while unsafe { kill(pid, 0) } == 0 || output.parent().unwrap().exists() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn conversion_reports_decoder_failure() {
        let (dir, source, program) = fixture("echo 'unsupported codec' >&2; exit 1");
        let mut job = Conversion::with_program(&source, MediaKind::Audio, &program).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(result) = job.poll() {
                assert!(
                    result
                        .as_ref()
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("unsupported codec")
                );
                break;
            }
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
