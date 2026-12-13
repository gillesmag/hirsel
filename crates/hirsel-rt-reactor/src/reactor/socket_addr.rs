use super::SocketTransfer;
use std::io;
use std::os::fd::{AsRawFd, RawFd};

impl SocketTransfer {
    pub fn local_addr(&self) -> io::Result<std::net::SocketAddr> {
        socket_addr(self.0.fd.as_raw_fd(), false)
    }

    pub fn peer_addr(&self) -> io::Result<std::net::SocketAddr> {
        socket_addr(self.0.fd.as_raw_fd(), true)
    }
}

fn socket_addr(fd: RawFd, peer: bool) -> io::Result<std::net::SocketAddr> {
    // SAFETY: `storage` is zero-initialized and sized for any socket address.
    unsafe {
        let mut storage: libc::sockaddr_storage = std::mem::zeroed();
        let mut len = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        let rc = if peer {
            libc::getpeername(fd, (&raw mut storage).cast(), &mut len)
        } else {
            libc::getsockname(fd, (&raw mut storage).cast(), &mut len)
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        match i32::from(storage.ss_family) {
            libc::AF_INET => {
                let v4 = &*(&raw const storage).cast::<libc::sockaddr_in>();
                Ok(std::net::SocketAddr::from((
                    std::net::Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr)),
                    u16::from_be(v4.sin_port),
                )))
            }
            libc::AF_INET6 => {
                let v6 = &*(&raw const storage).cast::<libc::sockaddr_in6>();
                Ok(std::net::SocketAddr::from((
                    std::net::Ipv6Addr::from(v6.sin6_addr.s6_addr),
                    u16::from_be(v6.sin6_port),
                )))
            }
            _ => Err(io::Error::from(io::ErrorKind::Unsupported)),
        }
    }
}
