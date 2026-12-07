//! Atomic attachment datagrams. Every installed descriptor enters Rust ownership
//! before any validation can return, including descriptors in a truncated packet.
use std::{
    io,
    mem::{self, size_of, size_of_val},
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
    os::unix::net::UnixDatagram,
};

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Front attachment datagram",
    )
}

const MAX_RIGHTS: usize = 3;

pub fn send(socket: &UnixDatagram, record: &[u8], rights: &[BorrowedFd<'_>]) -> io::Result<()> {
    if rights.is_empty() {
        return match socket.send(record)? == record.len() {
            true => Ok(()),
            false => Err(invalid()),
        };
    }
    if rights.len() > MAX_RIGHTS {
        return Err(invalid());
    }
    let mut fds: [RawFd; MAX_RIGHTS] = [-1; MAX_RIGHTS];
    for (slot, right) in fds.iter_mut().zip(rights) {
        *slot = right.as_raw_fd();
    }
    let fds = &fds[..rights.len()];
    let mut control = [0u64; 8];
    let mut data = libc::iovec {
        iov_base: record.as_ptr().cast_mut().cast(),
        iov_len: record.len(),
    };
    // SAFETY: all msghdr pointers below borrow live, aligned buffers through sendmsg.
    unsafe {
        let mut msg: libc::msghdr = mem::zeroed();
        msg.msg_iov = &raw mut data;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        let bytes = size_of_val(fds) as u32;
        msg.msg_controllen = libc::CMSG_SPACE(bytes) as _;
        assert!(msg.msg_controllen as usize <= size_of_val(&control));
        let header = libc::CMSG_FIRSTHDR(&msg);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(bytes) as _;
        std::ptr::copy_nonoverlapping(
            fds.as_ptr(),
            libc::CMSG_DATA(header).cast::<RawFd>(),
            fds.len(),
        );
        loop {
            let n = libc::sendmsg(socket.as_raw_fd(), &msg, 0);
            if n >= 0 {
                return if n as usize == record.len() {
                    Ok(())
                } else {
                    Err(invalid())
                };
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }
}

pub fn receive(socket: &UnixDatagram, record: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut control = [0u64; 8];
    let mut data = libc::iovec {
        iov_base: record.as_mut_ptr().cast(),
        iov_len: record.len(),
    };
    let flags = super::super::RIGHTS_FLAGS;
    // SAFETY: recvmsg fills only these two buffers. Each returned SCM_RIGHTS
    // integer denotes a fresh descriptor owned by this process, including on truncation.
    unsafe {
        loop {
            let mut msg: libc::msghdr = mem::zeroed();
            msg.msg_iov = &raw mut data;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = size_of_val(&control) as _;
            let n = libc::recvmsg(socket.as_raw_fd(), &mut msg, flags);
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            let mut valid = msg.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) == 0;
            let mut fds = Vec::new();
            let mut header = libc::CMSG_FIRSTHDR(&msg);
            while !header.is_null() {
                if (*header).cmsg_level == libc::SOL_SOCKET
                    && (*header).cmsg_type == libc::SCM_RIGHTS
                {
                    valid &= fds.is_empty();
                    let bytes =
                        ((*header).cmsg_len as usize).saturating_sub(libc::CMSG_LEN(0) as usize);
                    valid &= bytes > 0 && bytes.is_multiple_of(size_of::<RawFd>());
                    let source = libc::CMSG_DATA(header).cast::<RawFd>();
                    for at in 0..bytes / size_of::<RawFd>() {
                        fds.push(OwnedFd::from_raw_fd(source.add(at).read_unaligned()));
                    }
                } else {
                    valid = false;
                }
                header = libc::CMSG_NXTHDR(&msg, header);
            }
            if !valid || fds.len() > MAX_RIGHTS {
                return Err(invalid());
            }
            // A host without an atomic close-on-exec receive marks each right here.
            if flags == 0 {
                for fd in &fds {
                    if libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
            }
            return Ok((n as usize, fds));
        }
    }
}

pub fn expect(socket: &UnixDatagram, expected: &[u8]) -> io::Result<Vec<OwnedFd>> {
    let mut bytes = vec![0; expected.len()];
    let (count, fds) = receive(socket, &mut bytes)?;
    if count != bytes.len() || bytes != expected {
        return Err(invalid());
    }
    Ok(fds)
}

pub fn option(fd: impl AsFd, level: i32, name: i32) -> io::Result<i32> {
    let mut kind = 0i32;
    let mut len = size_of_val(&kind) as libc::socklen_t;
    // SAFETY: the output word and its size remain live through getsockopt.
    if unsafe {
        libc::getsockopt(
            fd.as_fd().as_raw_fd(),
            level,
            name,
            (&raw mut kind).cast(),
            &mut len,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(kind)
}
