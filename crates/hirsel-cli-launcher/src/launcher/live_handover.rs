//! NET-21 L2. A Platform catalog drives a real supervisor, FD 18 broker,
//! Directory Store owners and Front. Rust owns the only client socket.
use super::*;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

fn build_fixture(dir: &Path) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let driver = root.join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap());
    let runtime = root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap());
    let inputs = dir.join("inputs.json");
    let binary = dir.join("live");
    // Build the test entry with the very same source set as the Platform laws.
    let libraries = root.join("core");
    let workspace =
        hirsel_pkg::package_workspace::Workspace::discover(&libraries.join("programs/platform"))
            .unwrap()
            .unwrap()
            .with_library_root(Some(&libraries));
    let selected = workspace.selected().unwrap().clone();
    let sources = hirsel_pkg_registry::package_sources::PackageSources::new(None).unwrap();
    let resolution =
        hirsel_pkg_registry::package_resolve::Resolution::resolve_tests(workspace, sources, true)
            .unwrap();
    let app = resolution
        .package_dir(
            &selected,
            true,
            hirsel_core_driver::installation::installed_packages,
        )
        .unwrap();
    let mut corpus = hirsel_core_driver::CheckRequest::from_app(app, Some(&libraries), dir)
        .unwrap()
        .inputs;
    // Vendored packages have in-memory sources. The driver reads a disk manifest.
    for (index, source) in corpus
        .packages
        .iter_mut()
        .flat_map(|p| &mut p.sources)
        .enumerate()
    {
        if source.disk_path().is_none() {
            let path = dir.join(format!("vendor-{index}.hirsel"));
            fs::write(&path, source.read().unwrap()).unwrap();
            source.file = path;
        }
    }
    serde_json::to_writer(fs::File::create(&inputs).unwrap(), &corpus).unwrap();
    let built = Command::new(driver)
        .current_dir(&root)
        .env("HIRSEL_NO_RESIDENT", "1")
        .args(["build", "--inputs"])
        .arg(inputs)
        .args([
            "--source-core",
            "--source-std",
            "--backend",
            "cranelift",
            "--no-debug-bundle",
            "--entry",
            "platform@1/platform/live_handover",
            "--set",
            "build.root_limit=536870912",
            "--dir",
            ".",
            "--grant",
            "Clock",
            "--grant",
            "Random",
            "--grant",
            "Tasks",
            "--grant",
            "Handover",
            "--grant",
            "Net=Listen 127.0.0.1/32 0-65535",
            "--grant",
            "Stdin",
            "--grant",
            "Stdout",
            "--runtime",
        ])
        .arg(runtime)
        .arg("-o")
        .arg(&binary)
        .status()
        .unwrap();
    assert!(built.success());
    binary
}

fn requests(stream: &mut UnixStream) -> Vec<Request> {
    let mut batch = Vec::new();
    loop {
        let mut size = [0; 4];
        stream.read_exact(&mut size).unwrap();
        let size = u32::from_le_bytes(size) as usize;
        if size == 0 {
            return batch;
        }
        assert!(size <= MAX_FRAME);
        let mut body = vec![0; size];
        stream.read_exact(&mut body).unwrap();
        batch.push(Request::decode(&body).unwrap());
    }
}

fn locked(file: &fs::File) {
    assert!(matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)));
}

fn reply(client: &mut TcpStream, version: u8, counter: u8) {
    let mut data = [0; 2];
    client.read_exact(&mut data).unwrap();
    assert_eq!(data, [version, counter]);
}

