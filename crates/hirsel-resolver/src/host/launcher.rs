//! Private launcher channel: each lookup uses a fresh reply stream so overlapping
//! and abandoned calls cannot exchange answers.
use crate::{Answer, Binding, Failure};
use std::{
    ffi::{CStr, CString},
    io::{self, Read, Write},
    net::IpAddr,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::net::UnixStream,
    },
    sync::{Arc, Mutex},
};

pub const INSTANCE_ENV: &str = "HIRSEL_RESOLVER_INSTANCE";
pub const SLOT: i32 = 4;
pub const LIFECYCLE: u8 = 0;
pub const NET: u8 = 1;
pub const STS: u8 = 2;
pub const FRONT_REATTACH: u8 = 3;
pub const FRONT_REATTACH_ENV: &str = "HIRSEL_FRONT_REATTACH";
pub type Instance = [u8; 16];
pub fn invalid() -> io::Error {
    io::Error::from_raw_os_error(libc::EPROTO)
}

pub fn send_stream(channel: &UnixStream, service: u8, stream: &UnixStream) -> io::Result<()> {
    let mut byte = service;
    let mut iov = libc::iovec {
        iov_base: (&raw mut byte).cast(),
        iov_len: 1,
    };
    let mut control = [0usize; 8];
    // SAFETY: control is aligned for cmsghdr and contains one owned-by-caller fd.
    unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = libc::CMSG_SPACE(size_of::<RawFd>() as _) as _;
        let header = libc::CMSG_FIRSTHDR(&msg);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as _) as _;
        libc::CMSG_DATA(header)
            .cast::<RawFd>()
            .write_unaligned(stream.as_raw_fd());
        loop {
            if libc::sendmsg(channel.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) == 1 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

pub fn receive_stream(channel: &UnixStream) -> io::Result<(u8, UnixStream)> {
    let mut service = 0u8;
    let mut iov = libc::iovec {
        iov_base: (&raw mut service).cast(),
        iov_len: 1,
    };
    let mut control = [0usize; 8];
    let mut received = Vec::new();
    // SAFETY: recvmsg fills aligned control storage and one service byte. Take
    // ownership of every delivered right, including those on a malformed frame.
    unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        loop {
            msg.msg_controllen = size_of_val(&control) as _;
            match libc::recvmsg(channel.as_raw_fd(), &mut msg, super::RIGHTS_FLAGS) {
                1 => break,
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                _ => {
                    let e = io::Error::last_os_error();
                    if e.kind() != io::ErrorKind::Interrupted {
                        return Err(e);
                    }
                }
            }
        }
        let mut header = libc::CMSG_FIRSTHDR(&msg);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let count =
                    ((*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / size_of::<RawFd>();
                let data = libc::CMSG_DATA(header).cast::<RawFd>();
                for i in 0..count {
                    received.push(OwnedFd::from_raw_fd(data.add(i).read_unaligned()));
                }
            }
            header = libc::CMSG_NXTHDR(&msg, header);
        }
        if msg.msg_flags & libc::MSG_CTRUNC != 0 || received.len() != 1 {
            return Err(invalid());
        }
        let fd = received.pop().unwrap();
        if libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut kind = 0i32;
        let mut len = size_of_val(&kind) as libc::socklen_t;
        if libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&raw mut kind).cast(),
            &mut len,
        ) < 0
            || kind != libc::SOCK_STREAM
        {
            return Err(invalid());
        }
        let stream = UnixStream::from(fd);
        if !stream.peer_addr()?.is_unnamed() || !stream.local_addr()?.is_unnamed() {
            return Err(invalid());
        }
        Ok((service, stream))
    }
}

#[derive(Clone)]
pub struct Client {
    channel: Arc<Mutex<UnixStream>>,
    instance: Instance,
}

