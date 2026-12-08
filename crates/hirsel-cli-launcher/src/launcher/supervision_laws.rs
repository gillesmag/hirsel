//! Laws for pipelined exec acknowledgement (perf #7) and indexed child/group state (perf #9).
use super::session::tests::serve_fixture as serve;
use super::session::{Child, Event, Group, Launch, Mode, Phase, Refusal, Request, Role};
use super::{Artifact, Image, ImageFile, Images, Launcher, Lifecycle};
use std::collections::BTreeSet;
use std::fs;
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct TestImages {
    paths: Vec<PathBuf>,
}

impl Images for TestImages {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        let path = self
            .paths
            .get(assembly[0] as usize)
            .ok_or("no such image")?
            .clone();
        let recording = path.file_name().is_some_and(|name| name == "recording");
        Ok(Image {
            sealed: Vec::new(),
            artifact: Artifact::Executable {
                path,
                file: ImageFile::Script,
            },
            services: Default::default(),
            digest: [assembly[0]; 32],
            assembly,
            recipe: Some([assembly[0].max(1); 32]),
            n_place: 1 << 16,
            place: true,
            prefix: Vec::new(),
            recording,
            edge: None,
            env: None,
        })
    }

    fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
        self.resolve(digest)
    }

    fn collect(
        &self,
        _: &BTreeSet<[u8; 32]>,
        _: &dyn Fn(hirsel_core_driver::code_admission::ObjectKey) -> bool,
        _: &mut dyn FnMut(),
    ) -> std::io::Result<u64> {
        Ok(0)
    }
}

fn script(dir: &Path, name: &str, body: &str, executable: bool) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    let mode = if executable { 0o755 } else { 0o644 };
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

#[test]
fn dev_open_requires_the_recovered_store_registration() {
    use super::dev::{self, Open};
    use super::session::{HostCommand, HostReply, PlaceReady, Writer, write_frame};
    use std::net::TcpListener;
    use std::os::fd::AsRawFd;
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let store = fs::File::open(work).unwrap();
    let child = script(
        work,
        "open",
        "cat opened >&4
dd bs=1 count=8 <&4 >ack 2>/dev/null
exec sleep 30",
        true,
    );
    let mut read = Writer(Vec::new());
    read.u64(11);
    read.u64(12);
    read.bytes(&[3; 32]);
    read.u32(1);
    read.u64(4096);
    read.bytes(&[]);
    read.bool(false);
    read.u32(1);
    read.u64(1);
    read.bytes(&[8; 16]);
    read.bytes(&[9; 16]);
    let ready = PlaceReady {
        version: 7,
        store_hi: 11,
        store_lo: 12,
        release: vec![4; 32],
        ready_ns: 1,
        ingress_sockets: 2,
        read: read.0,
        describe: Vec::new(),
    };
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &HostReply::Opened(ready)).unwrap();
    fs::write(work.join("opened"), bytes).unwrap();
    let timing = crate::launch_settings::DevTiming::resolve(&mut Default::default(), None).unwrap();
    let program = work.join("ingress-host");
    fs::write(&program, super::laws::INGRESS).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let mut ingress = dev::DevIngress::start(Some(&program), work, None).unwrap();
    for (version, id, allowance, binding, valid) in [
        (6, (11, 12), 4096, [3; 32], false),
        (7, (11, 13), 4096, [3; 32], false),
        (7, (11, 12), 4095, [3; 32], false),
        (7, (11, 12), 4096, [4; 32], false),
        (7, (11, 12), 4096, [3; 32], true),
    ] {
        let result = dev::open(
            Command::new(&child),
            work,
            (&mut ingress, &listener, 1),
            work,
            store.as_raw_fd(),
            |report| report.check_registration(Some(version), Some(id), allowance, binding),
            timing,
            None,
            None,
            None,
            || false,
        )
        .unwrap();
        if valid {
            let Open::Ready(_child, _) = result else {
                panic!("matching Store evidence refused")
            };
            let mut expected = Vec::new();
            write_frame(&mut expected, &HostCommand::StoreAccepted).unwrap();
            let deadline = Instant::now() + timing.ready;
            while fs::read(work.join("ack")).unwrap_or_default() != expected {
                assert!(Instant::now() < deadline, "missing StoreAccepted");
                std::thread::sleep(timing.poll);
            }
        } else {
            assert!(matches!(result, Open::Unproved(_)));
            assert!(fs::read(work.join("ack")).unwrap_or_default().is_empty());
        }
    }
}

