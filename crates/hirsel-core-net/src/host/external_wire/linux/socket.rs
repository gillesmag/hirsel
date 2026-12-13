//! Kernel-observable facts only. Never consume a pending error with SO_ERROR.
use super::{HandoverSocketMeta, Origin, require};
use crate::tcp_options::{TcpKeepalive, TimestampDomain};
use serde::{Deserialize, Serialize};
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::os::fd::{AsRawFd, BorrowedFd};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub local: SocketAddr,
    pub peer: SocketAddr,
    pub receive: u32,
    pub send: u32,
    pub unsent: u32,
    pub buffers: [u32; 2],
    pub nodelay: bool,
    pub keepalive: Option<[u32; 3]>,
    pub timeout: u32,
    pub lowat: u32,
    pub busy_poll: u32,
    pub stamping: u32,
}

impl Facts {
    pub fn read(fd: BorrowedFd<'_>) -> io::Result<Self> {
        let raw = fd.as_raw_fd();
        let option = |level, key, out: &mut [u8]| -> io::Result<usize> {
            let mut size = out.len() as libc::socklen_t;
            // SAFETY: fd is borrowed and out is writable for size bytes.
            if unsafe { libc::getsockopt(raw, level, key, out.as_mut_ptr().cast(), &mut size) } != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(size as usize)
        };
        let int = |level, key| -> io::Result<u32> {
            let mut bytes = [0; 4];
            require(option(level, key, &mut bytes)? == 4)?;
            Ok(u32::from_ne_bytes(bytes))
        };
        let sock = |key| int(libc::SOL_SOCKET, key);
        let tcp = |key| int(libc::IPPROTO_TCP, key);
        let queue = |key| -> io::Result<u32> {
            let mut n = 0i32;
            // SAFETY: each queue ioctl writes a single int.
            if unsafe { libc::ioctl(raw, key, &mut n) } != 0 {
                return Err(io::Error::last_os_error());
            }
            n.try_into().map_err(|_| super::invalid())
        };
        let mut info = [0; 8];
        let stamping = sock(libc::SO_TIMESTAMPING)?;
        require(
            sock(libc::SO_TYPE)? == libc::SOCK_STREAM as u32
                && sock(libc::SO_PROTOCOL)? == libc::IPPROTO_TCP as u32
                && sock(libc::SO_ACCEPTCONN)? == 0
                && tcp(libc::TCP_REPAIR)? == 0
                && option(libc::IPPROTO_TCP, libc::TCP_INFO, &mut info)? == 8
                && info[0] == 1
                && option(libc::IPPROTO_TCP, libc::TCP_ULP, &mut [0; 16])? == 0
                && stamping & (1 | 2 | 128 | 256 | 512) == 0,
        )?;
        let stream = TcpStream::from(fd.try_clone_to_owned()?);
        let send = queue(libc::TIOCOUTQ)?;
        let unsent = queue(0x894B /* SIOCOUTQNSD */)?;
        require(unsent <= send)?;
        Ok(Self {
            local: stream.local_addr()?,
            peer: stream.peer_addr()?,
            receive: queue(libc::FIONREAD)?,
            send,
            unsent,
            buffers: [sock(libc::SO_RCVBUF)?, sock(libc::SO_SNDBUF)?],
            nodelay: tcp(libc::TCP_NODELAY)? != 0,
            keepalive: if sock(libc::SO_KEEPALIVE)? == 0 {
                None
            } else {
                Some([
                    tcp(libc::TCP_KEEPIDLE)?,
                    tcp(libc::TCP_KEEPINTVL)?,
                    tcp(libc::TCP_KEEPCNT)?,
                ])
            },
            timeout: tcp(libc::TCP_USER_TIMEOUT)?,
            lowat: tcp(libc::TCP_NOTSENT_LOWAT)?,
            busy_poll: sock(libc::SO_BUSY_POLL)?,
            stamping,
        })
    }

    pub fn verify(&self, meta: HandoverSocketMeta) -> io::Result<()> {
        require(match meta.origin {
            Origin::Connected(peer) => self.peer == peer,
            Origin::Accepted(port) => self.local.port() == port,
            Origin::Listener(_) => false,
        })?;
        let opts = meta.options;
        let stamps = match opts.stamps {
            None => 0,
            Some(s) if s.mask.rx && !s.mask.any_tx() => match s.domain {
                TimestampDomain::Software => 16 | 8,
                TimestampDomain::Hardware => 16 | 64 | 4,
            },
            Some(_) => return Err(super::invalid()),
        };
        require(
            self.nodelay == opts.nodelay
                && self
                    .keepalive
                    .map(|[idle_s, interval_s, count]| TcpKeepalive {
                        idle_s,
                        interval_s,
                        count,
                    })
                    == opts.keepalive
                && self.timeout == opts.user_timeout_ms
                && self.lowat == opts.notsent_lowat
                && self.busy_poll == opts.busy_poll_us
                && self.stamping == stamps
                && u64::from(self.buffers[0]) >= 2 * u64::from(opts.recv_bytes)
                && u64::from(self.buffers[1]) >= 2 * u64::from(opts.send_bytes),
        )
    }
}
