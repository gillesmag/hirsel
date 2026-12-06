//! The direct Linux Front entry reserves standard input for reload wakes.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use std::{ffi::CStr, io, os::fd::RawFd};

/// Called only from the generated C main of the opted-in executable.
/// # Safety
/// `argv` is the C main argument vector. This is the initial thread, before
/// the runtime creates any workers. The service owns descriptor zero until exit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_front_reload_stdin(
    argc: libc::c_int,
    argv: *const *const libc::c_char,
) -> u8 {
    if argc != 2 || unsafe { CStr::from_ptr(*argv.add(1)) } != c"--serve" {
        return 0;
    }
    if let Err(error) = install() {
        eprintln!("Front reload input: {error}");
        return 103;
    }
    0
}

fn install() -> io::Result<()> {
    // All subsequently created threads inherit the blocked mask. A process-directed
    // HUP stays pending until the Stdin helper reads its one signalfd record.
    unsafe {
        let mut mask = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGHUP);
        let rc = libc::pthread_sigmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut());
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        let fd: RawFd = libc::signalfd(-1, &mask, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        if fd != libc::STDIN_FILENO {
            let rc = libc::dup3(fd, libc::STDIN_FILENO, libc::O_CLOEXEC);
            let result = if rc < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            };
            libc::close(fd);
            result?;
        }
    }
    Ok(())
}