fn grp(name: &str) -> Group {
    Group {
        name: name.into(),
        incarnation: 1,
    }
}

fn start_req(group: Group, image: u8, mode: Mode) -> Request {
    let mut assembly = vec![0; 32];
    assembly[0] = image;
    Request::Start(Launch {
        group,
        assembly,
        args: vec![],
        mode,
        recording: None,
        assets: None,
        place: None,
        seat: None,
        memory: None,
    })
}

fn serving_child(group: Group, generation: u64) -> Child {
    Child {
        group,
        role: Role::Serving(generation),
    }
}

#[test]
fn recording_image_requires_capture_to_serve() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let state = work.join("state");
    fs::create_dir(&state).unwrap();
    let image = script(work, "recording", "touch child-started", true);
    let ordinary = script(work, "ordinary", "touch child-started", true);
    let mut launcher = Launcher::new(&state, Lifecycle::Leader, || {
        Ok(TestImages {
            paths: vec![image, ordinary],
        })
    })
    .unwrap();
    let group = grp("capture-required");
    launcher.handle(Request::Bind(group.clone(), "127.0.0.1:0".into()));
    launcher.take_events();
    launcher.handle(start_req(
        group.clone(),
        0,
        Mode::Serving(1, serve(1, None)),
    ));
    assert_eq!(
        launcher.take_events(),
        [Event::Refused(
            serving_child(group.clone(), 1),
            Refusal::Image(format!(
                "assembly {}: a recording image serves only while recording",
                "00".repeat(32),
            ))
        )],
    );
    let Request::Start(mut captured) =
        start_req(group.clone(), 1, Mode::Serving(2, serve(1, None)))
    else {
        unreachable!()
    };
    captured.recording = Some(super::session::Recording {
        id: vec![1; 16],
        capture: None,
    });
    let assembly = hirsel_core_ids::hex::encode(&captured.assembly);
    launcher.handle(Request::Start(captured));
    assert_eq!(
        launcher.take_events(),
        [Event::Refused(
            serving_child(group.clone(), 2),
            Refusal::Image(format!(
                "assembly {assembly}: serving capture requires a recording image"
            ))
        )]
    );
    // Two valid assemblies still cannot make a capture across recipes.
    use super::objects::AssembledArtifact;
    use hirsel_core_driver::AssemblyRecord;
    use hirsel_core_ids::ContentHash;
    let objects = state.join("objects");
    fs::create_dir(&objects).unwrap();
    let records = super::objects::Records::open(&objects).unwrap();
    let ordinary_recipe = ContentHash([1; 32]);
    let other_recipe = ContentHash([2; 32]);
    let retained = |recipe, recording| {
        let bytes = b"fixture image";
        let record = AssemblyRecord::new(
            hirsel_core_ir::release_recipe::ObjectRef {
                hash: recipe,
                len: 0,
            },
            ordinary_recipe,
            ordinary_recipe,
            hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64,
            bytes,
            recording,
        );
        records
            .put_assembly(&record, AssembledArtifact::Executable(bytes))
            .unwrap();
        record.identity.0.to_vec()
    };
    let ordinary = retained(ordinary_recipe, false);
    let Request::Start(mut launch) = start_req(group.clone(), 0, Mode::Serving(3, serve(1, None)))
    else {
        unreachable!()
    };
    launch.assembly = retained(other_recipe, true);
    launcher.handle(Request::StartCapture(
        launch,
        super::session::Attempt { hi: 0, lo: 3 },
        ordinary,
    ));
    assert_eq!(
        launcher.take_events(),
        [Event::Refused(
            serving_child(group, 3),
            Refusal::Image("capture requires the recording build of the installed recipe".into())
        )]
    );
    assert!(!work.join("child-started").exists());
}