pub enum Query<'a> {
    Net(&'a str, usize),
    Sts(&'a Binding),
}

impl Client {
    pub fn new(stream: UnixStream, instance: Instance) -> Self {
        Self {
            channel: Arc::new(Mutex::new(stream)),
            instance,
        }
    }

    pub fn lifecycle(&self) -> io::Result<UnixStream> {
        let (service, stream) = receive_stream(&self.channel.lock().unwrap())?;
        if service != LIFECYCLE {
            return Err(invalid());
        }
        Ok(stream)
    }

    pub fn lookup(&self, query: Query<'_>) -> Answer {
        let (mut call, reply) = UnixStream::pair().map_err(errno)?;
        let mut request = self.instance.to_vec();
        let (service, capacity) = match query {
            Query::Net(name, capacity) => {
                let len = u8::try_from(name.len()).map_err(|_| Failure::Transport(libc::EINVAL))?;
                request.extend_from_slice(&(capacity as u64).to_le_bytes());
                request.push(len);
                request.extend_from_slice(name.as_bytes());
                (NET, capacity)
            }
            Query::Sts(binding) => {
                request.extend_from_slice(binding);
                (STS, usize::MAX)
            }
        };
        {
            let mut channel = self.channel.lock().unwrap();
            send_stream(&channel, service, &reply).map_err(errno)?;
            // The tagged right and its length-prefixed payload are one frame.
            // A partial frame ends this channel for all subsequent calls.
            if let Err(error) = channel
                .write_all(&(request.len() as u16).to_le_bytes())
                .and_then(|()| channel.write_all(&request))
            {
                let _ = channel.shutdown(std::net::Shutdown::Both);
                return Err(errno(error));
            }
        }
        drop(reply);
        match read::<1>(&mut call).map_err(errno)?[0] {
            0 => {}
            1 => {
                return Err(Failure::Resolver(i32::from_le_bytes(
                    read(&mut call).map_err(errno)?,
                )));
            }
            2 => return Err(Failure::Denied),
            3 => {
                return Err(Failure::Transport(i32::from_le_bytes(
                    read(&mut call).map_err(errno)?,
                )));
            }
            _ => return Err(Failure::Transport(libc::EPROTO)),
        }
        let mut addresses = Vec::new();
        loop {
            match read::<1>(&mut call).map_err(errno)?[0] {
                0 => return Ok(addresses),
                4 if addresses.len() < capacity => {
                    addresses.push(IpAddr::from(read::<4>(&mut call).map_err(errno)?))
                }
                6 if addresses.len() < capacity => {
                    addresses.push(IpAddr::from(read::<16>(&mut call).map_err(errno)?))
                }
                _ => return Err(Failure::Transport(libc::EPROTO)),
            }
        }
    }
}

fn errno(error: io::Error) -> Failure {
    Failure::Transport(error.raw_os_error().unwrap_or(libc::EIO))
}

pub fn read<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn write_answer(out: &mut UnixStream, answer: Answer) -> io::Result<()> {
    let mut bytes = Vec::new();
    match answer {
        Err(Failure::Denied) => bytes.push(2),
        Err(Failure::Resolver(code)) => {
            bytes.push(1);
            bytes.extend_from_slice(&code.to_le_bytes());
        }
        Err(Failure::Transport(code)) => {
            bytes.push(3);
            bytes.extend_from_slice(&code.to_le_bytes());
        }
        Ok(addresses) => {
            bytes.push(0);
            for address in addresses {
                match address {
                    IpAddr::V4(v4) => {
                        bytes.push(4);
                        bytes.extend_from_slice(&v4.octets());
                    }
                    IpAddr::V6(v6) => {
                        bytes.push(6);
                        bytes.extend_from_slice(&v6.octets());
                    }
                }
            }
            bytes.push(0);
        }
    }
    out.write_all(&bytes)
}

#[cfg(hirsel_fault_laws)]
pub type LawLookup = Arc<dyn Fn(&CStr, usize) -> Answer + Send + Sync>;

pub struct Broker {
    instance: Instance,
    rules: Vec<crate::ResolveRule>,
    endpoints: std::collections::BTreeMap<String, String>,
    #[cfg(not(hirsel_fault_laws))]
    lookup: fn(&CStr, usize) -> Answer,
    #[cfg(hirsel_fault_laws)]
    lookup: LawLookup,
}

impl Broker {
    pub fn new(
        instance: Instance,
        rules: Vec<crate::ResolveRule>,
        endpoints: std::collections::BTreeMap<String, String>,
    ) -> Self {
        Self {
            instance,
            rules,
            endpoints,
            #[cfg(not(hirsel_fault_laws))]
            lookup: crate::getaddrinfo,
            #[cfg(hirsel_fault_laws)]
            lookup: Arc::new(crate::getaddrinfo),
        }
    }

    #[cfg(hirsel_fault_laws)]
    pub fn with_lookup(mut self, lookup: Option<LawLookup>) -> Self {
        if let Some(lookup) = lookup {
            self.lookup = lookup;
        }
        self
    }

    fn request(&self, service: u8, mut payload: &[u8]) -> io::Result<(CString, usize)> {
        use crate::Name;
        let denied = || io::Error::from_raw_os_error(libc::EACCES);
        if read::<16>(&mut payload)? != self.instance {
            return Err(denied());
        }
        let (name, capacity) = match service {
            NET => {
                let capacity = u64::from_le_bytes(read(&mut payload)?);
                let [length] = read(&mut payload)?;
                let mut bytes = vec![0; usize::from(length)];
                payload.read_exact(&mut bytes)?;
                let name = std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(Name::parse)
                    .ok_or_else(denied)?;
                if !matches!(name, Name::Dns(_))
                    || !self.rules.iter().any(|rule| rule.permits(&name))
                {
                    return Err(denied());
                }
                (bytes, usize::try_from(capacity).map_err(|_| invalid())?)
            }
            STS => {
                let key = read::<32>(&mut payload)?;
                (
                    self.endpoints
                        .get(&hirsel_core_ids::hex::encode(&key))
                        .ok_or_else(denied)?
                        .as_bytes()
                        .to_vec(),
                    usize::MAX,
                )
            }
            _ => return Err(invalid()),
        };
        if !payload.is_empty() {
            return Err(invalid());
        }
        Ok((CString::new(name).map_err(|_| invalid())?, capacity))
    }
}

pub fn serve(mut host: UnixStream, broker: Broker) {
    while let Ok((service, mut reply)) = receive_stream(&host) {
        let Ok(length) = read(&mut host).map(u16::from_le_bytes) else {
            break;
        };
        // instance + capacity + DNS length + the longest accepted spelling
        let mut payload = [0u8; 16 + 8 + 1 + 255];
        let Some(payload) = payload.get_mut(..usize::from(length)) else {
            break;
        };
        if host.read_exact(payload).is_err() {
            break;
        }
        let answer = match broker.request(service, payload) {
            Ok((name, capacity)) => {
                #[cfg(not(hirsel_fault_laws))]
                let lookup = broker.lookup;
                #[cfg(hirsel_fault_laws)]
                let lookup = Arc::clone(&broker.lookup);
                match reply.try_clone().and_then(|mut destination| {
                    crate::pool::submit(move || {
                        let _ = write_answer(&mut destination, lookup(&name, capacity));
                    })
                }) {
                    Ok(()) => continue,
                    Err(error) => Failure::Transport(error.raw_os_error().unwrap_or(libc::EIO)),
                }
            }
            Err(error) if error.raw_os_error() == Some(libc::EACCES) => Failure::Denied,
            Err(_) => Failure::Transport(libc::EPROTO),
        };
        let _ = write_answer(&mut reply, Err(answer));
    }
}

#[cfg(test)]
#[path = "launcher_tests.rs"]
mod tests;