fn cutover(binary: &Path, rollback: bool) {
    let mode = if rollback { "rollback" } else { "install" };
    // Each image has its own entry. Redirect the lifecycle reply stream to
    // stdout. OLD reads control, a claimant reads the attached Front on fd 7.
    let entry = |role: &str| {
        format!(
            r#"set -eu
# The entry binds Dir to the launcher-selected group cwd and uses stdio
# for its control protocol. Consume the Place designations here.
unset HIRSEL_STORE HIRSEL_CONTROL_FD HIRSEL_RETENTION
for arg do
    case "$arg" in --hirsel-generation=*) gen=${{arg#*=}} ;; esac
done
case "$HIRSEL_HANDOVER" in
    *:cold) exec ./live cold {mode} <&4 >&4 ;;
    *:claim) exec ./live {role} {mode} "$gen" <&7 >&4 ;;
esac
exit 64"#
        )
    };
    let old = entry("old");
    let new = entry("new");
    let mut scripts = ["exit 64"; 10];
    scripts[7] = &old;
    scripts[9] = &new;
    let mut rig = rig(&scripts);
    rig.launcher.objects.images.handover_n_place = Some(1);
    rig.bind();
    let work = rig.work();
    std::os::unix::fs::symlink(binary, work.join("live")).unwrap();
    let (mut wire, peer) = UnixStream::pair().unwrap();
    wire.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut host = Command::new(binary)
        .args(["host", mode])
        .current_dir(rig.dir.path())
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(
            peer.try_clone().unwrap(),
        )))
        .stdout(Stdio::from(std::os::fd::OwnedFd::from(peer)))
        .spawn()
        .unwrap();

    let mut pending = VecDeque::new();
    let mut client = None;
    let mut lock = None;
    let mut identity = None;
    let mut decision = None;
    let mut held = false;
    let mut probe = None;
    let mut refused = false;
    let mut failed = false;
    let mut opened = None;
    let mut activated = None;
    let mut accepted = None;
    let selected = 'session: loop {
        for request in requests(&mut wire) {
            match &request {
                Request::Start(l) | Request::StartClaim(l) => {
                    let Mode::Serving(_, serve) = &l.mode else {
                        panic!("non-serving launch")
                    };
                    assert_eq!(serve.room, ServingRoom::Required(ResolvedRoom::Process));
                    assert_eq!(serve.store_id, identity);
                    if matches!(request, Request::StartClaim(_)) {
                        assert!(held);
                        let file: &fs::File = lock.as_ref().unwrap();
                        file.try_lock().expect("predecessor still holds Store LOCK");
                        file.unlock().unwrap();
                        let reopen = rollback && failed;
                        assert_eq!(l.assembly, [if reopen { 7 } else { 9 }; 32]);
                        assert_eq!(serve.activation, if reopen { 1 } else { 2 });
                        if rollback && !reopen {
                            assert!(probe.replace(l.child()).is_none());
                        }
                    } else {
                        assert!(!held && l.child() == serving(1) && l.assembly == [7; 32]);
                    }
                }
                Request::Command(child, HostCommand::Cutover(..)) => {
                    assert_eq!(*child, serving(1));
                    let port = work.join("port");
                    let events = rig.until(|events| {
                        !events.is_empty() || fs::metadata(&port).is_ok_and(|f| f.len() == 2)
                    });
                    assert!(events.is_empty(), "{events:?}");
                    let port = u16::from_le_bytes(fs::read(port).unwrap().try_into().unwrap());
                    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(10)))
                        .unwrap();
                    socket.write_all(&[17]).unwrap();
                    reply(&mut socket, 1, 17);
                    client = Some(socket);
                    let file = fs::File::open(work.join("LOCK")).unwrap();
                    locked(&file);
                    lock = Some(file);
                }
                Request::ExportToEscrow(owner, 2, hash) => {
                    assert!(client.is_some() && *owner == serving(1) && *hash == [9; 32]);
                }
                Request::ClaimEscrow(child, 2) => {
                    assert_eq!(Some(child), opened.as_ref());
                    assert_eq!(failed, rollback);
                    locked(lock.as_ref().unwrap());
                }
                Request::Command(child, HostCommand::StoreAccepted) if *child != serving(1) => {
                    assert_eq!(Some(child), activated.as_ref());
                    accepted = Some(child.clone());
                }
                Request::SelectServing(child, generation) if *child != serving(1) => {
                    assert_eq!(Some(child), accepted.as_ref());
                    assert_eq!(*child, serving(*generation));
                    let serving_child = serving(*generation);
                    assert!(rig.ask(request).is_empty());
                    break 'session serving_child;
                }
                _ => {}
            }
            pending.extend(rig.ask(request));
        }
        if pending.is_empty() {
            pending.extend(rig.until(|events| !events.is_empty()));
        }
        let event = pending.pop_front().unwrap();
        match &event {
            Event::Placed(child, HostReply::Opened(ready)) => {
                let id = (ready.store_hi, ready.store_lo);
                if *child == serving(1) {
                    assert_eq!(ready.version, 1);
                    identity = Some(id);
                } else {
                    assert_eq!(Some(id), identity);
                    assert_eq!(ready.version, if rollback { 1 } else { 2 });
                    assert_eq!(failed, rollback);
                    opened = Some(child.clone());
                }
            }
            Event::HandoverEnded(child, end, 2, HandoverDecision::Held(1)) => {
                assert_eq!(*child, serving(1));
                assert_eq!(end.status, Status::Code(0));
                assert_eq!(
                    decision,
                    Some(if rollback {
                        HostReply::Uncertain
                    } else {
                        HostReply::Installed(2, true)
                    })
                );
                held = true;
                // No serving process exists. The peer bytes must survive both
                // the new launch and, on refusal, its exit and OLD's reopen.
                client.as_mut().unwrap().write_all(&[23]).unwrap();
                let ingress = work.join("ingress");
                fs::write(&ingress, format!("{ROUTED_INGRESS}\ncontrol.recv(1)\n")).unwrap();
                fs::set_permissions(&ingress, fs::Permissions::from_mode(0o755)).unwrap();
                rig.launcher
                    .supervise_ingress(
                        ingress,
                        work.clone(),
                        None,
                        vec![],
                        crate::launcher::ingress::WAKE_WAITERS,
                    )
                    .unwrap();
            }
            Event::Placed(child, HostReply::Current(1, _)) => {
                assert_eq!(Some(child), probe.as_ref());
                refused = true;
            }
            Event::Ended(child, end) => {
                assert!(refused && Some(child) == probe.as_ref(), "{event:?}");
                assert_eq!(end.status, Status::Code(42));
                failed = true;
            }
            Event::HandoverClaimed(child, 2, 1) => {
                assert_eq!(Some(child), opened.as_ref());
                activated = Some(child.clone());
            }
            Event::CutoverResult(child, _, result) => {
                assert_eq!(*child, serving(1));
                assert!(decision.replace(result.clone()).is_none());
            }
            Event::Launched(_, Phase::Started) => {}
            _ => panic!("unexpected launcher event {event:?}"),
        }
        write_frame(&mut wire, &event).unwrap();
    };
    drop(wire);
    assert!(host.wait().unwrap().success());
    let mut socket = client.unwrap();
    let version = if rollback { 1 } else { 2 };
    // The serving child waits for the ingress generation on fd 7 before
    // processing even the request buffered while the socket was in escrow.
    socket.set_nonblocking(true).unwrap();
    let events = rig.until(|events| !events.is_empty() || socket.peek(&mut [0]).is_ok());
    assert!(events.is_empty(), "{events:?}");
    socket.set_nonblocking(false).unwrap();
    reply(&mut socket, version, 40);
    socket.write_all(&[9]).unwrap();
    reply(&mut socket, version, 49);
    let events = rig.until(|events| ended(events, &selected));
    assert!(
        events.iter().any(
            |e| matches!(e, Event::Ended(c, end) if c == &selected && end.status == Status::Code(0))
        ),
        "{events:?}"
    );
    lock.unwrap().try_lock().unwrap();
}

#[test]
fn store_tcp_across_reap_and_failed_candidate() {
    crate::openat2_required::require();
    let work = tempfile::tempdir().unwrap();
    let binary = build_fixture(work.path());
    // Repeat in fresh groups, including the transition back to a clean deploy.
    for rollback in [false, true, false, true] {
        cutover(&binary, rollback);
    }
}
