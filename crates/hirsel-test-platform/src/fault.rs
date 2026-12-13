use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

pub mod disk;
mod durability;
#[path = "host/wire_fault.rs"]
mod wire;
pub use durability::{Barrier, Identity};
mod fixture;
pub use fixture::{
    FIXTURE_FLAG, Fixture, arm_test_fixture, attach_test_fixture, test_fixture_armed,
};
pub use wire::Wire;

const VERSION: [u8; 4] = *b"HFL1";
pub const CONTROLLER_FLAG: &str = "--hirsel-fault-controller";
pub const INSTALL_FD: RawFd = 17;
pub const INSTALL_FLAG: &str = "--hirsel-fault-install=";
pub const INSTALL_REPLY_LIMIT: usize = 44;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Point {
    InstallBeforeClaim = 1,
    InstallClosedBeforeReply = 2,
    DevStateBeforeRename = 3,
    ExtractBefore = 4,
    ExtractAfter = 5,
    PublishBefore = 6,
    PublishAfter = 7,
    CommitBefore = 8,
    CommitAfter = 9,
    PackageLock = 10,
    WireAccept = 11,
    WireOutcome = 12,
    ResolverLookup = 13,
    RuntimeStartup = 14,
}

impl Point {
    fn decode(tag: u8) -> io::Result<Self> {
        Ok(match tag {
            1 => Self::InstallBeforeClaim,
            2 => Self::InstallClosedBeforeReply,
            3 => Self::DevStateBeforeRename,
            4 => Self::ExtractBefore,
            5 => Self::ExtractAfter,
            6 => Self::PublishBefore,
            7 => Self::PublishAfter,
            8 => Self::CommitBefore,
            9 => Self::CommitAfter,
            10 => Self::PackageLock,
            11 => Self::WireAccept,
            12 => Self::WireOutcome,
            13 => Self::ResolverLookup,
            14 => Self::RuntimeStartup,
            _ => return Err(invalid()),
        })
    }

