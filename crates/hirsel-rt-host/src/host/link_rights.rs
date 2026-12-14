//! The host half of HC-6 link carriers: one descriptor riding a stream record, and a
//! frame frozen in a sealed `memfd` where the host has one.
use std::{
    io,
    os::{
        fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::net::UnixStream,
    },
};

#[cfg(target_os = "linux")]
const CMSG_CLOEXEC: libc::c_int = libc::MSG_CMSG_CLOEXEC;
#[cfg(target_vendor = "apple")]
const CMSG_CLOEXEC: libc::c_int = 0;
#[cfg(target_os = "linux")]
const NO_SIGNAL: libc::c_int = libc::MSG_NOSIGNAL;
#[cfg(target_vendor = "apple")]
const NO_SIGNAL: libc::c_int = 0;

/// One `recvmsg` into `buf`, pushing the descriptors that rode on it onto `fds`. End of
/// stream, an error, a truncated control message or a second descriptor all answer None.
pub(crate) fn receive(
    stream: &UnixStream,
    buf: &mut [u8],
    fds: &mut Vec<OwnedFd>,
) -> Option<usize> {
    let mut control = [0u64; 8];
    loop {
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        };
        // SAFETY: plain data; the pointers below live through recvmsg.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &raw mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = std::mem::size_of_val(&control) as _;
        // SAFETY: message describes live buffers.
        let n = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut message, CMSG_CLOEXEC) };
        if n < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
        // SAFETY: recvmsg filled message.msg_control with valid headers.
        unsafe {
            let mut header = libc::CMSG_FIRSTHDR(&message);
            while !header.is_null() {
                if (*header).cmsg_level == libc::SOL_SOCKET
                    && (*header).cmsg_type == libc::SCM_RIGHTS
                {
                    let data = libc::CMSG_DATA(header).cast::<RawFd>();
                    let len = ((*header).cmsg_len as usize - (data as usize - header as usize))
                        / std::mem::size_of::<RawFd>();
                    for at in 0..len {
                        let fd = OwnedFd::from_raw_fd(data.add(at).read_unaligned());
                        #[cfg(target_vendor = "apple")]
                        libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
                        fds.push(fd);
                    }
                }
                header = libc::CMSG_NXTHDR(&message, header);
            }
        }
        if n == 0 || fds.len() > 1 || message.msg_flags & libc::MSG_CTRUNC != 0 {
            return None;
        }
        return Some(n as usize);
    }
}

/// The bytes `stream` holds for the next read, up to `buf`, left in place with any
/// descriptor riding on them; 0 at end of stream, None on an error.
pub(crate) fn peek(stream: &UnixStream, buf: &mut [u8]) -> Option<usize> {
    loop {
        // SAFETY: recv writes at most `buf.len()` bytes into the live buffer.
        let n = unsafe {
            libc::recv(
                stream.as_raw_fd(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                libc::MSG_PEEK,
            )
        };
        if n >= 0 {
            return Some(n as usize);
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return None;
        }
    }
}

/// The bytes written to `stream` that its peer has not yet read, by the kernel's own
/// count of the buffers it still holds; None where the host keeps no such count.
pub(crate) fn unread(stream: &UnixStream) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let mut unread: libc::c_int = 0;
        // SAFETY: SIOCOUTQ writes one int for the live socket.
        let rc = unsafe { libc::ioctl(stream.as_raw_fd(), libc::TIOCOUTQ, &raw mut unread) };
        (rc == 0).then(|| u64::try_from(unread).ok()).flatten()
    }
    #[cfg(target_vendor = "apple")]
    {
        let _ = stream;
        None
    }
}

/// One `sendmsg` of `bytes` with `fd` as `SCM_RIGHTS` on the first byte; the count sent.
pub(crate) fn send_with_right(
    stream: &UnixStream,
    bytes: &[u8],
    fd: BorrowedFd<'_>,
) -> io::Result<usize> {
    send(stream, &[io::IoSlice::new(bytes)], Some(fd))
}

