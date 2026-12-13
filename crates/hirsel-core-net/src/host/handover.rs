use super::{Frame, MAX_HANDOVER_FRAME, invalid};
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::time::Instant;

pub fn fd_headroom(reserve: u32) -> u32 {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: limit is a writable rlimit.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return 0;
    }
    #[cfg(target_os = "linux")]
    let path = "/proc/self/fd";
    #[cfg(target_vendor = "apple")]
    let path = "/dev/fd";
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut free = limit.rlim_cur.saturating_sub(reserve.into());
    for entry in entries {
        if entry.is_err() {
            return 0;
        }
        free = free.saturating_sub(1);
    }
    free.min(u32::MAX.into()) as u32
}

/// A failed frame transfer poisons the channel. The peer must observe EOF
/// before it can mistake a partial frame for a new transaction.
pub struct Channel {
    stream: UnixStream,
    prefix: [u8; 4],
    body: Vec<u8>,
    filled: usize,
    right: Option<OwnedFd>,
}

impl Channel {
    pub fn new(stream: UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        #[cfg(target_vendor = "apple")]
        {
            let one = 1i32;
            // SAFETY: the initialized option and socket live through setsockopt.
            if unsafe {
                libc::setsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_NOSIGPIPE,
                    (&raw const one).cast(),
                    4,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Self {
            stream,
            prefix: [0; 4],
            body: Vec::new(),
            filled: 0,
            right: None,
        })
    }

    pub fn close(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    pub fn send(
        &self,
        frame: &Frame,
        right: Option<BorrowedFd<'_>>,
        check: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if frame.carries_fd() != right.is_some() {
            return Err(invalid());
        }
        self.send_bytes(&frame.encode()?, right, check)
    }

    pub(crate) fn send_bytes(
        &self,
        bytes: &[u8],
        right: Option<BorrowedFd<'_>>,
        mut check: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let mut at = 0;
        while at < bytes.len() {
            if let Err(e) = check() {
                if at != 0 {
                    self.close();
                }
                return Err(e);
            }
            match send(&self.stream, &bytes[at..], right.filter(|_| at == 0)) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => at += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.wait(libc::POLLOUT)?,
                Err(e) => {
                    self.close();
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn receive(
        &mut self,
        mut check: impl FnMut() -> io::Result<()>,
    ) -> io::Result<(Frame, Option<OwnedFd>)> {
        loop {
            check()?;
            if let Some(frame) = self.try_receive()? {
                return Ok(frame);
            }
            self.wait(libc::POLLIN)?;
        }
    }

    pub fn deadline(end: Instant) -> impl FnMut() -> io::Result<()> {
        move || {
            if Instant::now() >= end {
                Err(io::ErrorKind::TimedOut.into())
            } else {
                Ok(())
            }
        }
    }

    fn wait(&self, events: i16) -> io::Result<()> {
        let mut p = libc::pollfd {
            fd: self.stream.as_raw_fd(),
            events,
            revents: 0,
        };
        // SAFETY: p describes exactly one live poll slot.
        if unsafe { libc::poll(&mut p, 1, 10) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn try_receive(&mut self) -> io::Result<Option<(Frame, Option<OwnedFd>)>> {
        let result = self.read_body(3, &mut || Ok(())).and_then(|()| {
            let frame = Frame::decode(&self.body)?;
            if frame.carries_fd() != self.right.is_some() {
                return Err(invalid());
            }
            Ok(frame)
        });
        match result {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => {
                self.close();
                self.right = None;
                Err(e)
            }
            Ok(frame) => Ok(Some((frame, self.right.take()))),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn external_body(&mut self, end: Instant) -> io::Result<(&[u8], Option<OwnedFd>)> {
        loop {
            match self.read_body(64, &mut Self::deadline(end)) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.wait(libc::POLLIN)?,
                Err(e) => return Err(e),
                Ok(()) => return Ok((&self.body, self.right.take())),
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn finish_write(&self) -> io::Result<()> {
        self.stream.shutdown(std::net::Shutdown::Write)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn expect_eof(&self, end: Instant) -> io::Result<()> {
        use std::io::Read;
        loop {
            Self::deadline(end)()?;
            match (&self.stream).read(&mut [0]) {
                Ok(0) => return Ok(()),
                Ok(_) => return Err(invalid()),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.wait(libc::POLLIN)?,
                Err(e) => return Err(e),
            }
        }
    }

    fn read_body(
        &mut self,
        min: usize,
        check: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        loop {
            check()?;
            let buf = if min == 64 && self.filled == 0 {
                &mut self.prefix[..1]
            } else if self.filled < 4 {
                &mut self.prefix[self.filled..]
            } else {
                &mut self.body[self.filled - 4..]
            };
            let (n, fd) = receive(&self.stream, buf, min == 64)?;
            if fd.is_some() {
                if self.filled != 0 {
                    return Err(invalid());
                }
                self.right = fd;
            }
            self.filled += n;
            if self.filled == 4 {
                let len = u32::from_le_bytes(self.prefix) as usize;
                if !(min..=MAX_HANDOVER_FRAME).contains(&len) {
                    return Err(invalid());
                }
                self.body.resize(len, 0);
            } else if self.filled == 4 + self.body.len() {
                self.filled = 0;
                return Ok(());
            }
        }
    }
}
#[cfg(target_os = "linux")]
const NO_SIGNAL: libc::c_int = libc::MSG_NOSIGNAL;
#[cfg(target_vendor = "apple")]
const NO_SIGNAL: libc::c_int = 0;

/// One `recvmsg` into `buf`, owning all delivered descriptors. End of
/// stream, an error, a truncated control message or a second descriptor all fail closed.
fn receive(
    stream: &UnixStream,
    buf: &mut [u8],
    strict: bool,
) -> io::Result<(usize, Option<OwnedFd>)> {
    let mut fds = Vec::new();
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
        let n =
            unsafe { libc::recvmsg(stream.as_raw_fd(), &mut message, crate::host::RIGHTS_FLAGS) };
        if n < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(io::Error::last_os_error());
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
                        if libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                            message.msg_flags |= libc::MSG_CTRUNC;
                        }
                        fds.push(fd);
                    }
                } else if strict {
                    message.msg_flags |= libc::MSG_CTRUNC;
                }
                header = libc::CMSG_NXTHDR(&message, header);
            }
        }
        if n == 0 || fds.len() > 1 || message.msg_flags & (libc::MSG_CTRUNC | libc::MSG_TRUNC) != 0
        {
            return Err(invalid());
        }
        return Ok((n as usize, fds.pop()));
    }
}

/// One vectored send, optionally carrying a descriptor on the first byte.
fn send(stream: &UnixStream, bytes: &[u8], right: Option<BorrowedFd<'_>>) -> io::Result<usize> {
    let parts = [io::IoSlice::new(bytes)];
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