/// Pipelined exec acknowledgement (perf #7): a slow-exec child does not block an
/// unrelated fast start from publishing `Launched(_, Phase::Started)` first.
#[test]
fn slow_exec_does_not_block_unrelated_start() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let state = work.join("state");
    fs::create_dir_all(&state).unwrap();
    let slow = script(work, "slow-delay-120ms", "exec sleep 30", true);
    let fast = script(work, "fast", "exec sleep 30", true);
    let mut launcher = Launcher::new(&state, Lifecycle::Leader, || {
        Ok(TestImages {
            paths: vec![slow, fast],
        })
    })
    .unwrap();
    let g_slow = grp("slow");
    let g_fast = grp("fast");
    launcher.handle(Request::Bind(g_slow.clone(), "127.0.0.1:0".into()));
    launcher.handle(Request::Bind(g_fast.clone(), "127.0.0.1:0".into()));
    launcher.take_events();

    let slow_child = serving_child(g_slow.clone(), 1);
    let fast_child = serving_child(g_fast.clone(), 1);
    launcher.handle(start_req(g_slow, 0, Mode::Serving(1, serve(1, None))));
    launcher.handle(start_req(g_fast, 1, Mode::Serving(1, serve(1, None))));

    // Darwin's posix_spawn has already acknowledged both execs when handle returns.
    if !crate::host::spawn::PENDING_EXEC {
        assert_eq!(
            launcher.take_events(),
            [
                Event::Launched(slow_child, Phase::Started),
                Event::Launched(fast_child, Phase::Started),
            ]
        );
        return;
    }
    let mut launched_order = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while launched_order.len() < 2 {
        assert!(Instant::now() < deadline, "order={launched_order:?}");
        launcher.turn(Duration::from_millis(5)).unwrap();
        for ev in launcher.take_events() {
            if let Event::Launched(child, Phase::Started) = ev {
                launched_order.push(child);
            }
        }
    }
    assert_eq!(
        launched_order,
        vec![fast_child, slow_child],
        "unrelated fast start must publish Started before the 120ms slow-exec child"
    );
}

/// Pipelined exec error path and store-holder claim release:
/// 1. A non-executable image fails on the exec pipe with `Refusal::Spawn(...)`.
/// 2. While it is pending exec, a second conflicting store-holder is refused `Held`.
/// 3. Once exec fails, the store-holder claim is released, the listener watch re-arms
///    for cold arrivals, and a subsequent valid start succeeds.
#[test]
fn exec_failure_releases_store_claim_and_rearms_listener() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let state = work.join("state");
    fs::create_dir_all(&state).unwrap();
    // Non-executable file with delay so we can test claim contention while pending exec.
    let bad = script(work, "bad-delay-60ms", "exec sleep 30", false);
    let good = script(work, "good", "exec sleep 30", true);
    let mut launcher = Launcher::new(&state, Lifecycle::Leader, || {
        Ok(TestImages {
            paths: vec![bad, good],
        })
    })
    .unwrap();
    let g = grp("g");
    launcher.handle(Request::Bind(g.clone(), "127.0.0.1:0".into()));
    let addr = launcher.listener_addr(&g).unwrap();
    launcher.take_events();

    let c1 = serving_child(g.clone(), 1);
    let c2 = serving_child(g.clone(), 2);
    let c3 = serving_child(g.clone(), 3);
    launcher.handle(start_req(g.clone(), 0, Mode::Serving(1, serve(1, None))));
    if crate::host::spawn::PENDING_EXEC {
        // While c1 is pending exec, its store-holder claim blocks c2.
        launcher.handle(start_req(g.clone(), 1, Mode::Serving(2, serve(2, None))));
        assert_eq!(
            launcher.take_events(),
            vec![Event::Refused(c2.clone(), Refusal::Held)]
        );
    }

    // Wait for c1's exec pipe failure.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut refused = None;
    while refused.is_none() {
        assert!(Instant::now() < deadline);
        launcher.turn(Duration::from_millis(5)).unwrap();
        for ev in launcher.take_events() {
            if let Event::Refused(c, Refusal::Spawn(msg)) = ev
                && c == c1
            {
                refused = Some(msg);
            }
        }
    }
    let msg = refused.unwrap();
    assert!(
        msg.to_lowercase().contains("permission denied"),
        "expected EACCES error from exec pipe, got: {msg}"
    );

    // Listener watch must be re-armed after exec failure.
    let _conn = TcpStream::connect(addr).unwrap();
    let mut arrived = false;
    while !arrived {
        assert!(Instant::now() < deadline);
        launcher.turn(Duration::from_millis(5)).unwrap();
        arrived = launcher.take_events().contains(&Event::Arrived(g.clone()));
    }

    // Store-holder claim was released, so c3 starts cleanly.
    launcher.handle(start_req(g.clone(), 1, Mode::Serving(3, serve(3, None))));
    let mut started = false;
    while !started {
        assert!(Instant::now() < deadline);
        launcher.turn(Duration::from_millis(5)).unwrap();
        started = launcher
            .take_events()
            .contains(&Event::Launched(c3.clone(), Phase::Started));
    }
    if !crate::host::spawn::PENDING_EXEC {
        // The failed posix_spawn released its claim immediately. The successful
        // start holds the same store until exit.
        launcher.handle(start_req(
            c2.group.clone(),
            1,
            Mode::Serving(2, serve(2, None)),
        ));
        assert_eq!(launcher.take_events(), [Event::Refused(c2, Refusal::Held)]);
    } else {
        exec_failure_with_unresolved_cleanup_keeps_custody_and_serves_other_groups();
    }
}

