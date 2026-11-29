//! Darwin process directory queries, using the fixed-width ABI in sys/proc_info.h.
//! Queries run on the PTY worker, never on the GPUI thread.
use std::{ffi::c_void, io, os::unix::ffi::OsStrExt, path::PathBuf};
#[repr(C)]
struct VinfoStat {
    dev: u32,
    mode: u16,
    nlink: u16,
    ino: u64,
    uid: u32,
    gid: u32,
    times: [i64; 8],
    size: i64,
    blocks: i64,
    blksize: i32,
    flags: u32,
    gen_: u32,
    rdev: u32,
    qspare: [i64; 2],
}
#[repr(C)]
struct VnodeInfo {
    stat: VinfoStat,
    kind: i32,
    pad: i32,
    fsid: [i32; 2],
}
#[repr(C)]
struct VnodeInfoPath {
    info: VnodeInfo,
    path: [u8; 1024],
}
#[repr(C)]
struct ProcVnodePathInfo {
    cwd: VnodeInfoPath,
    root: VnodeInfoPath,
}
#[link(name = "proc")]
unsafe extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, size: i32) -> i32;
}
pub(super) fn process_directory(pid: i32) -> io::Result<PathBuf> {
    let mut info = std::mem::MaybeUninit::<ProcVnodePathInfo>::zeroed();
    let size = std::mem::size_of::<ProcVnodePathInfo>() as i32;
    // PROC_PIDVNODEPATHINFO = 9. Require the entire initialized result before reading it.
    let read = unsafe { proc_pidinfo(pid, 9, 0, info.as_mut_ptr().cast(), size) };
    if read != size {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    let end = info
        .cwd
        .path
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| io::Error::other("Process directory is not terminated."))?;
    let path = PathBuf::from(std::ffi::OsStr::from_bytes(&info.cwd.path[..end]));
    if !path.is_absolute() {
        return Err(io::Error::other("Process directory is unavailable."));
    }
    Ok(path)
}
