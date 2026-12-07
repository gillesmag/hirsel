#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "unit-check rig: a failed step fails the check"
)]
use super::*;
use hirsel_rt_kernel::Joined;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc;

pub fn check_transport() {
    let (ours, peer) = wire::pair().unwrap();
    // Saturate the real stream without blocking this test. Only the transport
    // thread may wait for the other end to start reading.
    // Darwin's MSG_DONTWAIT can still wait for buffer space on a blocking socket.
    let mut ours = UnixStream::from(ours);
    ours.set_nonblocking(true).unwrap();
    let bytes = [0u8; 4096];
    let mut filled = 0;
    loop {
        match ours.write(&bytes) {
            Ok(n) => filled += n,
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                break;
            }
        }
    }
    ours.set_nonblocking(false).unwrap();
    let shared = Arc::new(Shared {
        socket: ours.into(),
        state: Mutex::default(),
        replied: Condvar::new(),
    });
    let writer = {
        let shared = shared.clone();
        thread::spawn(move || write_controls(&shared))
    };
    let reader = {
        let shared = shared.clone();
        thread::spawn(move || {
            read(
                &shared,
                Inbox::new(shared.socket.as_raw_fd()),
                &AtomicBool::new(true),
                None,
            )
        })
    };
    let mut children = Vec::new();
    for id in 1..=64 {
        let entry = Entry {
            ended: (id % 2 == 0).then_some(Ok(Termination::Exited(23))),
            ..Entry::default()
        };
        children.push(Proc {
            shared: shared.clone(),
            id,
            released: entry.released.clone(),
            writer: writer.thread().clone(),
            termination: None,
        });
        shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .procs
            .insert(id, entry);
    }
    let mut proc = children.pop().unwrap();
    let (progress, ready) = mpsc::channel();
    let caller = thread::spawn(move || {
        drop(children);
        progress.send(()).unwrap();
    });
    ready
        .recv_timeout(Duration::from_secs(3))
        .expect("finalizer blocked on a full helper socket");
    caller.joined();
    assert_eq!(
        proc.wait_or_park(None).unwrap(),
        Some(Termination::Exited(23))
    );
    assert!(!proc.signal(Signal::Term, || true).unwrap());
    let control = thread::spawn(move || {
        assert_eq!(
            proc.signal(Signal::Term, || false)
                .unwrap_err()
                .raw_os_error(),
            Some(libc::EPERM)
        );
        assert_eq!(
            proc.signal(Signal::Kill, || false)
                .unwrap_err()
                .raw_os_error(),
            Some(libc::EIO)
        );
    });
    let mut peer = UnixStream::from(peer);
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    peer.read_exact(&mut vec![0; filled]).unwrap();
    let fd = peer.as_raw_fd();
    let mut inbox = Inbox::new(fd);
    let mut released = Vec::new();
    for _ in 1..64 {
        let (tag, fields) = inbox.next().unwrap().unwrap();
        assert_eq!(tag, wire::RELEASE);
        released.push(Fields(&fields).u64().unwrap());
    }
    released.sort_unstable();
    assert_eq!(released, (1..64).collect::<Vec<_>>());
    assert_eq!(
        shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .procs
            .len(),
        1
    );
    for signal in [Signal::Term, Signal::Kill] {
        let (tag, fields) = inbox.next().unwrap().unwrap();
        let mut fields = Fields(&fields);
        assert_eq!(
            (tag, fields.u64().unwrap(), fields.u8().unwrap()),
            (wire::SIGNAL, 64, super::super::signal_code(signal))
        );
        if matches!(signal, Signal::Term) {
            Frame::new(wire::SIGNAL_RESULT)
                .u64(64)
                .u64(libc::EPERM as u64)
                .send(fd, &[])
                .unwrap();
        }
    }
    // Disconnect after reading KILL but before its acknowledgement.
    drop(peer);
    reader.joined();
    control.joined();
    writer.thread().unpark();
    writer.joined();
}

/// The embedder dies with the spawn reply unread or after the helper reports
/// exit. Only the worker holds the witness connection after its leader exits.
pub fn abandoned_launch(
    cwd: &std::path::Path,
    image: &std::path::Path,
    observe: bool,
    test: &str,
) -> ! {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let (ours, theirs) = wire::pair().unwrap();
    let socket = theirs.as_raw_fd();
    #[expect(
        clippy::disallowed_methods,
        reason = "a test re-runs its own binary as the child under test"
    )]
    let mut helper = Command::new(std::env::current_exe().unwrap());
    helper
        .args(["--exact", test, "--nocapture"])
        .env("HIRSEL_CUSTODY_TEST_ROLE", "helper")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    unsafe {
        helper.pre_exec(move || {
            if libc::dup2(socket, super::super::spawn::SOCKET_FD) < 0
                || libc::fcntl(super::super::spawn::SOCKET_FD, libc::F_SETFD, 0) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let _helper = helper.spawn().unwrap();
    drop(theirs);
    let fd = ours.as_raw_fd();
    receive_timeout(&ours, Some(Duration::from_secs(3))).unwrap();
    let mut inbox = Inbox::new(fd);
    verdict(&mut inbox).unwrap();
    let dir = std::fs::File::open(cwd).unwrap();
    Frame::new(wire::SPAWN)
        .u64(1)
        .u8(0)
        .u64(0)
        .u64(0)
        .u8(0)
        .bytes(image.as_os_str().as_encoded_bytes())
        .u64(2)
        .bytes(b"worker")
        .bytes(b"witness")
        .u64(0)
        .send(fd, &[dir.as_raw_fd()])
        .unwrap();
    if observe {
        let (tag, fields) = inbox.next().unwrap().unwrap();
        assert_eq!(tag, wire::SPAWNED);
        assert_eq!(Fields(&fields).u64().unwrap(), 1);
        let (tag, fields) = inbox.next().unwrap().unwrap();
        assert_eq!(tag, wire::EXITED);
        let mut fields = Fields(&fields);
        assert_eq!(
            (
                fields.u64().unwrap(),
                fields.u8().unwrap(),
                fields.u8().unwrap()
            ),
            (1, 0, 23)
        );
    }
    let mut permit = [0];
    io::stdin().read_exact(&mut permit).unwrap();
    // Exit without shutdown or Rust destructors. The surviving helper alone
    // owns release and reap for the already-running group.
    unsafe { libc::_exit(24) }
}