fn exec_failure_with_unresolved_cleanup_keeps_custody_and_serves_other_groups() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let mut launcher = Launcher::new(work, Lifecycle::Leader, || {
        Ok(TestImages {
            paths: vec![
                script(work, "unexecutable", "exit 0", false),
                script(work, "sleep", "exec sleep 30", true),
            ],
        })
    })
    .unwrap();
    let group = grp("blocked");
    let other = grp("other");
    for name in [&group, &other] {
        assert_eq!(
            launcher.ask_request(Request::Bind(name.clone(), String::new())),
            [Event::Bound(name.clone(), String::new())]
        );
    }

    let failed = serving_child(group.clone(), 1);
    launcher.handle(start_req(
        group.clone(),
        0,
        Mode::Serving(1, serve(1, None)),
    ));
    let (cgroup, path) = super::cgroup::Group::fixture(work, &failed, "populated 0\n");
    fs::create_dir(path.join("cgroup.kill")).unwrap();
    launcher.supervisor.pending_cgroup_fixture(&failed, cgroup);
    assert!(matches!(
        launcher.wait_start_reply(&failed),
        Event::Refused(child, Refusal::Spawn(message))
            if child == failed && message.to_lowercase().contains("permission denied")
    ));

    let retry = serving_child(group.clone(), 2);
    assert_eq!(
        launcher.ask_request(start_req(
            group.clone(),
            1,
            Mode::Serving(2, serve(2, None))
        )),
        [Event::Refused(retry, Refusal::Held)]
    );
    assert!(
        launcher
            .ask_request(Request::Retire(group.clone()))
            .is_empty()
    );
    let serving = serving_child(other.clone(), 1);
    assert_eq!(
        launcher.ask_request(start_req(other, 1, Mode::Serving(1, serve(1, None)))),
        [Event::Launched(serving, Phase::Started)]
    );
    assert!(launcher.is_child_live(&failed));
    assert!(
        path.join("cgroup.events").exists(),
        "retain the original recovery name"
    );

    // Once cleanup can reach cgroup.kill, the retry removes the group and permits
    // retirement without a second Refused or a synthetic Ended for the failed start.
    fs::remove_dir(path.join("cgroup.kill")).unwrap();
    let mut rig = super::laws::Rig { dir, launcher };
    let retired = Event::Retired(group);
    assert_eq!(rig.until(|events| events.contains(&retired)), [retired]);
    assert!(!path.exists());
    assert!(!rig.launcher.is_child_live(&failed));
}