/// One vectored send, optionally carrying a descriptor on the first byte.
pub(crate) fn send(
    stream: &UnixStream,
    parts: &[io::IoSlice<'_>],
    right: Option<BorrowedFd<'_>>,
) -> io::Result<usize> {
    let mut control = [0u64; 4];
    let size = std::mem::size_of::<RawFd>() as u32;
    loop {
        // SAFETY: IoSlice has iovec's ABI. sendmsg reads the slices and their bytes,
        // and the optional control message and borrowed fd stay live until it returns.
        let n = unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = parts.as_ptr().cast_mut().cast();
            message.msg_iovlen = parts.len() as _;
            if let Some(fd) = right {
                message.msg_control = control.as_mut_ptr().cast();
                message.msg_controllen = libc::CMSG_SPACE(size) as _;
                let header = libc::CMSG_FIRSTHDR(&message);
                (*header).cmsg_level = libc::SOL_SOCKET;
                (*header).cmsg_type = libc::SCM_RIGHTS;
                (*header).cmsg_len = libc::CMSG_LEN(size) as _;
                libc::CMSG_DATA(header)
                    .cast::<RawFd>()
                    .write_unaligned(fd.as_raw_fd());
            }
            libc::sendmsg(stream.as_raw_fd(), &message, NO_SIGNAL)
        };
        if n >= 0 {
            return Ok(n as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// The seals a frame's `memfd` holds: its bytes can no longer change.
#[cfg(target_os = "linux")]
const FROZEN: libc::c_int =
    libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;

/// A fresh `memfd` holding `bytes`, sealed against every change when `seal`.
#[cfg(target_os = "linux")]
fn memfd(bytes: &[u8], seal: bool) -> Option<OwnedFd> {
    use std::io::Write;
    // SAFETY: memfd_create reads one NUL-terminated name.
    let raw = unsafe {
        libc::memfd_create(
            c"hirsel-link-frame".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if raw < 0 {
        return None;
    }
    // SAFETY: the descriptor is fresh and owned.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    std::fs::File::from(fd.try_clone().ok()?)
        .write_all(bytes)
        .ok()?;
    // SAFETY: fcntl on an owned descriptor.
    (!seal || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, FROZEN) } == 0).then_some(fd)
}

/// `frame` in a fresh `memfd` sealed against every change, or None where the host has
/// none, and the frame rides inline.
pub(crate) fn sealed(frame: &[u8]) -> Option<OwnedFd> {
    #[cfg(target_os = "linux")]
    return memfd(frame, true);
    #[cfg(target_vendor = "apple")]
    {
        let _ = frame;
        None
    }
}

/// A `memfd` holding `bytes` that its holder can still change: what a careless or
/// hostile peer would send.
#[cfg(feature = "unit-check")]
pub(crate) fn unsealed(bytes: &[u8]) -> Option<OwnedFd> {
    #[cfg(target_os = "linux")]
    return memfd(bytes, false);
    #[cfg(target_vendor = "apple")]
    {
        let _ = bytes;
        None
    }
}

/// The `len` bytes of a frame's `memfd`, which must be sealed against every change and
/// exactly `len` long. None for anything else, and on a host with no sealed `memfd`.
pub(crate) fn unseal(fd: OwnedFd, len: usize) -> Option<Vec<u8>> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::FileExt;
        // SAFETY: F_GET_SEALS only reads the object's seals.
        let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
        if seals < 0 || seals & FROZEN != FROZEN {
            return None;
        }
        let file = std::fs::File::from(fd);
        if file.metadata().ok()?.len() != len as u64 {
            return None;
        }
        let mut frame = vec![0; len];
        file.read_exact_at(&mut frame, 0).ok()?;
        Some(frame)
    }
    #[cfg(target_vendor = "apple")]
    {
        let _ = (fd, len);
        None
    }
}
