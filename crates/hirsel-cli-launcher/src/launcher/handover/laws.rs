use super::*;
use hirsel_core_ids::launch::HANDOVER_FD;
use hirsel_core_net::{GrantRule, tcp_options::*};
use hirsel_rt_host::host::handover::{Client, Decision, Error, Staged};
use hirsel_rt_reactor::{SharedDetached, SharedTaken, Sockets, TcpSocketState};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::{
    fd::{AsRawFd, FromRawFd},
    unix::{net::UnixStream, process::CommandExt},
};
use std::process::{Child, Stdio};
use std::sync::Arc;

const ID: u64 = 19;
const ROLE: &str = "HIRSEL_TEST_HANDOVER_ROLE";
fn limit() -> impl FnMut() -> io::Result<()> {
    Channel::deadline(Instant::now() + Duration::from_secs(8))
}
fn turn(s: &mut Sockets) {
    let p = s.poller().unwrap();
    if let Some(events) = p.poll(Some(1_000_000)).unwrap() {
        s.dispatch_polled(events, |_| {});
    }
}

fn detached(s: &mut Sockets, key: u64) -> Vec<u8> {
    let set = s.shared_open();
    let (r, w) = s.split(key);
    s.shared_add(set, r, 7).unwrap();
    s.shared_lend(set, w, 7).unwrap();
    assert!(s.handover(key, true).is_err());
    let mut check = limit();
    let mut first = [0];
    loop {
        check().unwrap();
        match s.shared_take(set, &mut first) {
            SharedTaken::Bytes { key: 7, len: 1 } => break,
            SharedTaken::Empty => turn(s),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(first, *b"A");
    let mut residual = b"state:".to_vec();
    if !s.shared_detach_reader_begin(r) {
        while !s.shared_detach_reader_ready(r) {
            check().unwrap();
            turn(s);
        }
    }
    assert_eq!(
        s.shared_detach_reader_finish(r, &mut residual).0,
        SharedDetached::Live
    );
    assert!(s.shared_detach_writer(w));
    s.rejoin(key);
    residual
}

fn old(role: &str, mut control: UnixStream, wire: UnixStream) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    control.write_all(&port.to_le_bytes()).unwrap();
    let (sock, _) = l.accept().unwrap();
    sock.set_nonblocking(true).unwrap();
    sock.set_nodelay(true).unwrap();
    let mut s = Sockets::default();
    let mut options = TcpOptions::defaults();
    if role == "stamp" {
        crate::host::enable_software_rx_stamps(&sock);
        options.stamps = Some(TimestampConfig {
            domain: TimestampDomain::Software,
            mask: TimestampMask {
                rx: true,
                ..Default::default()
            },
        });
    }
    let key = s.insert(sock.into()).unwrap();
    s.set_tcp_state(key, TcpSocketState::new(options, None));
    let state = detached(&mut s, key);
    let (fd, options, abandoned) = s.handover(key, true).unwrap();
    let mut items = vec![
        Staged {
            fd,
            meta: HandoverSocketMeta {
                origin: Origin::Accepted(port),
                options,
                abandoned,
            },
            state,
        },
        Staged {
            fd: Arc::new(l.into()),
            meta: HandoverSocketMeta {
                origin: Origin::Listener(port),
                options: TcpOptions {
                    nodelay: false,
                    ..Default::default()
                },
                abandoned: false,
            },
            state: b"listener".to_vec(),
        },
    ];
    if role == "forged" {
        items[0].meta.options.nodelay = false;
    }
    if role == "death" {
        let mut wire = Channel::new(wire).unwrap();
        wire.send(
            &ChildHello {
                wire_version: 1,
                tcp_option_layout_version: 1,
                fd_headroom: 32,
            },
            None,
            limit(),
        )
        .unwrap();
        assert!(matches!(
            wire.receive(limit()).unwrap().0,
            HandoverRequest { id: ID, .. }
        ));
        wire.send(
            &OfferBegin {
                id: ID,
                count: 2,
                total_state_bytes: items.iter().map(|i| i.state.len() as u64).sum(),
            },
            None,
            limit(),
        )
        .unwrap();
        assert_eq!(wire.receive(limit()).unwrap().0, OfferGo { id: ID });
        for (i, item) in items.into_iter().enumerate() {
            wire.send(
                &OfferItem {
                    id: ID,
                    seq: i as u32,
                    meta: item.meta,
                    state: item.state,
                },
                Some(item.fd.as_fd()),
                limit(),
            )
            .unwrap();
        }
        wire.send(&OfferEnd { id: ID }, None, limit()).unwrap();
        std::process::exit(42);
    }
    let mut c = Client::connect(wire, false).unwrap();
    assert!(c.claim(&[], None, false, limit()).unwrap().is_none());
    let request = c.wait_request(limit()).unwrap();
    assert_eq!(request.id, ID);
    assert_eq!(c.begin(ID + 1), Err(Error::StaleRequest));
    c.begin(ID).unwrap();
    let rollback = items[0].fd.clone();
    let state = items[0].state.clone();
    let mut deadline = limit();
    let check = || {
        if role == "timeout" {
            return Err(io::ErrorKind::TimedOut.into());
        }
        deadline()
    };
    match c.commit(ID, items, check).unwrap() {
        Decision::Committed => {
            if role == "hang" {
                std::thread::park();
            }
            drop(s);
            if role == "foreign" {
                c.fenced(ID).unwrap();
                std::thread::park();
            }
            drop(rollback);
            c.fenced(ID).unwrap();
            if role == "linger" {
                std::thread::park();
            }
        }
        Decision::Rollback(reason, _) => {
            control.write_all(&[reason]).unwrap();
            let mut socket = TcpStream::from(rollback.try_clone().unwrap());
            socket.set_nonblocking(false).unwrap();
            let mut data = state;
            socket.read_to_end(&mut data).unwrap();
            assert_eq!(data, b"state:BCDEF");
            socket.write_all(b"old").unwrap();
        }
    }
}

fn successor(role: &str, mut control: UnixStream, wire: UnixStream) {
    if role == "skew" || role == "full" {
        let wire = Channel::new(wire).unwrap();
        wire.send(
            &ChildHello {
                wire_version: 1,
                tcp_option_layout_version: if role == "skew" { 2 } else { 1 },
                fd_headroom: 0,
            },
            None,
            limit(),
        )
        .unwrap();
        wire.send(&ClaimStart { fd_headroom: 0 }, None, limit())
            .unwrap();
        std::thread::park();
        return;
    }
    let lose_activation = (role == "lost").then(|| wire.try_clone().unwrap());
    let mut c = Client::connect(wire, true).unwrap();
    let rule = if role == "deny" {
        "Listen 127.0.0.2/32 0-65535"
    } else {
        "Listen 127.0.0.1/32 0-65535"
    };
    let grants = [GrantRule::parse(rule).unwrap()];
    if role == "record" {
        hirsel_rt_host::host::handover::launch_recording();
        assert!(c.claim(&grants, None, false, limit()).unwrap().is_none());
        assert!(matches!(
            c.claim(&grants, None, false, limit()),
            Err(Error::AlreadyClaimed)
        ));
        assert_eq!(c.begin(ID), Err(Error::RecordingUnsupported));
        return;
    }
    let claim = c.claim(&grants, None, role == "clock", limit());
    if let Err(e) = claim {
        assert_eq!(e, Error::Denied);
        return;
    }
    let (id, mut entries) = claim.unwrap().unwrap();
    assert_eq!(id, ID);
    assert_eq!(entries.len(), 2);
    if let Some(stream) = lose_activation {
        stream.shutdown(Shutdown::Read).unwrap();
        assert!(c.prepared(id, limit()).is_err());
        return;
    }
    if role == "cancel" {
        assert_eq!(
            c.prepared(id, || Err(io::ErrorKind::Interrupted.into())),
            Err(Error::Aborted)
        );
        return;
    }
    if role == "crash" {
        std::process::exit(43);
    }
    if role == "reset" {
        control.write_all(b"R").unwrap();
        control.read_exact(&mut [0]).unwrap();
    }
    let mut checks = 0;
    c.prepared(id, || {
        checks += 1;
        assert_eq!(checks, 1);
        Ok(())
    })
    .unwrap();
    assert!(matches!(
        c.claim(&grants, None, false, limit()),
        Err(Error::AlreadyClaimed)
    ));
    if role == "relay" {
        let request = c.wait_request(limit()).unwrap();
        c.begin(request.id).unwrap();
        let items = entries
            .into_iter()
            .map(|e| Staged {
                fd: Arc::new(e.fd),
                meta: e.meta,
                state: e.state,
            })
            .collect();
        assert!(matches!(
            c.commit(request.id, items, limit()).unwrap(),
            Decision::Committed
        ));
        c.fenced(request.id).unwrap();
        return;
    }
    if role == "quiet" {
        control.read_exact(&mut [0]).unwrap();
    }
    let listener = entries.pop().unwrap();
    assert_eq!(listener.state, b"listener");
    let l = TcpListener::from(listener.fd);
    l.set_nonblocking(false).unwrap();
    let stream = entries.pop().unwrap();
    assert_eq!(stream.tcp.options.stamps.is_some(), role == "clock");
    assert!(stream.tcp.charge.is_some());
    let mut data = stream.state;
    let mut s = Sockets::default();
    let key = s.insert(stream.fd).unwrap();
    s.set_tcp_state(key, stream.tcp);
    let set = s.shared_open();
    let (r, _) = s.split(key);
    s.shared_add(set, r, 8).unwrap();
    let mut buf = [0; 64];
    let mut check = limit();
    loop {
        check().unwrap();
        match s.shared_take(set, &mut buf) {
            SharedTaken::Empty => turn(&mut s),
            SharedTaken::Bytes { key: 8, len } => data.extend_from_slice(&buf[..len]),
            SharedTaken::Ended { key: 8 } if role != "reset" => break,
            SharedTaken::Failed {
                key: 8,
                errno: libc::ECONNRESET,
            } if role == "reset" => break,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(data, b"state:BCDEF");
    l.accept().unwrap().0.write_all(b"new").unwrap();
}

#[test]
fn participant() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    // SAFETY: this test runs alone after exec with these two owned streams.
    let (control, wire) = unsafe {
        (
            UnixStream::from_raw_fd(0),
            UnixStream::from_raw_fd(HANDOVER_FD),
        )
    };
    if let Some(role) = role.strip_prefix("old-") {
        old(role, control, wire);
    } else {
        successor(&role, control, wire);
    }
}

struct Process {
    child: Child,
    control: UnixStream,
    hard: bool,
    post_commit: bool,
    grace: Duration,
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

impl Custody for Process {
    fn reap(&mut self, grace: Duration, terminate: bool) -> io::Result<()> {
        self.post_commit = terminate;
        self.grace = grace;
        let end = Instant::now() + grace;
        while self.child.try_wait()?.is_none() {
            if Instant::now() >= end {
                self.hard = true;
                self.child.kill()?;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.child.wait()?;
        Ok(())
    }
}

fn spawn(role: &str) -> (Endpoint, Process) {
    let (parent, wire) = UnixStream::pair().unwrap();
    let (control, report) = UnixStream::pair().unwrap();
    control
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut command = hirsel_test_platform::process::command();
    command
        .env(ROLE, role)
        .args([
            "--exact",
            "launcher::handover::laws::participant",
            "--nocapture",
        ])
        .stdin(Stdio::from(OwnedFd::from(report)))
        .stdout(Stdio::null());
    let fd = wire.as_raw_fd();
    // SAFETY: only async-signal-safe descriptor operations in the forked child.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(fd, HANDOVER_FD) < 0 || libc::fcntl(HANDOVER_FD, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn().unwrap();
    (
        Endpoint {
            wire: Channel::new(parent).unwrap(),
            claimant: !role.starts_with("old-"),
            foreign: role == "old-foreign",
            hello: false,
        },
        Process {
            child,
            control,
            hard: false,
            post_commit: false,
            grace: Duration::ZERO,
        },
    )
}

fn serving(role: &str) -> (Endpoint, Process, TcpStream) {
    let (mut endpoint, mut process) = spawn(&format!("old-{role}"));
    let mut port = [0; 2];
    process.control.read_exact(&mut port).unwrap();
    let mut peer = TcpStream::connect(("127.0.0.1", u16::from_le_bytes(port))).unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    peer.write_all(b"ABC").unwrap();
    endpoint
        .compatible(Instant::now() + Duration::from_secs(8))
        .unwrap();
    (endpoint, process, peer)
}

fn queued(peer: &mut TcpStream, fin: bool) -> TcpStream {
    let queue = TcpStream::connect(peer.peer_addr().unwrap()).unwrap();
    queue
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    peer.write_all(b"DEF").unwrap();
    if fin {
        peer.shutdown(Shutdown::Write).unwrap();
    }
    queue
}

fn verify(mut socket: TcpStream, expected: &[u8; 3], process: &mut Process) {
    let mut bytes = [0; 3];
    socket.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, expected);
    assert!(process.child.wait().unwrap().success());
}
fn group() -> Group {
    Group {
        name: "tcp".into(),
        incarnation: 1,
    }
}

#[test]
fn warm_shared_stream_listener_fence_and_bounded_exit() {
    for role in ["normal", "death", "foreign", "hang", "linger"] {
        let mut settings = crate::launch_settings::Assignments::default();
        settings
            .insert("host.handover.old_exit_timeout_ms=200")
            .unwrap();
        let policy = crate::launch_settings::HostPolicy::resolve(&mut settings, None).unwrap();
        settings.finish().unwrap();
        let broker = HandoverBroker {
            limits: policy.handover,
            ..Default::default()
        };
        let (mut old, mut a, mut peer) = serving(role);
        let (mut new, mut b) = spawn("new");
        let queue = queued(&mut peer, true);
        assert_eq!(
            broker.warm(ID, &mut old, &mut a, &mut new, &mut b),
            Outcome::Decided(HandoverDecision::Activated(2), Cleanup::Pending)
        );
        let status = a.child.try_wait().unwrap().unwrap();
        if role == "death" {
            assert_eq!(status.code(), Some(42));
            atomic_exit(status.code().unwrap());
        }
        assert_eq!(a.post_commit, matches!(role, "normal" | "linger"));
        if a.post_commit {
            assert_eq!(a.grace, Duration::from_millis(200));
        }
        assert_eq!(a.hard, matches!(role, "hang" | "foreign" | "linger"));
        verify(queue, b"new", &mut b);
    }
}

#[test]
fn an_activated_claimant_exports_only_after_its_own_wait_request() {
    for relay in [false, true] {
        let broker = HandoverBroker::default();
        let (mut a_end, mut a, mut peer) = serving("normal");
        let (mut b_end, mut b) = spawn(if relay { "relay" } else { "quiet" });
        assert_eq!(
            broker.warm(ID, &mut a_end, &mut a, &mut b_end, &mut b),
            Outcome::Decided(HandoverDecision::Activated(2), Cleanup::Pending)
        );
        if relay {
            b_end
                .compatible(Instant::now() + Duration::from_secs(8))
                .unwrap();
        }
        let (mut c_end, mut c) = spawn("new");
        let started = Instant::now();
        let outcome = broker.warm(ID, &mut b_end, &mut b, &mut c_end, &mut c);
        let elapsed = started.elapsed();
        let queue = queued(&mut peer, true);
        if relay {
            assert_eq!(
                outcome,
                Outcome::Decided(HandoverDecision::Activated(2), Cleanup::Pending)
            );
            verify(queue, b"new", &mut c);
        } else {
            assert_eq!(outcome, Outcome::BeforeCommit(Refused::Failed));
            assert!(elapsed < Duration::from_millis(OFFER_MS), "{elapsed:?}");
            assert!(c.child.try_wait().unwrap().is_some());
            b.control.write_all(&[1]).unwrap();
            verify(queue, b"new", &mut b);
        }
    }
}

#[test]
fn skew_never_quiesces_and_preparation_failure_resumes_old() {
    for (role, new_role, reason) in [
        ("normal", "deny", 1),
        ("forged", "new", 1),
        ("normal", "crash", 0),
        ("normal", "cancel", 0),
        ("timeout", "new", 4),
        ("normal", "full", 3),
    ] {
        let broker = HandoverBroker::default();
        let (mut old, mut a, mut peer) = serving(role);
        let (mut skew, mut bad) = spawn("skew");
        assert!(matches!(
            broker.warm(ID + 1, &mut old, &mut a, &mut skew, &mut bad),
            Outcome::BeforeCommit(Refused::VersionMismatch)
        ));
        let (mut new, mut b) = spawn(new_role);
        assert!(matches!(
            broker.warm(ID, &mut old, &mut a, &mut new, &mut b),
            Outcome::BeforeCommit(_)
        ));
        assert!(b.child.try_wait().unwrap().is_some());
        let mut code = [255];
        a.control.read_exact(&mut code).unwrap();
        assert_eq!(code, [reason]);
        peer.write_all(b"DEF").unwrap();
        peer.shutdown(Shutdown::Write).unwrap();
        verify(peer, b"old", &mut a);
    }
}

#[test]
fn escrow_accept_queue_fin_reset_and_reopen() {
    for role in ["new", "reset", "clock"] {
        if role == "clock" && !crate::host::TCP_RX_STAMPS {
            continue;
        }
        let mut broker = HandoverBroker::default();
        let (mut old, mut a, mut peer) = serving(if role == "clock" { "stamp" } else { "normal" });
        assert!(matches!(
            broker.export(group(), ID, (1, 2), &mut old, &mut a),
            Outcome::BeforeCommit(Refused::VersionMismatch)
        ));
        assert_eq!(
            broker.export(group(), ID, VERSION, &mut old, &mut a),
            Outcome::Decided(HandoverDecision::Held(2), Cleanup::Pending)
        );
        assert!(a.child.wait().unwrap().success());
        let queue = queued(&mut peer, role != "reset");
        let (mut reject, mut rejected) = spawn(if role == "clock" { "new" } else { "deny" });
        let refusal = broker.claim(&group(), ID, &mut reject, &mut rejected);
        assert_eq!(refusal, Claim::Retained(Refused::Rejected("Denied".into())));
        assert_eq!(
            ChildSupervisor::claim_event(child(), ID, refusal),
            Event::HandoverClaimRetained(child(), ID, Refused::Rejected("Denied".into()))
        );
        assert!(broker.next_expiry().is_some());
        let (mut new, mut b) = spawn(role);
        let mut control = b.control.try_clone().unwrap();
        std::thread::scope(|scope| {
            if role == "reset" {
                scope.spawn(move || {
                    control.read_exact(&mut [0]).unwrap();
                    let linger = libc::linger {
                        l_onoff: 1,
                        l_linger: 0,
                    };
                    // SAFETY: the live endpoint and linger argument span the call.
                    assert_eq!(
                        unsafe {
                            libc::setsockopt(
                                peer.as_raw_fd(),
                                libc::SOL_SOCKET,
                                libc::SO_LINGER,
                                (&raw const linger).cast(),
                                size_of::<libc::linger>() as _,
                            )
                        },
                        0
                    );
                    drop(peer);
                    control.write_all(b"R").unwrap();
                });
            }
            assert_eq!(
                broker.claim(&group(), ID, &mut new, &mut b),
                Claim::Consumed(Activation::Delivered(2))
            );
        });
        assert!(broker.next_expiry().is_none());
        assert_eq!(
            broker.claim(&group(), ID, &mut new, &mut b),
            Claim::Unavailable(Refused::Failed)
        );
        verify(queue, b"new", &mut b);
    }
}

#[test]
fn recorded_child_never_starts_claim() {
    let (mut new, mut child) = spawn("record");
    assert!(child.child.wait().unwrap().success());
    assert!(new.wire.receive(limit()).is_err());
}

use crate::launcher::session::{Recording, Serve, ServingRoom};
pub(super) fn serving_launch() -> Launch {
    Launch {
        group: group(),
        assembly: vec![0; 32],
        args: vec![],
        recording: None,
        generation: [0; 32],
        place: None,
        seat: None,
        memory: None,
        net_allowances: None,
        core_allowances: None,
        mode: Mode::Serving(
            1,
            Serve {
                activation: 1,
                idle: 0,
                candidate: None,
                store_id: None,
                witness: None,
                move_envelope: Vec::new(),
                room: ServingRoom::OwnerPool("g".into()),
                horizon: Vec::new(),
                recipe: None,
                hub_bindings: Vec::new(),
                classes: Vec::new(),
            },
        ),
    }
}
#[test]
fn recorded_serving_launch_refuses_live_handover() {
    let mut l = serving_launch();
    assert!(crate::launcher::handover::allowed(&l));
    l.recording = Some(Recording {
        id: vec![1; 16],
        capture: None,
    });
    assert!(!crate::launcher::handover::allowed(&l));
}

use crate::launcher::{
    session::{Child as SessionChild, End, Event, Role, Status, Wire},
    supervision::{ChildNotice, ChildSupervisor},
};

fn child() -> SessionChild {
    SessionChild {
        group: group(),
        role: Role::Serving(7),
    }
}

fn exit(code: i32) -> End {
    End {
        status: Status::Code(code),
        report: None,
        readable: false,
        oom_kills: None,
        ordered_stop: false,
    }
}

fn atomic_exit(code: i32) {
    for decision in [
        HandoverDecision::Activated(2),
        HandoverDecision::Held(2),
        HandoverDecision::ActivationLost,
    ] {
        let mut notices = Vec::new();
        ChildSupervisor::report_handover(
            child(),
            ID,
            Outcome::Decided(decision, Cleanup::Pending),
            &mut notices,
            |old, notices| {
                notices.push(ChildNotice::Exited(old.clone()));
                notices.push(ChildNotice::Event(Event::Ended(old.clone(), exit(code))));
                Ok(())
            },
        );
        let [ChildNotice::Exited(_), ChildNotice::Event(event)] = notices.as_slice() else {
            panic!("one terminal event required");
        };
        assert_eq!(
            event,
            &Event::HandoverEnded(child(), exit(code), ID, decision)
        );
        assert_eq!(&event.encode()[..4], &56u32.to_le_bytes());
    }
}

struct FailedReap {
    after_ack: bool,
}

impl Custody for FailedReap {
    fn reap(&mut self, _: Duration, terminate: bool) -> io::Result<()> {
        assert_eq!(terminate, self.after_ack);
        Err(io::ErrorKind::TimedOut.into())
    }
}

#[test]
fn post_activation_reap_failure_preserves_delivery_and_loss() {
    for (role, decision) in [
        ("new", HandoverDecision::Activated(2)),
        ("lost", HandoverDecision::ActivationLost),
    ] {
        let (mut old, _predecessor, mut peer) = serving("linger");
        let (mut new, mut successor) = spawn(role);
        let queue = queued(&mut peer, true);
        let outcome = HandoverBroker::default().warm(
            ID,
            &mut old,
            &mut FailedReap { after_ack: true },
            &mut new,
            &mut successor,
        );
        assert_eq!(
            outcome,
            Outcome::Decided(decision, Cleanup::Failed(CleanupFailure::Reap))
        );
        let mut notices = Vec::new();
        ChildSupervisor::report_handover(child(), ID, outcome, &mut notices, |_, _| {
            panic!("unconfirmed reap")
        });
        assert!(
            matches!(notices.as_slice(), [ChildNotice::Event(Event::HandoverCleanupFailed(old, ID, d, CleanupFailure::Reap))] if *old == child() && *d == decision)
        );
        if role == "new" {
            assert!(!new.claimant);
            verify(queue, b"new", &mut successor);
        } else {
            assert!(successor.child.wait().unwrap().success());
        }
    }
}

#[test]
fn mandatory_reap_failure_never_releases_the_batch() {
    let (mut old, _predecessor, _peer) = serving("foreign");
    let (mut new, mut successor) = spawn("new");
    let mut broker = HandoverBroker::default();
    let mut failure = FailedReap { after_ack: false };
    let lost = Outcome::Decided(
        HandoverDecision::ActivationLost,
        Cleanup::Failed(CleanupFailure::Reap),
    );
    assert_eq!(
        broker.warm(ID, &mut old, &mut failure, &mut new, &mut successor),
        lost
    );
    assert!(new.claimant);
    let (mut old, _predecessor, _peer) = serving("normal");
    assert_eq!(
        broker.export(group(), ID, VERSION, &mut old, &mut failure),
        lost
    );
    assert!(broker.next_expiry().is_none());
}

#[test]
fn a_lost_claim_consumes_escrow_and_cannot_be_retried() {
    let mut broker = HandoverBroker::default();
    let (mut old, mut a, _peer) = serving("normal");
    assert_eq!(
        broker.export(group(), ID, VERSION, &mut old, &mut a),
        Outcome::Decided(HandoverDecision::Held(2), Cleanup::Pending)
    );
    let (mut new, mut b) = spawn("lost");
    let result = broker.claim(&group(), ID, &mut new, &mut b);
    assert_eq!(result, Claim::Consumed(Activation::Lost));
    assert_eq!(
        ChildSupervisor::claim_event(child(), ID, result),
        Event::HandoverClaimLost(child(), ID)
    );
    assert!(b.child.wait().unwrap().success());
    assert!(broker.next_expiry().is_none());
    assert_eq!(
        broker.claim(&group(), ID, &mut new, &mut b),
        Claim::Unavailable(Refused::Failed)
    );
}

#[test]
fn exit_collection_failure_keeps_decision_and_ignores_earlier_exits() {
    for decision in [
        HandoverDecision::Activated(2),
        HandoverDecision::Held(2),
        HandoverDecision::ActivationLost,
    ] {
        for failure in [CleanupFailure::ExitCollection, CleanupFailure::MissingExit] {
            let prior = Event::Ended(child(), exit(3));
            let mut notices = vec![ChildNotice::Event(prior.clone())];
            ChildSupervisor::report_handover(
                child(),
                ID,
                Outcome::Decided(decision, Cleanup::Pending),
                &mut notices,
                |_, _| {
                    if failure == CleanupFailure::MissingExit {
                        Ok(())
                    } else {
                        Err(io::ErrorKind::Other.into())
                    }
                },
            );
            let [ChildNotice::Event(first), ChildNotice::Event(last)] = notices.as_slice() else {
                panic!("one cleanup failure required");
            };
            assert_eq!(first, &prior);
            assert_eq!(
                last,
                &Event::HandoverCleanupFailed(child(), ID, decision, failure)
            );
        }
    }
}

#[test]
fn session_handover_tags_are_exact() {
    let mut prefix =
        Event::HandoverEnded(child(), exit(0), ID, HandoverDecision::ActivationLost).encode();
    prefix.truncate(prefix.len() - 4);
    for (decision, suffix) in [
        (
            HandoverDecision::Activated(0),
            &[0, 0, 0, 0, 0, 0, 0, 0][..],
        ),
        (HandoverDecision::Held(2), &[1, 0, 0, 0, 2, 0, 0, 0]),
        (HandoverDecision::ActivationLost, &[2, 0, 0, 0]),
    ] {
        let event = Event::HandoverEnded(child(), exit(0), ID, decision);
        let bytes = [prefix.as_slice(), suffix].concat();
        assert_eq!(event.encode(), bytes);
        assert_eq!(Event::decode(&bytes).unwrap(), event);
    }
    for bad in [
        &[3, 0, 0, 0][..],
        &[1, 0],
        &[1, 0, 0, 0],
        &[0, 0, 0, 0],
        &[2, 0, 0, 0, 1, 0, 0, 0],
    ] {
        assert!(Event::decode(&[prefix.as_slice(), bad].concat()).is_err());
    }
    for event in [
        Event::HandoverCleanupFailed(
            child(),
            ID,
            HandoverDecision::Activated(2),
            CleanupFailure::Reap,
        ),
        Event::HandoverClaimRetained(child(), ID, Refused::Rejected("Denied".into())),
        Event::HandoverClaimLost(child(), ID),
        Event::HandoverClaimed(child(), ID, 2),
        Event::HandoverRefused(child(), ID, Refused::Fence),
    ] {
        assert_eq!(Event::decode(&event.encode()).unwrap(), event);
    }
}
