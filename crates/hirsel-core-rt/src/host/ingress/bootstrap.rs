//! A fresh challenge is addressed to the process returned by the ingress spawn.
//! Only that child inherits the peer endpoint through its explicit descriptor table.
use super::{VERSION, rights};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    io,
    net::TcpListener,
    os::fd::{AsRawFd, OwnedFd},
    os::unix::net::{UnixDatagram, UnixStream},
    sync::Mutex,
};

/// `PPID:RIGHTS_FD:CONTROL_FD`, set only for the ingress child the launcher spawned.
pub const INGRESS_ENV: &str = "HIRSEL_INGRESS";
pub const RIGHTS_FD: i32 = 3;
pub const CONTROL_FD: i32 = 4;

const CHALLENGE: u8 = 2;
const CONFIRM: u8 = 3;
const CHALLENGE_LEN: usize = 22;

enum Phase {
    Fresh,
    Challenged(u32),
    Connected,
}

pub struct IngressStart {
    phase: Phase,
    socket: UnixDatagram,
    nonce: [u8; 16],
}

impl IngressStart {
    /// Transfer the second endpoint through the ingress child's exec table only.
    pub fn pair() -> io::Result<(Self, OwnedFd)> {
        let (socket, receiver) = UnixDatagram::pair()?;
        socket.set_nonblocking(true)?;
        let mut nonce = [0; 16];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| io::Error::other("Front challenge entropy unavailable"))?;
        Ok((
            Self {
                socket,
                nonce,
                phase: Phase::Fresh,
            },
            receiver.into(),
        ))
    }

    pub fn challenge(&mut self, ingress_pid: u32) -> io::Result<()> {
        if !matches!(self.phase, Phase::Fresh) {
            return Err(refusal());
        }
        rights::send(
            &self.socket,
            &challenge(CHALLENGE, ingress_pid, self.nonce),
            &[],
        )?;
        self.phase = Phase::Challenged(ingress_pid);
        Ok(())
    }

    /// WouldBlock keeps the start pending in the supervisor's readiness loop.
    pub fn confirm(&mut self) -> io::Result<()> {
        let Phase::Challenged(ingress_pid) = self.phase else {
            return Err(refusal());
        };
        let rights = rights::expect(&self.socket, &challenge(CONFIRM, ingress_pid, self.nonce))?;
        if !rights.is_empty() {
            return Err(refusal());
        }
        self.phase = Phase::Connected;
        Ok(())
    }

    /// Send one transfer's two rights. The caller never reuses a transfer number.
    pub fn attach(
        &self,
        transfer: u64,
        listener: &TcpListener,
        stream: &UnixStream,
    ) -> io::Result<()> {
        if !matches!(self.phase, Phase::Connected) {
            return Err(refusal());
        }
        super::send_attachment(&self.socket, self.nonce, transfer, listener, stream)
    }
}

fn challenge(kind: u8, pid: u32, nonce: [u8; 16]) -> [u8; CHALLENGE_LEN] {
    let mut record = [0; CHALLENGE_LEN];
    record[..2].copy_from_slice(&[VERSION, kind]);
    record[2..6].copy_from_slice(&pid.to_le_bytes());
    record[6..].copy_from_slice(&nonce);
    record
}

fn refusal() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "invalid Front bootstrap")
}

pub(super) struct Receiver {
    socket: UnixDatagram,
    nonce: [u8; 16],
    control: Option<OwnedFd>,
    latest: Option<u64>,
    place: Option<(u64, UnixStream)>,
}

static RECEIVER: Mutex<Option<Receiver>> = Mutex::new(None);

impl Receiver {
    pub(super) fn connected(socket: UnixDatagram, nonce: [u8; 16]) -> Self {
        Self {
            socket,
            nonce,
            control: None,
            latest: None,
            place: None,
        }
    }