    pub fn role(self) -> Role {
        match self {
            Self::InstallBeforeClaim | Self::InstallClosedBeforeReply => Role::Installer,
            Self::DevStateBeforeRename => Role::Dev,
            Self::PackageLock => Role::PackageLock,
            Self::WireAccept | Self::WireOutcome => Role::Wire,
            Self::ResolverLookup => Role::Resolver,
            Self::RuntimeStartup => Role::Runtime,
            _ => Role::Distribution,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Role {
    Dev = 1,
    Installer = 2,
    Distribution = 3,
    PackageLock = 4,
    Wire = 5,
    Resolver = 6,
    Runtime = 7,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Action {
    Hold = 1,
    Exit = 2,
    Kill = 3,
    NoSpace = 4,
    CrossDevice = 5,
    Io = 6,
    Access = 7,
    Observe = 8,
    OmitFileSync = 9,
    OmitDirectorySync = 10,
    SmallSendBuffer = 11,
    BrokenPipe = 12,
    ResolveFixture = 13,
    ResolverOffline = 14,
    StartFixture = 15,
}

impl Action {
    fn decode(point: Point, tag: u8) -> io::Result<Self> {
        use Point::*;
        Ok(match (point, tag) {
            (InstallBeforeClaim | InstallClosedBeforeReply | DevStateBeforeRename, 1) => Self::Hold,
            (InstallBeforeClaim | InstallClosedBeforeReply, 2) => Self::Exit,
            (
                ExtractBefore | ExtractAfter | PublishBefore | PublishAfter | CommitBefore
                | CommitAfter,
                3,
            ) => Self::Kill,
            (ExtractBefore | PublishBefore | CommitBefore, 4) => Self::NoSpace,
            (ExtractBefore | PublishBefore | CommitBefore, 5) => Self::CrossDevice,
            (ExtractBefore | PublishBefore | CommitBefore, 6) => Self::Io,
            (ExtractBefore | PublishBefore | CommitBefore, 7) => Self::Access,
            (PackageLock, 8) => Self::Observe,
            (PackageLock, 9) => Self::OmitFileSync,
            (PackageLock, 10) => Self::OmitDirectorySync,
            (WireAccept, 11) => Self::SmallSendBuffer,
            (WireOutcome, 12) => Self::BrokenPipe,
            (ResolverLookup, 13) => Self::ResolveFixture,
            (ResolverLookup, 14) => Self::ResolverOffline,
            (RuntimeStartup, 15) => Self::StartFixture,
            _ => return Err(invalid()),
        })
    }

    pub fn apply(self) -> io::Result<()> {
        let errno = match self {
            Self::Hold
            | Self::Observe
            | Self::OmitFileSync
            | Self::OmitDirectorySync
            | Self::SmallSendBuffer
            | Self::ResolveFixture
            | Self::ResolverOffline
            | Self::StartFixture => {
                return Err(invalid());
            }
            Self::Exit => std::process::exit(121),
            Self::Kill => {
                // SAFETY: this is the current fault-law subject, which owns the process.
                unsafe { libc::raise(libc::SIGKILL) };
                std::process::exit(122);
            }
            Self::NoSpace => libc::ENOSPC,
            Self::CrossDevice => libc::EXDEV,
            Self::Io => libc::EIO,
            Self::Access => libc::EACCES,
            Self::BrokenPipe => libc::EPIPE,
        };
        Err(io::Error::from_raw_os_error(errno))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Plan {
    pub invocation: u64,
    pub point: Point,
    pub action: Action,
    pub occurrence: u16,
}

impl Plan {
    pub fn send(self, mut socket: &UnixStream) -> io::Result<()> {
        self.encode(&mut socket)
    }

    fn encode(self, out: &mut impl Write) -> io::Result<()> {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&VERSION);
        bytes[4..12].copy_from_slice(&self.invocation.to_le_bytes());
        bytes[12] = self.point as u8;
        bytes[13] = self.action as u8;
        bytes[14..16].copy_from_slice(&self.occurrence.to_le_bytes());
        Self::decode(bytes)?;
        out.write_all(&bytes)
    }

    pub fn receive(mut socket: &UnixStream) -> io::Result<Self> {
        let mut bytes = [0; 16];
        socket.read_exact(&mut bytes)?;
        Self::decode(bytes)
    }

    fn decode(bytes: [u8; 16]) -> io::Result<Self> {
        let [
            v0,
            v1,
            v2,
            v3,
            i0,
            i1,
            i2,
            i3,
            i4,
            i5,
            i6,
            i7,
            point,
            action,
            n0,
            n1,
        ] = bytes;
        let invocation = u64::from_le_bytes([i0, i1, i2, i3, i4, i5, i6, i7]);
        let occurrence = u16::from_le_bytes([n0, n1]);
        if [v0, v1, v2, v3] != VERSION || invocation == 0 || !(1..=16).contains(&occurrence) {
            return Err(invalid());
        }
        let point = Point::decode(point)?;
        if matches!(
            point,
            Point::PackageLock | Point::WireAccept | Point::ResolverLookup | Point::RuntimeStartup
        ) && occurrence != 1
        {
            return Err(invalid());
        }
        Ok(Self {
            invocation,
            point,
            action: Action::decode(point, action)?,
            occurrence,
        })
    }
}

/// Adopt a descriptor designated by the caller before any subordinate launch.
///
/// # Safety
/// The descriptor must come from this process's inherited descriptor table.
/// No other owner may adopt it or access it concurrently.
pub unsafe fn inherit(fd: RawFd) -> io::Result<UnixStream> {
    if fd < 3 {
        return Err(invalid());
    }
    // SAFETY: the caller designates an inherited, unowned descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor exists and is transferred by the caller.
    let socket = unsafe { UnixStream::from_raw_fd(fd) };
    if !socket.peer_addr()?.is_unnamed() || !socket.local_addr()?.is_unnamed() {
        return Err(invalid());
    }
    // SAFETY: the socket now owns this descriptor.
    if unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(socket)
}

pub struct Armed {
    socket: UnixStream,
    plan: Plan,
    seen: u16,
}

pub struct Controller {
    socket: UnixStream,
    plan: Plan,
}

impl Controller {
    pub fn spawn(
        plan: Plan,
        timeout: Duration,
        command: impl FnOnce(RawFd) -> Command,
    ) -> io::Result<(Self, std::process::Child)> {
        let (socket, peer) = UnixStream::pair()?;
        socket.set_read_timeout(Some(timeout))?;
        socket.set_write_timeout(Some(timeout))?;
        plan.send(&socket)?;
        let destination = peer.as_raw_fd();
        let child = Self::spawn_peer(peer, destination, command)?;
        Ok((Self { socket, plan }, child))
    }

    pub fn probe_release_installer(
        plan: Plan,
        scope: InstallScope,
        timeout: Duration,
        command: Command,
    ) -> io::Result<(Self, std::process::Child)> {
        let (mut socket, peer) = UnixStream::pair()?;
        socket.set_read_timeout(Some(timeout))?;
        socket.set_write_timeout(Some(timeout))?;
        scope.delegate(plan, &mut socket)?;
        let child = Self::spawn_peer(peer, INSTALL_FD, |_| command)?;
        Ok((Self { socket, plan }, child))
    }

    fn spawn_peer(
        peer: UnixStream,
        destination: RawFd,
        command: impl FnOnce(RawFd) -> Command,
    ) -> io::Result<std::process::Child> {
        let fd = peer.as_raw_fd();
        let mut command = command(destination);
        // SAFETY: the child owns the forked copy. fcntl is safe between fork and exec.
        unsafe {
            command.pre_exec(move || {
                if fd != destination && libc::dup2(fd, destination) < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::fcntl(destination, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        command.spawn()
    }

    pub fn receipt(&self) -> io::Result<Option<InstallScope>> {
        self.acknowledge()?;
        self.reached()
    }

    pub fn acknowledge(&self) -> io::Result<()> {
        let mut byte = [0; 1];
        (&self.socket).read_exact(&mut byte)?;
        if byte != [0] {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn reached(&self) -> io::Result<Option<InstallScope>> {
        let mut bytes = [0; 2];
        (&self.socket).read_exact(&mut bytes)?;
        let role = self.plan.point.role();
        if bytes != [1, role as u8] || Plan::receive(&self.socket)? != self.plan {
            return Err(invalid());
        }
        (role == Role::Installer)
            .then(|| InstallScope::receive(&self.socket))
            .transpose()
    }

    pub fn finished(&self) -> io::Result<()> {
        match (&self.socket).read(&mut [0])? {
            0 => Ok(()),
            _ => Err(invalid()),
        }
    }

    pub fn refused(&self) -> io::Result<()> {
        match (&self.socket).read(&mut [0]) {
            Ok(0) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => Ok(()),
            Err(error) => Err(error),
            Ok(_) => Err(invalid()),
        }
    }
}

impl Armed {
    pub fn receive(socket: UnixStream, allow: impl FnOnce(Role) -> bool) -> io::Result<Self> {
        let plan = Plan::receive(&socket)?;
        if !allow(plan.point.role()) {
            return Err(invalid());
        }
        (&socket).write_all(&[0])?;
        Ok(Self {
            socket,
            plan,
            seen: 0,
        })
    }

    pub fn hit(&mut self, point: Point) -> io::Result<()> {
        if point != self.plan.point || self.seen >= self.plan.occurrence {
            return Ok(());
        }
        self.seen += 1;
        if self.seen != self.plan.occurrence {
            return Ok(());
        }
        (&self.socket).write_all(&[1, point.role() as u8])?;
        self.plan.send(&self.socket)?;
        if self.plan.action == Action::Hold {
            let _ = (&self.socket).read_exact(&mut [0]);
            std::process::exit(122);
        }
        self.plan.action.apply()
    }

    pub(crate) fn require_controller(&self) -> io::Result<()> {
        let mut peer = self.socket.try_clone()?;
        peer.set_read_timeout(None)?;
        std::thread::Builder::new()
            .name("hirsel-fault-controller".into())
            .spawn(move || {
                // Both subjects have a fixed launch plan. Any new message,
                // read failure or EOF means controller custody is lost.
                let _ = peer.read_exact(&mut [0]);
                std::process::exit(122);
            })?;
        Ok(())
    }

    pub(crate) fn report(&self, detail: &[u8]) -> io::Result<()> {
        let mut bytes = [0; 39];
        let mut out = bytes.as_mut_slice();
        out.write_all(&[1, self.plan.point.role() as u8])?;
        self.plan.encode(&mut out)?;
        out.write_all(detail)?;
        (&self.socket).write_all(&bytes[..18 + detail.len()])
    }

    pub fn plan(&self) -> Plan {
        self.plan
    }

    pub fn install_pair(&self, scope: InstallScope) -> io::Result<(UnixStream, UnixStream)> {
        let (mut supervisor, installer) = UnixStream::pair()?;
        let wait = Some(std::time::Duration::from_secs(300));
        supervisor.set_read_timeout(wait)?;
        supervisor.set_write_timeout(wait)?;
        scope.delegate(self.plan, &mut supervisor)?;
        Ok((supervisor, installer))
    }

    pub fn supervise_install(
        &mut self,
        mut socket: UnixStream,
        scope: InstallScope,
        matches_reply: impl Fn(&[u8]) -> io::Result<bool>,
    ) -> io::Result<()> {
        let mut hello = [0; 8];
        socket.read_exact(&mut hello)?;
        if u64::from_le_bytes(hello) != self.plan.invocation {
            return Err(invalid());
        }
        let plan = self.plan;
        let mut candidate = [0; INSTALL_REPLY_LIMIT];
        while self.seen < plan.occurrence {
            let mut prefix = [0; 2];
            socket.read_exact(&mut prefix)?;
            if prefix[0] != plan.point as u8 {
                return Err(invalid());
            }
            let payload = candidate
                .get_mut(..usize::from(prefix[1]))
                .ok_or_else(invalid)?;
            socket.read_exact(payload)?;
            let matched = match plan.point {
                Point::InstallBeforeClaim if payload.is_empty() => true,
                Point::InstallClosedBeforeReply => matches_reply(payload)?,
                _ => return Err(invalid()),
            };
            self.seen += u16::from(matched);
            if self.seen == plan.occurrence {
                (&self.socket).write_all(&[1, Role::Installer as u8])?;
                plan.send(&self.socket)?;
                (&self.socket).write_all(&scope.encode())?;
                if plan.action == Action::Hold {
                    // This peer remains in the dev supervisor. The stopped child
                    // exits on EOF when the supervisor or the harness goes away.
                    let _ = (&self.socket).read_exact(&mut [0]);
                    return Ok(());
                }
                return socket.write_all(&[plan.action as u8]);
            }
            socket.write_all(&[0])?;
        }
        Err(invalid())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstallScope {
    pub image: [u8; 32],
    pub store: (u64, u64),
    pub attempt: u64,
}

impl InstallScope {
    fn delegate(self, plan: Plan, socket: &mut UnixStream) -> io::Result<()> {
        if plan.point.role() != Role::Installer || plan.invocation == 0 || self.attempt == 0 {
            return Err(invalid());
        }
        socket.write_all(&[plan.point as u8])?;
        socket.write_all(&plan.invocation.to_le_bytes())?;
        socket.write_all(&self.encode())
    }

    fn encode(self) -> [u8; 56] {
        let mut bytes = [0; 56];
        bytes[..32].copy_from_slice(&self.image);
        bytes[32..40].copy_from_slice(&self.store.0.to_le_bytes());
        bytes[40..48].copy_from_slice(&self.store.1.to_le_bytes());
        bytes[48..].copy_from_slice(&self.attempt.to_le_bytes());
        bytes
    }

    pub fn receive(mut stream: &UnixStream) -> io::Result<Self> {
        let mut image = [0; 32];
        stream.read_exact(&mut image)?;
        let hi = read_u64(stream)?;
        let lo = read_u64(stream)?;
        let attempt = read_u64(stream)?;
        Ok(Self {
            image,
            store: (hi, lo),
            attempt,
        })
    }
}

pub struct Installer {
    socket: UnixStream,
    point: Point,
}

impl Installer {
    pub fn receive(mut socket: UnixStream, expected: InstallScope) -> io::Result<Self> {
        let wait = Some(std::time::Duration::from_secs(300));
        socket.set_read_timeout(wait)?;
        socket.set_write_timeout(wait)?;
        let mut tag = [0];
        socket.read_exact(&mut tag)?;
        let point = Point::decode(tag[0])?;
        let invocation = read_u64(&socket)?;
        let scope = InstallScope::receive(&socket)?;
        if point.role() != Role::Installer
            || scope != expected
            || invocation == 0
            || scope.attempt == 0
        {
            return Err(invalid());
        }
        socket.write_all(&invocation.to_le_bytes())?;
        Ok(Self { socket, point })
    }

    pub fn report(&self, point: Point, payload: &[u8]) -> io::Result<()> {
        if point != self.point || payload.len() > INSTALL_REPLY_LIMIT {
            return Ok(());
        }
        let mut socket = &self.socket;
        let mut decision = [0];
        let answer = socket
            .write_all(&[point as u8, payload.len() as u8])
            .and_then(|()| socket.write_all(payload))
            .and_then(|()| socket.read_exact(&mut decision));
        if answer.is_err() {
            std::process::exit(122);
        }
        if decision[0] == 0 {
            return Ok(());
        }
        Action::decode(point, decision[0])?.apply()
    }
}

fn read_u64(mut stream: &UnixStream) -> io::Result<u64> {
    let mut bytes = [0; 8];
    stream.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid fault-law message")
}
