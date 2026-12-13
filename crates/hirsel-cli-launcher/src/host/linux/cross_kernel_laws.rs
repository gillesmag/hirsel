use super::super::laws::serving_launch;
use super::*;
use crate::launcher::session::Recording;
use hirsel_core_net::{GrantRule, external_wire::Service};
use hirsel_rt_host::host::handover::{Client as Runtime, Decision, Staged};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;

fn policy() -> Policy {
    Policy {
        deployment: [5; 32],
        revision: [9; 32],
        images: vec![[0; 32], [1; 32]],
        checkpoint_bytes: 64 * 1024,
    }
}
fn source() -> io::Result<Epoch> {
    Ok(Epoch {
        boot: "a".into(),
        ms: 100,
    })
}
fn target() -> io::Result<Epoch> {
    Ok(Epoch {
        boot: "b".into(),
        ms: 110,
    })
}
fn stream() -> (Item, TcpStream) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let peer = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let socket = l.accept().unwrap().0;
    socket.set_nodelay(true).unwrap();
    let meta = HandoverSocketMeta {
        origin: Origin::Accepted(l.local_addr().unwrap().port()),
        options: Default::default(),
        abandoned: true,
    };
    (
        Item {
            fd: socket.into(),
            meta,
            state: b"residual".to_vec(),
        },
        peer,
    )
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}
fn endpoint(claimant: bool) -> (Endpoint, UnixStream) {
    let (a, b) = UnixStream::pair().unwrap();
    (
        Endpoint {
            wire: Channel::new(a).unwrap(),
            claimant,
            foreign: false,
            hello: false,
        },
        b,
    )
}

#[test]
fn exact_socket_batch_and_options() {
    let root = tempfile::tempdir().unwrap();
    let p = policy();
    let recovery = Recovery::new(root.path(), &[1; 32], [2; 16], &p).unwrap();
    let (a, mut peer) = stream();
    let (b, _other) = stream();
    let mut escrow = LauncherEscrow {
        id: 5,
        expires: deadline(),
        items: vec![a, b],
        total: 16,
    };
    let capture =
        |e: &LauncherEscrow| Record::capture(e, &serving_launch(), &recovery, Default::default());
    let record = capture(&escrow).unwrap();
    let meta = escrow.items[0].meta;
    use hirsel_core_net::tcp_options::{TimestampConfig, TimestampDomain, TimestampMask};
    escrow.items[0].meta.options.stamps = Some(TimestampConfig {
        domain: TimestampDomain::Software,
        mask: TimestampMask {
            tx_ack: true,
            ..Default::default()
        },
    });
    assert!(capture(&escrow).is_err());
    escrow.items[0].meta = meta;
    let copies = || {
        escrow
            .items
            .iter()
            .map(|x| x.fd.try_clone().unwrap())
            .collect::<Vec<_>>()
    };
    let mut swapped = copies();
    swapped.reverse();
    let mut missing = copies();
    missing.pop();
    let mut extra = copies();
    extra.push(extra[0].try_clone().unwrap());
    for bad in [swapped, missing, extra] {
        assert!(record.match_batch(bad, deadline()).is_err());
    }
    assert!(record.match_batch(copies(), deadline()).is_ok());
    let sock = TcpStream::from(escrow.items[0].fd.try_clone().unwrap());
    sock.set_nodelay(false).unwrap();
    assert!(record.match_batch(copies(), deadline()).is_err());
    sock.set_nodelay(true).unwrap();
    peer.write_all(b"queued").unwrap();
    assert_eq!(sock.peek(&mut [0]).unwrap(), 1);
    assert!(record.match_batch(copies(), deadline()).is_err());
    escrow.items[1].fd = TcpListener::bind("127.0.0.1:0").unwrap().into();
    assert!(capture(&escrow).is_err());
    escrow.items[1].fd = UnixStream::pair().unwrap().0.into();
    assert!(capture(&escrow).is_err());
}

