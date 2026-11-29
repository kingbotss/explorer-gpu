//! macOS pseudo-terminal ownership. Reads/writes and child cleanup never block GPUI.
use std::ffi::{c_int, c_void};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};
#[repr(C)]
struct Winsize {
    rows: u16,
    cols: u16,
    xpixel: u16,
    ypixel: u16,
}
unsafe extern "C" {
    fn openpty(
        master: *mut c_int,
        slave: *mut c_int,
        name: *mut u8,
        term: *const c_void,
        size: *const Winsize,
    ) -> c_int;
    fn setsid() -> c_int;
    fn ioctl(fd: c_int, request: u64, ...) -> c_int;
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
}
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
const TIOCSWINSZ: u64 = 0x80087467;
const TIOCSCTTY: u64 = 0x20007461;
const TIOCGPGRP: u64 = 0x40047477;
#[derive(Debug)]
pub enum Event {
    Output(Vec<u8>),
    Exited(Option<i32>),
    Error(String),
}
enum Request {
    Input(Vec<u8>),
    Resize(u16, u16),
}
pub struct Session {
    pub id: u64,
    tx: SyncSender<Request>,
    pub events: Receiver<Event>,
    stop: Arc<AtomicBool>,
    /// Initial directory. Use current_directory() for the active process directory.
    pub directory: PathBuf,
    current_directory: Arc<Mutex<PathBuf>>,
    pub shell: PathBuf,
}
impl Session {
    pub fn shell() -> PathBuf {
        std::env::var_os("SHELL")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_file())
            .unwrap_or_else(|| PathBuf::from("/bin/zsh"))
    }
    pub fn directory(path: &Path) -> io::Result<PathBuf> {
        let resolved = std::fs::canonicalize(path)?;
        if resolved.is_dir() {
            Ok(resolved)
        } else {
            resolved
                .parent()
                .map(Path::to_path_buf)
                .ok_or_else(|| io::Error::other("Missing containing folder"))
        }
    }
    pub fn spawn(path: &Path, cols: usize, rows: usize) -> io::Result<Self> {
        let shell = Self::shell();
        let mut cmd = Command::new(&shell);
        cmd.args(["-l", "-i"]);
        Self::with_command(path, cols, rows, cmd, shell)
    }
    pub fn spawn_program(path: &Path, cols: usize, rows: usize, cmd: Command) -> io::Result<Self> {
        let program = PathBuf::from(cmd.get_program());
        Self::with_command(path, cols, rows, cmd, program)
    }
    fn with_command(
        path: &Path,
        cols: usize,
        rows: usize,
        mut cmd: Command,
        shell: PathBuf,
    ) -> io::Result<Self> {
        let directory = Self::directory(path)?;
        let id = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
        if std::env::var_os("LANG").is_none() && !cmd.get_envs().any(|(key, _)| key == "LANG") {
            cmd.env("LANG", "en_US.UTF-8");
        }
        let mut master = -1;
        let mut slave = -1;
        let size = Winsize {
            cols: cols.clamp(10, 300) as u16,
            rows: rows.clamp(2, 120) as u16,
            xpixel: 0,
            ypixel: 0,
        };
        if unsafe {
            openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
            if unsafe { fcntl(fd, 2, 1) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let flags = unsafe { fcntl(master.as_raw_fd(), 3) };
        if flags < 0 || unsafe { fcntl(master.as_raw_fd(), 4, flags | 4) } < 0 {
            return Err(io::Error::last_os_error());
        }
        cmd.current_dir(&directory)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "Explorer")
            .env(
                "TERM_SESSION_ID",
                format!("explorer-{}-{id}", std::process::id()),
            )
            .env_remove("COLUMNS")
            .env_remove("LINES")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave.try_clone()?));
        // Only async-signal-safe syscalls are used between fork and exec. Stdio
        // has already been installed on fd 0 by std::process at this point.
        unsafe {
            cmd.pre_exec(|| {
                if setsid() < 0 || ioctl(0, TIOCSCTTY, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        drop(cmd);
        drop(slave);
        let (tx, requests) = mpsc::sync_channel(8);
        let (output, events) = mpsc::sync_channel(64);
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let current_directory = Arc::new(Mutex::new(directory.clone()));
        let worker_directory = current_directory.clone();
        std::thread::spawn(move || {
            worker(master, child, requests, output, cancel, worker_directory)
        });
        Ok(Self {
            id,
            tx,
            events,
            stop,
            directory,
            current_directory,
            shell,
        })
    }
    pub fn current_directory(&self) -> PathBuf {
        self.current_directory
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn write(&self, bytes: Vec<u8>) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() > 1024 * 1024 {
            return Err(io::Error::other("Paste is limited to 1 MiB."));
        }
        self.tx
            .try_send(Request::Input(bytes))
            .map_err(|_| io::Error::other("Terminal input is busy or the shell has exited."))
    }
    pub fn resize(&self, cols: usize, rows: usize) {
        let _ = self.tx.try_send(Request::Resize(
            cols.clamp(10, 300) as u16,
            rows.clamp(2, 120) as u16,
        ));
    }
    pub fn close(&self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}
fn finish(child: &mut Child) {
    let end = Instant::now() + Duration::from_millis(200);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Err(_) => break,
            _ => {}
        }
        if Instant::now() >= end {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}
fn worker(
    mut master: File,
    mut child: Child,
    requests: Receiver<Request>,
    output: SyncSender<Event>,
    stop: Arc<AtomicBool>,
    current_directory: Arc<Mutex<PathBuf>>,
) {
    let mut pending: Option<Event> = None;
    let mut input = Vec::new();
    let mut written = 0;
    let mut exited = None;
    let mut end_time = None;
    let mut deferred = None;
    let mut directory_checked = Instant::now() - Duration::from_millis(100);
    loop {
        if stop.load(Ordering::Acquire) {
            drop(master);
            finish(&mut child);
            let _ = output.try_send(Event::Exited(None));
            return;
        }
        if exited.is_none() && directory_checked.elapsed() >= Duration::from_millis(100) {
            directory_checked = Instant::now();
            let shell_pid = child.id() as i32;
            let mut foreground = shell_pid;
            let result = unsafe { ioctl(master.as_raw_fd(), TIOCGPGRP, &mut foreground) };
            let directory = if result == 0 && foreground > 0 && foreground != shell_pid {
                super::directory::process_directory(foreground)
                    .or_else(|_| super::directory::process_directory(shell_pid))
            } else {
                super::directory::process_directory(shell_pid)
            };
            if let Ok(directory) = directory {
                // Only the short path assignment holds the mutex, not the kernel query.
                *current_directory.lock().unwrap_or_else(|e| e.into_inner()) = directory;
            }
        }
        for _ in 0..32 {
            let request = deferred.take().or_else(|| requests.try_recv().ok());
            match request {
                Some(Request::Input(bytes)) => {
                    if input.len().saturating_sub(written) + bytes.len() > 2 * 1024 * 1024 {
                        deferred = Some(Request::Input(bytes));
                        break;
                    }
                    if written > 0 {
                        input.drain(..written);
                        written = 0;
                    }
                    input.extend(bytes);
                }
                Some(Request::Resize(cols, rows)) => {
                    let size = Winsize {
                        cols,
                        rows,
                        xpixel: 0,
                        ypixel: 0,
                    };
                    unsafe {
                        ioctl(master.as_raw_fd(), TIOCSWINSZ, &size);
                    }
                }
                None => break,
            }
        }
        if written < input.len() {
            match master.write(&input[written..]) {
                Ok(n) => written += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => {
                    written = input.len();
                }
            }
            if written == input.len() {
                input.clear();
                written = 0;
            }
        }
        if let Some(event) = pending.take() {
            match output.try_send(event) {
                Ok(()) => {}
                Err(TrySendError::Full(event)) => pending = Some(event),
                Err(TrySendError::Disconnected(_)) => {
                    drop(master);
                    finish(&mut child);
                    return;
                }
            }
        }
        let mut eof = false;
        if pending.is_none() {
            for _ in 0..16 {
                let mut bytes = [0u8; 16384];
                match master.read(&mut bytes) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(n) => match output.try_send(Event::Output(bytes[..n].to_vec())) {
                        Ok(()) => {}
                        Err(TrySendError::Full(event)) => {
                            pending = Some(event);
                            break;
                        }
                        Err(TrySendError::Disconnected(_)) => {
                            drop(master);
                            finish(&mut child);
                            return;
                        }
                    },
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        if e.raw_os_error() != Some(5) {
                            let _ = output.try_send(Event::Error(e.to_string()));
                        }
                        eof = true;
                        break;
                    }
                }
            }
        }
        if exited.is_none() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    exited = Some(status.code());
                    end_time = Some(Instant::now());
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = output.try_send(Event::Error(e.to_string()));
                    drop(master);
                    finish(&mut child);
                    let _ = output.try_send(Event::Exited(None));
                    return;
                }
            }
        }
        if let Some(code) = exited {
            if pending.is_none()
                && (eof || end_time.is_some_and(|t| t.elapsed() > Duration::from_millis(150)))
            {
                match output.try_send(Event::Exited(code)) {
                    Ok(()) | Err(TrySendError::Disconnected(_)) => return,
                    Err(TrySendError::Full(_)) => {}
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "explorer-pty-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn start(path: &Path, script: &str) -> Session {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", script]);
        Session::with_command(path, 80, 24, c, "/bin/sh".into()).unwrap()
    }
    fn collect(s: &Session) -> (Vec<u8>, Option<i32>) {
        let mut out = Vec::new();
        let end = Instant::now() + Duration::from_secs(4);
        loop {
            assert!(
                Instant::now() < end,
                "PTY worker timed out: {}",
                String::from_utf8_lossy(&out)
            );
            match s.events.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::Output(b)) => out.extend(b),
                Ok(Event::Exited(c)) => return (out, c),
                Ok(Event::Error(e)) => panic!("{e}"),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return (out, None),
            }
        }
    }
    #[test]
    fn pty_is_a_real_controlling_tty_with_size_and_literal_working_directory() {
        let f = Fixture::new();
        let path = f.0.join("folder ' $(bad) 你好");
        std::fs::create_dir(&path).unwrap();
        let s = start(
            &path,
            "test -t 0 && test -t 1 && test -t 2 || exit 3; /bin/pwd; /bin/stty size; printf '%s' \"$TERM\"",
        );
        let (out, status) = collect(&s);
        let text = String::from_utf8_lossy(&out);
        assert_eq!(status, Some(0));
        assert!(text.contains(path.to_str().unwrap()));
        assert!(text.contains("24 80"));
        assert!(text.contains("xterm-256color"));
    }
    #[test]
    fn independent_sessions_do_not_share_input_or_output() {
        let f = Fixture::new();
        let a = start(
            &f.0,
            "IFS= read -r line; printf 'A:%s:ID=%s' \"$line\" \"$TERM_SESSION_ID\"",
        );
        let b = start(
            &f.0,
            "IFS= read -r line; printf 'B:%s:ID=%s' \"$line\" \"$TERM_SESSION_ID\"",
        );
        assert_ne!(a.id, b.id);
        let a_id = format!("ID=explorer-{}-{}", std::process::id(), a.id);
        let b_id = format!("ID=explorer-{}-{}", std::process::id(), b.id);
        a.write(b"one\r".to_vec()).unwrap();
        b.write(b"two\r".to_vec()).unwrap();
        let (a, _) = collect(&a);
        let (b, _) = collect(&b);
        let a = String::from_utf8_lossy(&a);
        let b = String::from_utf8_lossy(&b);
        assert!(a.contains("A:one"));
        assert!(a.contains(&a_id));
        assert!(!a.contains(&b_id));
        assert!(b.contains(&b_id));
        assert!(!a.contains("two"));
        assert!(b.contains("B:two"));
    }
    #[test]
    fn resize_reaches_the_child_and_close_reaps_it() {
        let f = Fixture::new();
        let s = start(
            &f.0,
            "IFS= read -r line; /bin/stty size; exec /bin/sleep 30",
        );
        s.resize(100, 35);
        s.write(b"go\r".to_vec()).unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        let mut out = Vec::new();
        while !String::from_utf8_lossy(&out).contains("35 100") {
            assert!(Instant::now() < end);
            if let Ok(Event::Output(b)) = s.events.recv_timeout(Duration::from_millis(100)) {
                out.extend(b);
            }
        }
        s.close();
        let _ = collect(&s);
    }
    #[test]
    fn folder_links_and_file_targets_are_resolved_without_shell_expansion() {
        let f = Fixture::new();
        let file = f.0.join("file.txt");
        std::fs::write(&file, b"data").unwrap();
        std::os::unix::fs::symlink(&f.0, f.0.join("link")).unwrap();
        assert_eq!(
            Session::directory(&file).unwrap(),
            std::fs::canonicalize(&f.0).unwrap()
        );
        assert_eq!(
            Session::directory(&f.0.join("link")).unwrap(),
            std::fs::canonicalize(&f.0).unwrap()
        );
        assert!(Session::directory(&f.0.join("missing")).is_err());
    }
    #[test]
    fn control_c_interrupts_a_foreground_command_and_returns_to_the_shell() {
        let f = Fixture::new();
        let mut command = Command::new("/bin/sh");
        command
            .arg("-i")
            .env("ENV", "/dev/null")
            .env("HISTFILE", "/dev/null")
            .env_remove("BASH_ENV")
            .env("PS1", "PTY_READY> ");
        let session = Session::spawn_program(&f.0, 80, 24, command).unwrap();
        let mut output = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !String::from_utf8_lossy(&output).contains("PTY_READY>") {
            assert!(Instant::now() < deadline);
            if let Ok(Event::Output(b)) = session.events.recv_timeout(Duration::from_millis(100)) {
                output.extend(b);
            }
        }
        assert!(!String::from_utf8_lossy(&output).contains("no job control"));
        output.clear();
        session
            .write(b"/bin/echo JOB_READY; /bin/sleep 30\r".to_vec())
            .unwrap();
        while !String::from_utf8_lossy(&output).contains("\r\nJOB_READY\r\n") {
            assert!(Instant::now() < deadline);
            if let Ok(Event::Output(b)) = session.events.recv_timeout(Duration::from_millis(100)) {
                output.extend(b);
            }
        }
        std::thread::sleep(Duration::from_millis(30));
        output.clear();
        session.write(vec![3]).unwrap();
        while !String::from_utf8_lossy(&output).contains("PTY_READY>") {
            assert!(
                Instant::now() < deadline,
                "Ctrl+C failed: {}",
                String::from_utf8_lossy(&output)
            );
            if let Ok(Event::Output(b)) = session.events.recv_timeout(Duration::from_millis(100)) {
                output.extend(b);
            }
        }
        session.write(b"exit\r".to_vec()).unwrap();
        collect(&session);
    }
    #[test]
    fn closing_a_session_with_full_output_backpressure_does_not_block_cleanup() {
        let f = Fixture::new();
        let session = start(&f.0, "exec /usr/bin/yes");
        std::thread::sleep(Duration::from_millis(30));
        let now = Instant::now();
        session.close();
        let (out, _) = collect(&session);
        assert!(now.elapsed() < Duration::from_secs(2));
        assert!(out.len() <= 2 * 1024 * 1024);
    }
    fn wait_directory(session: &Session, path: &Path) {
        let end = Instant::now() + Duration::from_secs(4);
        while session.current_directory() != path {
            assert!(
                Instant::now() < end,
                "cwd {:?} did not reach {path:?}",
                session.current_directory()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn wait_output(session: &Session, marker: &str) {
        let mut text = String::new();
        let end = Instant::now() + Duration::from_secs(4);
        loop {
            if let Ok(Event::Output(bytes)) = session.events.recv_timeout(Duration::from_millis(30))
            {
                text.push_str(&String::from_utf8_lossy(&bytes));
            }
            if text.contains(marker) {
                return;
            }
            assert!(Instant::now() < end, "Missing {marker:?}: {text:?}");
        }
    }
    fn interactive(root: &Path, program: &str, args: &[&str], target: &Path) -> Session {
        let mut command = Command::new(program);
        command
            .args(args)
            .env("ENV", "/dev/null")
            .env("HISTFILE", "/dev/null")
            .env("BASH_ENV", "/dev/null")
            .env("ZDOTDIR", root)
            .env("PS1", "OUTER_READY> ")
            .env("TARGET", target);
        Session::spawn_program(root, 80, 24, command).unwrap()
    }
    #[test]
    fn working_directory_follows_cd_in_sh_bash_and_zsh_without_restarting_session() {
        let f = Fixture::new();
        let target = f.0.join("folder ' $ 你好");
        std::fs::create_dir(&target).unwrap();
        let expected = std::fs::canonicalize(&target).unwrap();
        assert_eq!(
            super::super::directory::process_directory(std::process::id() as i32).unwrap(),
            std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap()
        );
        for (program, args) in [
            ("/bin/sh", vec!["-i"]),
            ("/bin/bash", vec!["--noprofile", "--norc", "-i"]),
            ("/bin/zsh", vec!["-f", "-i"]),
        ] {
            let session = interactive(&f.0, program, &args, &target);
            let id = session.id;
            session.write(b"export CWD_KEEP=retained; cd \"$TARGET\" && printf 'CWD_%s\\n' \"$CWD_KEEP\"\r".to_vec()).unwrap();
            wait_output(&session, "CWD_retained");
            wait_directory(&session, &expected);
            assert_eq!(session.id, id);
            session.close();
            collect(&session);
        }
    }
    #[test]
    fn working_directory_follows_nested_foreground_shell_and_returns_to_parent() {
        let f = Fixture::new();
        let target = f.0.join("nested shell");
        std::fs::create_dir(&target).unwrap();
        let session = interactive(&f.0, "/bin/sh", &["-i"], &target);
        wait_output(&session, "OUTER_READY>");
        session
            .write(b"PS1=INNER_'READY> ' /bin/sh -i\r".to_vec())
            .unwrap();
        wait_output(&session, "INNER_READY>");
        session.write(b"cd \"$TARGET\"\r".to_vec()).unwrap();
        wait_directory(&session, &std::fs::canonicalize(target).unwrap());
        session.write(b"exit\r".to_vec()).unwrap();
        wait_directory(&session, &std::fs::canonicalize(&f.0).unwrap());
        session.close();
        collect(&session);
    }
    #[test]
    fn working_directory_follows_folder_rename_while_shell_is_idle() {
        let f = Fixture::new();
        let old = f.0.join("before");
        let new = f.0.join("after");
        std::fs::create_dir(&old).unwrap();
        let session = interactive(&old, "/bin/sh", &["-i"], &old);
        wait_output(&session, "OUTER_READY>");
        std::fs::rename(&old, &new).unwrap();
        wait_directory(&session, &std::fs::canonicalize(new).unwrap());
        session.close();
        collect(&session);
    }
}