/// Invariant C (VN-05): a supervisor that has a frame and never answers holds a
/// kill for no longer than the drain deadline. The launcher kills and reaps it,
/// and its next turn fails with the typed timeout instead of waiting forever.
#[test]
fn unanswering_supervisor_ends_by_sigkill_at_the_drain_deadline() {
    if !crate::host::spawn::PENDING_EXEC {
        // A host whose spawn confirms exec at once has no pending kill to ask.
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let mut launcher = Launcher::new(work, Lifecycle::Leader, || {
        Ok(TestImages {
            paths: vec![script(work, "sleep", "exec sleep 30", true)],
        })
    })
    .unwrap();
    let group = grp("stuck");
    assert_eq!(
        launcher.ask_request(Request::Bind(group.clone(), String::new())),
        [Event::Bound(group.clone(), String::new())]
    );
    let child = serving_child(group.clone(), 1);
    launcher.handle(start_req(group, 0, Mode::Serving(1, serve(1, None))));
    assert!(launcher.has_pending_starts(), "the start awaits its exec");
    let pid = launcher.supervisor.control_pid().unwrap();
    // SAFETY: `pid` is this launcher's own unreaped supervisor child.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    // Without a deadline the kill below never returns; end the stopped
    // supervisor so that run fails on the elapsed time instead of hanging.
    let (done, finished) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let waited = finished.recv_timeout(Duration::from_secs(20));
        if waited == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            // SAFETY: the supervisor is unreaped while the launcher waits on it.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    });
    let asked = Instant::now();
    launcher.handle(Request::Kill(child));
    let waited = asked.elapsed();
    drop(done);
    assert!(
        waited < Duration::from_secs(5),
        "the kill waited {waited:?}"
    );
    // An unreaped zombie still answers signal 0.
    // SAFETY: signal 0 only probes whether `pid` names a process.
    let probed = unsafe { libc::kill(pid, 0) };
    assert_eq!(
        (probed, std::io::Error::last_os_error().raw_os_error()),
        (-1, Some(libc::ESRCH)),
        "the supervisor is killed and reaped"
    );
    let error = launcher.turn(Duration::from_millis(20)).unwrap_err();
    assert!(
        error
            .get_ref()
            .is_some_and(|why| why.is::<super::supervision::Unanswered>()),
        "{error}"
    );
}

/// Never a double `Started`: duplicate `Start` while a child is pending exec coalesces
/// into one `Launched(_, Phase::Started)` once exec completes, and `Hello` while pending
/// does not duplicate it in `Inventory`.
#[test]
fn duplicate_start_and_hello_while_pending_never_double_started() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let state = work.join("state");
    fs::create_dir_all(&state).unwrap();
    let slow = script(work, "slow-delay-80ms", "exec sleep 30", true);
    let mut launcher = Launcher::new(&state, Lifecycle::Leader, || {
        Ok(TestImages { paths: vec![slow] })
    })
    .unwrap();
    let g = grp("g");
    launcher.handle(Request::Bind(g.clone(), "127.0.0.1:0".into()));
    launcher.take_events();

    let req = start_req(g.clone(), 0, Mode::Serving(1, serve(1, None)));
    let c1 = serving_child(g.clone(), 1);
    launcher.handle(req.clone());
    if !crate::host::spawn::PENDING_EXEC {
        let started = Event::Launched(c1.clone(), Phase::Started);
        assert_eq!(launcher.take_events(), [started.clone()]);
        // A retry after synchronous exec replays the acknowledgement. Hello
        // must inventory just the one running child.
        launcher.handle(req);
        assert_eq!(launcher.take_events(), [started]);
        launcher.handle(Request::Hello);
        let events = launcher.take_events();
        let [Event::Inventory(children, cold, attempts)] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert!(cold.is_empty() && attempts.is_empty());
        let [state] = children.as_slice() else {
            panic!("{children:?}")
        };
        assert_eq!((&state.child, &state.phase), (&c1, &Phase::Started));
        return;
    }
    // Duplicate Start while pending exec must coalesce.
    launcher.handle(req);
    assert!(launcher.take_events().is_empty());

    // A replacement catalog adopts the outstanding start before its later Started.
    launcher.handle(Request::Hello);
    let inv = launcher.take_events();
    let [Event::Inventory(children, cold, attempts)] = inv.as_slice() else {
        panic!("{inv:?}");
    };
    assert!(cold.is_empty() && attempts.is_empty());
    assert!(
        matches!(children.as_slice(), [state] if state.child == c1 && state.phase == Phase::Pending && state.selection == Some(super::session::Selection::new(1, vec![0; 32])) && !state.store_accepted)
    );

    // Wait past the 80ms delay and verify exactly ONE Launched(_, Phase::Started).
    let end = Instant::now() + Duration::from_millis(250);
    let mut launched_count = 0usize;
    while Instant::now() < end {
        launcher.turn(Duration::from_millis(10)).unwrap();
        for ev in launcher.take_events() {
            if ev == Event::Launched(c1.clone(), Phase::Started) {
                launched_count += 1;
            }
        }
    }
    assert_eq!(launched_count, 1, "expected exactly one Started event");
}