#[test]
fn authenticated_manifest_boot_expiry_and_policy() {
    let dir = tempfile::tempdir().unwrap();
    let p = policy();
    let mut recovery = Recovery::new(dir.path(), &[1; 32], [2; 16], &p).unwrap();
    recovery.clock = source;
    let (item, _peer) = stream();
    let escrow = LauncherEscrow {
        id: 5,
        expires: deadline(),
        items: vec![item],
        total: 8,
    };
    let l = HandoverLimits::default();
    let mut launch = serving_launch();
    let mut record = Record::capture(&escrow, &launch, &recovery, l).unwrap();
    recovery.write(&record).unwrap();
    assert_eq!(
        recovery.write(&record).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(recovery.read().is_err());
    record.held = Some([8; 32]);
    recovery.write(&record).unwrap();
    let record = recovery.read().unwrap();
    let check = |r: &Recovery<'_>, lch: &Launch| record.validate(r, lch, l);
    assert!(check(&recovery, &launch).is_err());
    recovery.clock = || {
        Ok(Epoch {
            boot: "b".into(),
            ms: 99,
        })
    };
    assert!(check(&recovery, &launch).is_err());
    recovery.clock = || {
        Ok(Epoch {
            boot: "b".into(),
            ms: 30100,
        })
    };
    assert!(check(&recovery, &launch).is_err());
    recovery.clock = target;
    launch.assembly = vec![2; 32];
    assert!(check(&recovery, &launch).is_err());
    launch.assembly = vec![1; 32];
    assert!(check(&recovery, &launch).is_ok());
    launch.group.incarnation += 1;
    assert!(check(&recovery, &launch).is_err());
    launch.group.incarnation -= 1;
    let mut wrong = p.clone();
    wrong.revision[0] ^= 1;
    recovery.policy = &wrong;
    assert!(check(&recovery, &launch).is_err());
    let held = dir.path().join("held");
    let mut bytes = std::fs::read(&held).unwrap();
    bytes[10] ^= 1;
    std::fs::write(held, bytes).unwrap();
    assert_eq!(
        recovery.read().err().unwrap().kind(),
        io::ErrorKind::InvalidData
    );
}

#[derive(Default)]
struct Process {
    exited: Arc<AtomicBool>,
    fail: bool,
}
impl Custody for Process {
    fn reap(&mut self, _: Duration, _: bool) -> io::Result<()> {
        if self.fail {
            return Err(io::ErrorKind::Other.into());
        }
        self.exited.store(true, Ordering::Release);
        Ok(())
    }
}

#[derive(Default)]
struct Host {
    contacts: usize,
    exited: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<Vec<OwnedFd>>>,
    release: bool,
    reject: bool,
}
impl Supervisor for Host {
    fn available(&mut self, _: &Policy) -> io::Result<()> {
        self.contacts += 1;
        Ok(())
    }
    fn pair(&mut self, job: Assignment) -> io::Result<(UnixStream, Peer)> {
        self.contacts += 1;
        let (a, b) = UnixStream::pair()?;
        // SAFETY: getter takes no pointer arguments.
        let peer = Peer {
            pid: std::process::id() as i32,
            uid: unsafe { libc::geteuid() },
        };
        let exited = self.exited.clone();
        let held = self.worker.take();
        let release = self.release;
        let reject = self.reject;
        self.worker = Some(thread::spawn(move || {
            let service = Service::accept(b, peer, job.identity, job.plan, deadline(), || {
                require(!reject)
            });
            if reject {
                assert!(service.is_err());
                return vec![];
            }
            let service = service.unwrap();
            if job.identity.profile == Profile::TcpExport {
                let Ok((fds, receipt)) = service.export() else {
                    return vec![];
                };
                assert!(exited.load(Ordering::Acquire));
                receipt.held([6; 32]).unwrap();
                fds
            } else {
                assert_eq!(job.held, Some([6; 32]));
                let fds = held.unwrap().join().unwrap();
                let fence = service.restore(fds).unwrap();
                if release {
                    fence.released().unwrap();
                }
                vec![]
            }
        }));
        Ok((a, peer))
    }
}

#[test]
fn recording_refuses_before_contact() {
    let root = tempfile::tempdir().unwrap();
    let p = policy();
    let mut recovery = Recovery::new(root.path(), &[1; 32], [2; 16], &p).unwrap();
    let mut host = Host::default();
    let mut launch = serving_launch();
    launch.recording = Some(Recording {
        id: vec![1; 16],
        capture: None,
    });
    let mut broker = HandoverBroker::default();
    let mut process = Process::default();
    assert_eq!(
        recovery.export(
            &broker,
            &launch,
            5,
            &mut endpoint(false).0,
            &mut process,
            &mut host
        ),
        Outcome::BeforeCommit(Refused::Failed)
    );
    assert_eq!(
        recovery.restore(
            &mut broker,
            &launch,
            5,
            &mut endpoint(true).0,
            &mut process,
            &mut host
        ),
        Claim::Unavailable(Refused::Failed)
    );
    assert_eq!(host.contacts, 0);
    assert_eq!(root.path().read_dir().unwrap().count(), 0);
}

#[test]
fn committed_reap_and_release_gate_real_runtime_claim() {
    for phase in ["reject", "reap", "lost", "deliver"] {
        let dir = tempfile::tempdir().unwrap();
        let p = policy();
        let mut recovery = Recovery::new(dir.path(), &[1; 32], [2; 16], &p).unwrap();
        recovery.clock = source;
        let launch = serving_launch();
        let mut broker = HandoverBroker::default();
        let mut process = Process {
            fail: phase == "reap",
            ..Default::default()
        };
        let mut host = Host {
            exited: process.exited.clone(),
            release: phase == "deliver",
            reject: phase == "reject",
            ..Default::default()
        };
        let (mut old, wire) = endpoint(false);
        let (item, mut peer) = stream();
        let predecessor = thread::spawn(move || {
            let mut client = Runtime::connect(wire, false).unwrap();
            let req = client.wait_request(Channel::deadline(deadline())).unwrap();
            client.begin(req.id).unwrap();
            client
                .commit(
                    req.id,
                    vec![Staged {
                        fd: Arc::new(item.fd),
                        meta: item.meta,
                        state: item.state,
                    }],
                    Channel::deadline(deadline()),
                )
                .unwrap()
        });
        let result = recovery.export(&broker, &launch, 5, &mut old, &mut process, &mut host);
        let decision = predecessor.join().unwrap();
        if phase == "reject" {
            assert!(matches!(decision, Decision::Rollback(..)));
            assert_eq!(result, Outcome::BeforeCommit(Refused::Failed));
            assert!(!process.exited.load(Ordering::Acquire));
            assert!(host.worker.take().unwrap().join().unwrap().is_empty());
            continue;
        }
        assert!(matches!(decision, Decision::Committed));
        if phase == "reap" {
            assert_eq!(result, Outcome::lost_at_fence());
            assert!(host.worker.take().unwrap().join().unwrap().is_empty());
            assert!(!dir.path().join("held").exists());
            continue;
        }
        assert_eq!(
            result,
            Outcome::Decided(HandoverDecision::Held(1), Cleanup::Pending)
        );
        let mut fresh = Recovery::new(dir.path(), &[1; 32], [2; 16], &p).unwrap();
        fresh.clock = source;
        let mut successor = Process::default();
        for (boot, id) in [(source as fn() -> io::Result<Epoch>, 5), (target, 6)] {
            fresh.clock = boot;
            assert_eq!(
                fresh.restore(
                    &mut broker,
                    &launch,
                    id,
                    &mut endpoint(true).0,
                    &mut successor,
                    &mut host
                ),
                Claim::Unavailable(Refused::Failed)
            );
            assert_eq!(host.contacts, 2);
            assert!(dir.path().join("held").is_file());
        }
        fresh.clock = target;
        let (mut new, wire) = endpoint(true);
        let next = thread::spawn(move || {
            let mut client = Runtime::connect(wire, true).unwrap();
            let rule = GrantRule::parse("Listen 127.0.0.1/32 0-65535").unwrap();
            let claim = client.claim(&[rule], None, false, Channel::deadline(deadline()))?;
            if let Some((id, _)) = &claim {
                client.prepared(*id, Channel::deadline(deadline()))?;
            }
            Ok::<_, hirsel_rt_host::host::handover::Error>(claim)
        });
        let result = fresh.restore(&mut broker, &launch, 5, &mut new, &mut successor, &mut host);
        let claimed = next.join().unwrap();
        if phase == "lost" {
            assert_eq!(result, Claim::Consumed(Activation::Lost));
            assert!(claimed.is_err() && successor.exited.load(Ordering::Acquire));
        } else {
            assert_eq!(result, Claim::Consumed(Activation::Delivered(1)));
            let (id, mut entries) = claimed.unwrap().unwrap();
            let entry = entries.pop().unwrap();
            assert!(entry.meta.abandoned && id == 5);
            TcpStream::from(entry.fd).write_all(&entry.state).unwrap();
            let mut got = [0; 8];
            peer.read_exact(&mut got).unwrap();
            assert_eq!(&got, b"residual");
        }
        host.worker.take().unwrap().join().unwrap();
        assert_eq!(
            fresh.restore(
                &mut broker,
                &launch,
                5,
                &mut endpoint(true).0,
                &mut successor,
                &mut host
            ),
            Claim::Unavailable(Refused::Failed)
        );
        assert_eq!(host.contacts, 4);
        assert!(broker.held.is_empty());
    }
}
