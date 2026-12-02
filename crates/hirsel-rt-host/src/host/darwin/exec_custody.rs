//! A standalone Exec run starts its own image as the EMB-3 socket supervisor.
//! The caller and helper authenticate the running code before exchanging grants.
use super::exec::probe;
use crate::host::exec_helper::{Custody, Helper};
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;

pub(crate) const ARG: &std::ffi::CStr = c"--hirsel-exec-supervisor";

pub(crate) fn standalone(unix: bool) -> Result<Custody, String> {
    if unix {
        hirsel_core_net::unix::probe().map_err(|e| e.to_string())?;
    }
    probe().map_err(|e| e.to_string())?;
    super::exec::keep_child_status().map_err(|e| e.to_string())?;
    // Verify the path still names the mapped Mach-O vnode, as at image admission.
    let _image = hirsel_core_ids::launch::running_image().map_err(|e| e.to_string())?;
    let path = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    Helper::start(&path, None).map(Custody::Helper)
}

/// arm64 macOS requires signed code, including ad-hoc signatures. Compare
/// the kernel's live CodeDirectory hashes, independent of mutable path names.
pub(crate) fn same_image(pid: libc::pid_t) -> io::Result<()> {
    unsafe extern "C" {
        fn csops(pid: libc::pid_t, op: u32, buffer: *mut libc::c_void, len: usize) -> libc::c_int;
    }
    fn cdhash(pid: libc::pid_t) -> io::Result<[u8; 20]> {
        let mut hash = [0u8; 20];
        const CS_OPS_CDHASH: u32 = 5;
        // SAFETY: the kernel writes a CDHash to this 20-byte output.
        if unsafe { csops(pid, CS_OPS_CDHASH, hash.as_mut_ptr().cast(), hash.len()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(hash)
    }
    if cdhash(0)? != cdhash(pid)? {
        return Err(io::Error::from_raw_os_error(libc::EPERM));
    }
    Ok(())
}

pub(super) fn check_parent(fd: i32) -> io::Result<()> {
    let mut peer: libc::pid_t = 0;
    let mut len = std::mem::size_of_val(&peer) as libc::socklen_t;
    // SAFETY: descriptor 3 must be the socket made by our still-live parent.
    let parent = unsafe { libc::getppid() };
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut peer).cast(),
            &mut len,
        )
    };
    if rc != 0 || parent <= 1 || peer != parent {
        return Err(io::Error::from_raw_os_error(libc::EPERM));
    }
    same_image(parent)
}

pub(crate) fn enter() -> ! {
    if check_parent(3).is_err() {
        std::process::exit(2);
    }
    crate::host::exec_helper::main()
}
