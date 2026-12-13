use super::{Plan, Point, Role, invalid};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::{Mutex, OnceLock};

const TEST_FIXTURE_FLAG: &str = "--hirsel-fault-test=";
static TEST_FIXTURE: OnceLock<Mutex<Option<Fixture>>> = OnceLock::new();

pub const FIXTURE_FLAG: &[u8] = b"--hirsel-fault-fixture=";

pub struct Fixture {
    socket: UnixStream,
    plan: Plan,
    operands: Vec<Vec<u8>>,
}

impl Fixture {
    pub fn receive(mut socket: UnixStream) -> io::Result<Self> {
        let plan = Plan::receive(&socket)?;
        if plan.point != Point::RuntimeStartup {
            return Err(invalid());
        }
        let mut count = [0];
        socket.read_exact(&mut count)?;
        if count[0] > 4 {
            return Err(invalid());
        }
        let mut operands = Vec::with_capacity(usize::from(count[0]));
        for _ in 0..count[0] {
            let mut size = [0];
            socket.read_exact(&mut size)?;
            if !(1..128).contains(&size[0]) {
                return Err(invalid());
            }
            let mut operand = vec![0; usize::from(size[0])];
            socket.read_exact(&mut operand)?;
            if operand.contains(&0) {
                return Err(invalid());
            }
            operands.push(operand);
        }
        if socket.read(&mut count)? != 0 {
            return Err(invalid());
        }
        Ok(Self {
            socket,
            plan,
            operands,
        })
    }

    pub fn admit(mut self) -> io::Result<Vec<Vec<u8>>> {
        self.socket.write_all(&[0, 1, Role::Runtime as u8])?;
        self.plan.send(&self.socket)?;
        Ok(self.operands)
    }
}

pub fn arm_test_fixture(args: &mut Vec<String>) -> io::Result<()> {
    let Some(fd) = args
        .first()
        .and_then(|arg| arg.strip_prefix(TEST_FIXTURE_FLAG))
    else {
        return Ok(());
    };
    if args.get(1).map(String::as_str) != Some("test") {
        return Err(invalid());
    }
    let fd = fd.parse().map_err(|_| invalid())?;
    // SAFETY: the private preamble transfers this inherited descriptor.
    let socket = unsafe { super::inherit(fd)? };
    let fixture = Fixture::receive(socket)?;
    TEST_FIXTURE
        .set(Mutex::new(Some(fixture)))
        .map_err(|_| invalid())?;
    args.remove(0);
    Ok(())
}

pub fn test_fixture_armed() -> bool {
    TEST_FIXTURE.get().is_some()
}

pub fn attach_test_fixture(command: &mut Command, floor: i32) -> io::Result<Option<TestReceipt>> {
    let Some(fixture) = TEST_FIXTURE.get() else {
        return Ok(None);
    };
    let fixture = fixture
        .lock()
        .map_err(|_| invalid())?
        .take()
        .ok_or_else(invalid)?;
    let (mut socket, peer) = UnixStream::pair()?;
    fixture.plan.send(&socket)?;
    socket.write_all(&[fixture.operands.len() as u8])?;
    for operand in &fixture.operands {
        socket.write_all(&[operand.len() as u8])?;
        socket.write_all(operand)?;
    }
    socket.shutdown(std::net::Shutdown::Write)?;
    // SAFETY: peer is pinned and fcntl returns a fresh descriptor outside the launch slots.
    let fd = unsafe { libc::fcntl(peer.as_raw_fd(), libc::F_DUPFD_CLOEXEC, floor) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: this scope owns the descriptor just allocated by fcntl.
    let peer = unsafe { OwnedFd::from_raw_fd(fd) };
    command.arg(format!("--hirsel-fault-fixture={fd}"));
    // SAFETY: the closure pins the private peer until spawn. fcntl is async-signal-safe.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(peer.as_raw_fd(), libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(Some(TestReceipt { fixture, socket }))
}

pub struct TestReceipt {
    fixture: Fixture,
    socket: UnixStream,
}

impl TestReceipt {
    pub fn verify(mut self) -> io::Result<()> {
        let mut receipt = [0; 3];
        self.socket.read_exact(&mut receipt)?;
        if receipt != [0, 1, Role::Runtime as u8]
            || Plan::receive(&self.socket)? != self.fixture.plan
        {
            return Err(invalid());
        }
        if self.socket.read(&mut receipt)? != 0 {
            return Err(invalid());
        }
        let _ = self.fixture.admit()?;
        Ok(())
    }
}
