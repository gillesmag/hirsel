//! A terminal pair is allocated in the supervisor before the session exists.
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn owned(fd: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: each caller transfers a freshly opened descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(check(fd)?) })
}

pub(crate) fn resize(fd: RawFd, cols: u16, rows: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_col: cols,
        ws_row: rows,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCSWINSZ copies one initialized winsize.
    check(unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &raw const size) })?;
    Ok(())
}

pub(crate) fn open(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let flags = libc::O_RDWR | libc::O_NOCTTY;
    // SAFETY: both opens request O_NOCTTY so a session-leading supervisor stays detached.
    unsafe {
        #[cfg(target_os = "linux")]
        let master = owned(libc::posix_openpt(flags | libc::O_CLOEXEC))?;
        #[cfg(target_os = "macos")]
        let master = owned(libc::posix_openpt(flags))?;
        let fd = master.as_raw_fd();
        #[cfg(target_os = "macos")]
        {
            check(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC))?;
            check(libc::grantpt(fd))?;
        }
        check(libc::unlockpt(fd))?;
        #[cfg(target_os = "linux")]
        let slave = owned(libc::ioctl(fd, libc::TIOCGPTPEER, flags | libc::O_CLOEXEC))?;
        #[cfg(target_os = "macos")]
        let slave = {
            let mut path = [0i8; 128];
            check(libc::ioctl(fd, libc::TIOCPTYGNAME as _, path.as_mut_ptr()))?;
            owned(libc::open(path.as_ptr(), flags | libc::O_CLOEXEC))?
        };
        resize(fd, cols, rows)?;
        let mut modes = std::mem::zeroed();
        check(libc::tcgetattr(slave.as_raw_fd(), &mut modes))?;
        modes.c_iflag |= libc::IUTF8;
        check(libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &modes))?;
        let status = check(libc::fcntl(fd, libc::F_GETFL))?;
        check(libc::fcntl(fd, libc::F_SETFL, status | libc::O_NONBLOCK))?;
        Ok((master, slave))
    }
}