    /// Role 0 is the control session, role 1 the listener of a transfer newer than every
    /// earlier one, role 2 the Place stream that arrived with that listener. Each is
    /// taken once. A datagram for any other receiver or transfer is consumed and closed.
    pub(super) fn take(&mut self, transfer: u64, role: u64) -> Option<OwnedFd> {
        match role {
            0 => self.control.take(),
            1 => {
                if self.latest.is_some_and(|last| transfer <= last) {
                    return None;
                }
                self.place = None;
                let (listener, stream) =
                    super::receive_attachment(&self.socket, self.nonce, transfer).ok()?;
                listener.set_nonblocking(true).ok()?;
                stream.set_nonblocking(true).ok()?;
                self.latest = Some(transfer);
                self.place = Some((transfer, stream));
                Some(listener.into())
            }
            2 => match self.place.take() {
                Some((held, stream)) if held == transfer => Some(stream.into()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Verify the exclusively inherited datagram slot and answer the launcher's challenge.
    pub(super) fn verify(slot: OwnedFd) -> io::Result<Self> {
        let fd = slot.as_raw_fd();
        if hirsel_rt_kernel::host::sys::socket_domain(fd)? != libc::AF_UNIX
            || rights::option(&slot, libc::SOL_SOCKET, libc::SO_TYPE)? != libc::SOCK_DGRAM
        {
            return Err(refusal());
        }
        let socket = UnixDatagram::from(slot);
        if !socket.local_addr()?.is_unnamed() || !socket.peer_addr()?.is_unnamed() {
            return Err(refusal());
        }
        // SAFETY: these identity queries have no inputs or failure modes.
        let (parent, uid) = unsafe { (libc::getppid(), libc::geteuid()) };
        if !launcher_peer(&socket, parent, uid)? {
            return Err(refusal());
        }
        let mut record = [0; CHALLENGE_LEN];
        let (len, delivered) = rights::receive(&socket, &mut record)?;
        let pid = std::process::id();
        if !delivered.is_empty()
            || len != record.len()
            || record[..2] != [VERSION, CHALLENGE]
            || record[2..6] != pid.to_le_bytes()
        {
            return Err(refusal());
        }
        let nonce = record[6..].try_into().unwrap();
        rights::send(&socket, &challenge(CONFIRM, pid, nonce), &[])?;
        socket.set_nonblocking(true)?;
        Ok(Self::connected(socket, nonce))
    }
}

/// Runs once before any worker or guest code. Without the launcher's designation this
/// process is no ingress and every later right is absent.
/// # Safety
/// No other thread exists, and the launcher transferred both designated descriptors.
pub(crate) unsafe fn bootstrap() -> io::Result<()> {
    let Some(value) = std::env::var_os(INGRESS_ENV) else {
        return Ok(());
    };
    // SAFETY: the environment is read before any other thread starts.
    unsafe { std::env::remove_var(INGRESS_ENV) };
    // SAFETY: getppid has no failure.
    let parent = unsafe { libc::getppid() };
    if value.to_str() != Some(&format!("{parent}:{RIGHTS_FD}:{CONTROL_FD}")) {
        return Err(refusal());
    }
    let slot = crate::entry::take_inherited(RIGHTS_FD)?;
    let control = crate::entry::take_inherited(CONTROL_FD)?;
    let mut receiver = Receiver::verify(slot)?;
    if hirsel_rt_kernel::host::sys::socket_domain(control.as_raw_fd())? != libc::AF_UNIX
        || rights::option(&control, libc::SOL_SOCKET, libc::SO_TYPE)? != libc::SOCK_STREAM
    {
        return Err(refusal());
    }
    UnixStream::from(control.try_clone()?).set_nonblocking(true)?;
    receiver.control = Some(control);
    *RECEIVER.lock().unwrap() = Some(receiver);
    Ok(())
}

pub(crate) fn take_right(transfer: u64, role: u64) -> Option<OwnedFd> {
    RECEIVER.lock().unwrap().as_mut()?.take(transfer, role)
}

#[cfg(target_os = "linux")]
fn launcher_peer(socket: &UnixDatagram, parent: i32, uid: u32) -> io::Result<bool> {
    // SAFETY: getsockopt writes one ucred to the supplied buffer.
    unsafe {
        let mut peer: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of_val(&peer) as libc::socklen_t;
        if libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &mut len,
        ) < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(peer.pid == parent && peer.uid == uid)
    }
}

#[cfg(target_os = "macos")]
fn launcher_peer(socket: &UnixDatagram, parent: i32, uid: u32) -> io::Result<bool> {
    const SOL_LOCAL: i32 = 0;
    const LOCAL_PEERPID: i32 = 0x002;
    if rights::option(socket, SOL_LOCAL, LOCAL_PEERPID)? != parent {
        return Ok(false);
    }
    // XNU only records LOCAL_PEERCRED for stream socket pairs. Read the
    // kernel's effective UID of the connected peer PID while it is our parent.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&info) as i32;
    // SAFETY: proc_pidinfo writes at most size bytes into this output record.
    let filled = unsafe {
        libc::proc_pidinfo(
            parent,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    if filled != size {
        return Err(io::Error::other(
            "cannot verify Front launcher's effective UID",
        ));
    }
    // SAFETY: getppid reads the current parent. Reparenting fences a reused PID.
    Ok(
        info.pbi_pid == parent as u32
            && info.pbi_uid == uid
            && unsafe { libc::getppid() } == parent,
    )
}
