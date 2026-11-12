//! Nonblocking macOS directory notifications; periodic refresh remains a fallback.
use std::{
    fs::File,
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
};
#[repr(C)]
struct Event {
    ident: usize,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: isize,
    udata: *mut std::ffi::c_void,
}
#[repr(C)]
struct Timeout {
    seconds: i64,
    nanos: i64,
}
unsafe extern "C" {
    fn kqueue() -> i32;
    fn kevent(
        fd: i32,
        changes: *const Event,
        nchanges: i32,
        events: *mut Event,
        nevents: i32,
        timeout: *const Timeout,
    ) -> i32;
}
pub struct Watch {
    queue: OwnedFd,
    _directory: File,
}
impl Watch {
    pub fn new(path: &Path) -> io::Result<Self> {
        let directory = File::open(path)?;
        if !directory.metadata()?.is_dir() {
            return Err(io::Error::other("Not a folder"));
        }
        let fd = unsafe { kqueue() };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let queue = unsafe { OwnedFd::from_raw_fd(fd) };
        let event = Event {
            ident: directory.as_raw_fd() as usize,
            filter: -4,
            flags: 1 | 4 | 0x20,
            fflags: 1 | 2 | 4 | 8 | 16 | 32 | 64,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        if unsafe {
            kevent(
                queue.as_raw_fd(),
                &event,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            queue,
            _directory: directory,
        })
    }
    pub fn changed(&self) -> bool {
        let mut event = Event {
            ident: 0,
            filter: 0,
            flags: 0,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        (unsafe {
            kevent(
                self.queue.as_raw_fd(),
                std::ptr::null(),
                0,
                &mut event,
                1,
                &Timeout {
                    seconds: 0,
                    nanos: 0,
                },
            )
        }) > 0
    }
}