/// Hello lists all accepted children, including starts queued beyond the 64 pending execs.
/// Each child subsequently starts and exits once.
#[test]
fn bounded_concurrent_starts_drain_overflow_queue() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let state = work.join("state");
    fs::create_dir_all(&state).unwrap();
    // Release each image after observing its launch so an early exit cannot
    // turn this queue law into an ambiguous exec/exit race.
    let gate = work.join("release");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&gate)
            .status()
            .unwrap()
            .success()
    );
    let mut release = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&gate)
        .unwrap();
    // A child's cwd is its group's directory, so it reads the gate by its absolute path.
    let ok = script(
        work,
        "ok",
        &format!(
            "exec dd if='{}' of=/dev/null bs=1 count=1 2>/dev/null",
            gate.display()
        ),
        true,
    );
    let mut launcher = Launcher::new(&state, Lifecycle::Leader, || {
        Ok(TestImages { paths: vec![ok] })
    })
    .unwrap();
    let total = 64 + 16;
    for i in 0..total {
        let g = grp(&format!("g-{i}"));
        launcher.handle(Request::Bind(g, "127.0.0.1:0".into()));
    }
    launcher.take_events();

    for i in 0..total {
        let g = grp(&format!("g-{i}"));
        launcher.handle(start_req(
            g,
            0,
            Mode::Describe(super::session::Attempt {
                hi: i as u64,
                lo: 1,
            }),
        ));
    }
    if crate::host::spawn::PENDING_EXEC {
        launcher.handle(Request::Hello);
        let inventory = launcher.take_events();
        let [Event::Inventory(rows, _, _)] = inventory.as_slice() else {
            panic!("{inventory:?}")
        };
        for i in 0..total {
            let wanted = Child {
                group: grp(&format!("g-{i}")),
                role: Role::Describe(super::session::Attempt {
                    hi: i as u64,
                    lo: 1,
                }),
            };
            assert!(
                rows.iter()
                    .any(|row| row.child == wanted && row.phase == Phase::Pending),
                "accepted child missing from Hello: {wanted:?}"
            );
        }
    }
    let mut started = BTreeSet::new();
    let mut ended = BTreeSet::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while started.len() < total || ended.len() < total {
        assert!(
            Instant::now() < deadline,
            "started={} ended={}",
            started.len(),
            ended.len()
        );
        launcher.turn(Duration::from_millis(5)).unwrap();
        for ev in launcher.take_events() {
            match ev {
                Event::Launched(c, Phase::Started) => {
                    assert!(started.insert(c), "duplicate Started");
                    if started.len() == total {
                        std::io::Write::write_all(&mut release, &vec![1; total]).unwrap();
                    }
                }
                Event::Answered(c, _) => {
                    assert!(started.contains(&c), "Answered before Started for {c:?}");
                }
                Event::Ended(c, _) => {
                    assert!(started.contains(&c), "Ended before Started for {c:?}");
                    assert!(ended.insert(c), "duplicate Ended");
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }
    }
}

#[test]
fn old_readiness_batch_cannot_fire_a_replacement_watch() {
    use super::ready::{READ, Readiness, ReadyEvent};
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    let poll = Readiness::new().unwrap();
    let (slot, mut first) = UnixStream::pair().unwrap();
    let previous = poll.watch(slot.as_raw_fd(), READ).unwrap();
    first.write_all(b"old").unwrap();
    let mut events = [ReadyEvent::EMPTY; 4];
    let count = poll
        .wait(Some(Duration::from_secs(1)), &mut events)
        .unwrap();
    assert!(previous.fired(&events[..count]));
    drop(previous);

    let (next, mut second) = UnixStream::pair().unwrap();
    // SAFETY: both descriptors are ours. The slot now owns a duplicate of the
    // successor socket at the same number that produced the saved event.
    assert_eq!(
        unsafe { libc::dup2(next.as_raw_fd(), slot.as_raw_fd()) },
        slot.as_raw_fd()
    );
    let successor = poll.watch(slot.as_raw_fd(), READ).unwrap();
    assert!(
        !successor.fired(&events[..count]),
        "retired readiness reached the successor"
    );
    second.write_all(b"new").unwrap();
    let count = poll
        .wait(Some(Duration::from_secs(1)), &mut events)
        .unwrap();
    assert!(successor.fired(&events[..count]));
}

#[test]
fn pending_kill_cannot_confirm_an_image_that_never_executed() {
    use super::session::{End, Status};
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let bad = script(work, "unexecutable-delay-5000ms", "exit 0", false);
    let next = script(work, "next", "exec sleep 30", true);
    let mut launcher = Launcher::new(work, Lifecycle::Leader, || {
        Ok(TestImages {
            paths: vec![bad, next],
        })
    })
    .unwrap();
    let group = grp("pending-kill");
    launcher.handle(Request::Bind(group.clone(), "127.0.0.1:0".into()));
    launcher.take_events();
    let child = serving_child(group.clone(), 1);
    launcher.handle(start_req(
        group.clone(),
        0,
        Mode::Serving(1, serve(1, None)),
    ));
    launcher.handle(Request::Kill(child.clone()));
    let end = End {
        status: Status::Unconfirmed,
        report: None,
        readable: false,
        oom_kills: None,
    };
    let reply = launcher.wait_start_reply(&child);
    assert!(launcher.take_events().is_empty());
    let inventory = launcher.ask_request(Request::Hello);
    if crate::host::spawn::PENDING_EXEC {
        assert_eq!(reply, Event::Ended(child.clone(), end.clone()));
        assert!(matches!(&inventory[..], [Event::Inventory(children, _, _)]
            if matches!(&children[..], [state] if state.child == child && state.phase == Phase::Exited(end))));
    } else {
        assert!(matches!(reply, Event::Refused(c, Refusal::Spawn(_)) if c == child));
        assert_eq!(inventory, [Event::Inventory(vec![], vec![], vec![])]);
    }
    let next = serving_child(group.clone(), 2);
    assert_eq!(
        launcher.ask_request(start_req(group, 1, Mode::Serving(2, serve(2, None)))),
        [Event::Launched(next, Phase::Started)]
    );
}

#[test]
fn launch_resolves_launched_recipe_and_refuses_missing_recipe() {
    use super::session::{InstallKind, Launch, Mode, Refusal, Request};
    use super::supervision::ChildSupervisor;

    struct RecipeImages {
        ok: PathBuf,
        recipes: [Option<[u8; 32]>; 3],
    }

    impl Images for RecipeImages {
        fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
            let recipe = *self.recipes.get(assembly[0] as usize).ok_or("no image")?;
            Ok(Image {
                sealed: Vec::new(),
                artifact: Artifact::Executable {
                    path: self.ok.clone(),
                    file: ImageFile::Script,
                },
                services: Default::default(),
                digest: [assembly[0]; 32],
                assembly,
                recipe,
                n_place: 1 << 16,
                place: true,
                prefix: Vec::new(),
                recording: false,
                edge: None,
                env: None,
            })
        }

        fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
            self.resolve(digest)
        }

        fn collect(
            &self,
            _: &BTreeSet<[u8; 32]>,
            _: &dyn Fn(hirsel_core_driver::code_admission::ObjectKey) -> bool,
            _: &mut dyn FnMut(),
        ) -> std::io::Result<u64> {
            Ok(0)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let ok = script(work, "ok", "exec sleep 30", true);
    let r1 = [0x11; 32];
    let r2 = [0x22; 32];
    let images = RecipeImages {
        ok: ok.clone(),
        recipes: [Some(r1), Some(r2), None],
    };

    // 1. Serving and ClassInstall resolve R from Launch.assembly's record and refuse mismatch/missing R.
    for (idx, expected) in [(0u8, r1), (1u8, r2)] {
        let asm = [idx; 32];
        let image = images.resolve(asm).unwrap();
        let mut serving = Launch {
            group: grp("g"),
            assembly: asm.to_vec(),
            args: Vec::new(),
            mode: Mode::Serving(1, serve(1, None)),
            recording: None,
            assets: None,
            place: None,
            seat: None,
            memory: None,
        };
        assert!(ChildSupervisor::check_launched_recipe(&serving, asm, &image).is_ok());
        ChildSupervisor::apply_launched_recipe(&mut serving, &image);
        assert!(matches!(serving.mode, Mode::Serving(1, ref s) if s.recipe == Some(expected)));

        let mut class_install = Launch {
            mode: Mode::Install(
                1,
                InstallKind::Class {
                    activation: 1,
                    store: (1, 2),
                    binding: vec![1; 32],
                    candidate: vec![2; 32],
                    horizon: Vec::new(),
                    recipe: None,
                },
                Vec::new(),
            ),
            ..serving.clone()
        };
        assert!(ChildSupervisor::check_launched_recipe(&class_install, asm, &image).is_ok());
        ChildSupervisor::apply_launched_recipe(&mut class_install, &image);
        assert!(matches!(
            class_install.mode,
            Mode::Install(1, InstallKind::Class { recipe, .. }, _) if recipe == Some(expected)
        ));

        let wrong = [0xff; 32];
        let mut mismatched = serving;
        if let Mode::Serving(_, ref mut s) = mismatched.mode {
            s.recipe = Some(wrong);
        }
        assert!(ChildSupervisor::check_launched_recipe(&mismatched, asm, &image).is_err());
    }

    // 2. An assembly record with no R is refused at launch (no fallback) and releases the Store claim.
    let mut launcher = Launcher::new(work, Lifecycle::Leader, || {
        Ok(RecipeImages {
            ok: ok.clone(),
            recipes: [Some(r1), Some(r2), None],
        })
    })
    .unwrap();
    let group = grp("recipe-law");
    launcher.handle(Request::Bind(group.clone(), "127.0.0.1:0".into()));
    launcher.take_events();
    let no_r_child = serving_child(group.clone(), 1);
    let refused = launcher.ask_request(start_req(
        group.clone(),
        2,
        Mode::Serving(1, serve(1, None)),
    ));
    assert!(
        matches!(&refused[..], [Event::Refused(c, Refusal::Image(why))] if c == &no_r_child && why.contains("no recipe")),
        "expected missing-recipe refusal, got {refused:?}"
    );
    // Claim was released: a subsequent launch of assembly 0 (with R1) starts cleanly.
    let valid_child = serving_child(group.clone(), 2);
    assert_eq!(
        launcher.ask_request(start_req(group, 0, Mode::Serving(2, serve(1, None)))),
        [Event::Launched(valid_child.clone(), Phase::Started)]
    );
    launcher.handle(Request::Kill(valid_child));
}
