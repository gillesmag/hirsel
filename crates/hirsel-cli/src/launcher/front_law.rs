/// A stand-in ingress Execution (launch.md "Ingress rights"): it answers the challenge,
/// takes one transfer, serves one client of the listener it was given through the Place
/// stream it was given, and exits when that client leaves.
pub(super) const INGRESS: &str = r#"#!/usr/bin/env python3
import os, socket, struct
_, rights, control = os.environ["HIRSEL_INGRESS"].split(":")
rights = socket.socket(fileno=int(rights))
control = socket.socket(fileno=int(control))
challenge = rights.recv(64)
assert challenge[:2] == b"\x01\x02" and len(challenge) == 22
assert struct.unpack("<I", challenge[2:6])[0] == os.getpid()
rights.send(b"\x01\x03" + challenge[2:])
record, fds, _, _ = socket.recv_fds(rights, 64, 4)
assert record[:2] == b"\x01\x01" and record[2:18] == challenge[6:] and len(fds) == 2
size = struct.unpack("<I", control.recv(4, socket.MSG_WAITALL))[0]
order = control.recv(size, socket.MSG_WAITALL)
assert order[:1] == b"\x01" and order[1:9] == record[18:] and len(order) >= 25
generation, sockets = struct.unpack("<QQ", order[9:25])
listener = socket.socket(fileno=fds[0])
place = socket.socket(fileno=fds[1])
control.sendall(struct.pack("<IB", 9, 1) + order[1:9])
client, _ = listener.accept()
place.sendall(b"generation %d, sockets %d: " % (generation, sockets) + client.recv(5, socket.MSG_WAITALL))
client.recv(1)
"#;

/// The serving child holds no listener. Its Front end and a duplicate of the group's
/// listener reach the ingress only after the child is selected with an accepted Store,
/// under the child's generation, and the child is stopped when that ingress is lost.
#[test]
fn selected_accepted_child_is_served_through_the_ingress() {
    use std::io::Write as _;
    // The child outlives its Front stream, so only the launcher's signal ends it.
    let mut rig = rig(&["cat opened >&4\ncat <&7 > front\nexec sleep 60"]);
    let work = rig.work();
    let address = rig.bind();
    let mut opened = Vec::new();
    let ready = PlaceReady {
        archive: None,
        version: 0,
        store_hi: 0,
        store_lo: 0,
        release: vec![4; 32],
        ready_ns: 1,
        ingress_sockets: 413,
        read: Vec::new(),
        describe: Vec::new(),
    };
    write_frame(&mut opened, &HostReply::Opened(ready)).unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    let ingress = work.join("ingress");
    fs::write(&ingress, INGRESS).unwrap();
    fs::set_permissions(&ingress, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher
        .supervise_ingress(ingress, work.clone(), None, Vec::new())
        .unwrap();

    let child = serving(3);
    rig.ask(launch(0, &work, Mode::Serving(3, serve(0, None))));
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &child))
    });
    let mut client = TcpStream::connect(address).unwrap();
    client.write_all(b"hello").unwrap();
    let served = |rig: &mut Rig| {
        for _ in 0..10 {
            rig.launcher.turn(Duration::from_millis(20)).unwrap();
        }
        fs::read(work.join("front")).unwrap_or_default()
    };
    rig.ask(Request::SelectServing(child.clone(), 3));
    assert!(
        served(&mut rig).is_empty(),
        "served before its Store was accepted"
    );
    rig.ask(Request::Command(child.clone(), HostCommand::StoreAccepted));
    let end = Instant::now() + Duration::from_secs(10);
    while served(&mut rig) != b"generation 3, sockets 413: hello" {
        assert!(Instant::now() < end, "the Front never reached the ingress");
    }

    drop(client);
    let events = rig.until(|e| ended(e, &child));
    let status = events.iter().find_map(|e| match e {
        Event::Ended(c, end) if c == &child => Some(end.status),
        _ => None,
    });
    assert_eq!(status, Some(Status::Signal(libc::SIGTERM)));
}

/// A real ingress enforces the declared socket count and answers excess requests with
/// a funded refusal. The fixture answers each Open with its session number.
#[test]
fn declared_front_admission() {
    use super::dev::{self, Open};
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener};
    use std::os::fd::AsRawFd;
    use std::process::Command;

    const SOCKETS: u64 = 260;
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let child = work.join("place");
    fs::write(
        &child,
        r#"#!/usr/bin/env python3
import socket, struct
from pathlib import Path

control = socket.socket(fileno=4)
front = socket.socket(fileno=7)
control.sendall(Path("opened").read_bytes())
front.sendall(struct.pack("<III", 8, 0, 0))  # Routes([])
while True:
    header = front.recv(4, socket.MSG_WAITALL)
    if not header:
        break
    frame = front.recv(struct.unpack("<I", header)[0], socket.MSG_WAITALL)
    if frame[:4] == bytes(4):  # Open
        session, = struct.unpack_from("<Q", frame, 4)
        # Frames([(session, 8)], session.to_le_bytes())
        reply = struct.pack("<IIQQIQ", 3, 1, session, 8, 8, session)
        front.sendall(struct.pack("<I", len(reply)) + reply)
        # Read through the request head so a disconnected client releases its slot.
        credit = struct.pack("<IQQ", 1, session, 4096)
        front.sendall(struct.pack("<I", len(credit)) + credit)
"#,
    )
    .unwrap();
    fs::set_permissions(&child, fs::Permissions::from_mode(0o755)).unwrap();
    let declare = |sockets_max| {
        let ready = PlaceReady {
            archive: None,
            version: 0,
            store_hi: 0,
            store_lo: 0,
            release: vec![4; 32],
            ready_ns: 1,
            ingress_sockets: sockets_max,
            read: Vec::new(),
            describe: Vec::new(),
        };
        write_frame(
            &mut fs::File::create(work.join("opened")).unwrap(),
            &HostReply::Opened(ready),
        )
        .unwrap();
    };
    declare(SOCKETS);
    let host = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_HOST").unwrap())
        .join("platform_main")
        .canonicalize()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let store = fs::File::open(work).unwrap();
    let mut ingress = dev::DevIngress::start(Some(&host), work, None).unwrap();
    let timing = crate::launch_settings::DevTiming::resolve(&mut Default::default(), None).unwrap();
    let mut open = || {
        dev::open(
            Command::new(&child),
            work,
            (&mut ingress, &listener, 1),
            work,
            store.as_raw_fd(),
            |_| Ok(()),
            timing,
            None,
            None,
            None,
            || false,
        )
        .unwrap()
    };
    let Open::Ready(active, _) = open() else {
        panic!("Front attachment failed")
    };
    let request = |target: &str| {
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(client, "GET {target} HTTP/1.1\r\nHost: local\r\n\r\n").unwrap();
        client
    };
    let expect_session = |client: &mut TcpStream, session| {
        let mut response = [0; 8];
        client
            .read_exact(&mut response)
            .unwrap_or_else(|e| panic!("socket {session}: {e}"));
        assert_eq!(u64::from_le_bytes(response), session);
    };
    let mut held = Vec::new();
    for session in 1..=SOCKETS {
        let mut client = request("/held");
        expect_session(&mut client, session);
        held.push(client);
    }
    let mut refusal = String::new();
    request("/overflow").read_to_string(&mut refusal).unwrap();
    assert_eq!(
        refusal,
        "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );

    // Let the Front observe the disconnect and close its side before retrying.
    let mut released = held.pop().unwrap();
    released.shutdown(Shutdown::Write).unwrap();
    assert_eq!(released.read(&mut [0]).unwrap(), 0);

    // The retry opens the first Place exchange after the original 260.
    expect_session(&mut request("/overflow"), SOCKETS + 1);
    drop((held, active));

    // The distributed host's 1 GiB root fits this declaration with compact idle seats.
    declare(10_000);
    let Open::Ready(_large, _) = open() else {
        panic!("the 10,000-seat Front did not fit the host root")
    };
    expect_session(&mut request("/large"), 1);
}

/// A stand-in ingress that takes one transfer of a group with no listener: the datagram
/// carries the Place stream alone, and the Attach names the group's key.
const ROUTED_INGRESS: &str = r#"#!/usr/bin/env python3
import os, socket, struct
_, rights, control = os.environ["HIRSEL_INGRESS"].split(":")
rights = socket.socket(fileno=int(rights))
control = socket.socket(fileno=int(control))
challenge = rights.recv(64)
rights.send(b"\x01\x03" + challenge[2:])
record, fds, _, _ = socket.recv_fds(rights, 64, 4)
assert record[:2] == b"\x01\x01" and record[2:18] == challenge[6:] and len(fds) == 1
size = struct.unpack("<I", control.recv(4, socket.MSG_WAITALL))[0]
order = control.recv(size, socket.MSG_WAITALL)
assert order[:1] == b"\x01" and order[1:9] == record[18:]
generation, _ = struct.unpack("<QQ", order[9:25])
place = socket.socket(fileno=fds[0])
control.sendall(struct.pack("<IB", 9, 1) + order[1:9])
place.sendall(b"routed %d below /place/%s/" % (generation, order[25:]))
"#;

/// A group bound with no listener (a class child, launch.md "Front route") is still
/// started, and its selected child's Front reaches the ingress with no listener right,
/// under the key that routes `/place/<key>/` to it.
#[test]
fn a_group_with_no_listener_is_attached_by_its_key_alone() {
    let mut rig = rig(&["cat opened >&4\ncat <&7 > front\nexec sleep 60"]);
    let work = rig.work();
    assert_eq!(
        rig.ask(Request::Bind(group(), String::new())),
        [Event::Bound(group(), String::new())]
    );
    let mut opened = Vec::new();
    let ready = PlaceReady {
        archive: None,
        version: 0,
        store_hi: 0,
        store_lo: 0,
        release: vec![4; 32],
        ready_ns: 1,
        ingress_sockets: 2,
        read: Vec::new(),
        describe: Vec::new(),
    };
    write_frame(&mut opened, &HostReply::Opened(ready)).unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    let ingress = work.join("ingress");
    fs::write(&ingress, ROUTED_INGRESS).unwrap();
    fs::set_permissions(&ingress, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher
        .supervise_ingress(ingress, work.clone(), None, Vec::new())
        .unwrap();

    let child = serving(5);
    rig.ask(launch(0, &work, Mode::Serving(5, serve(0, None))));
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &child))
    });
    rig.ask(Request::SelectServing(child.clone(), 5));
    rig.ask(Request::Command(child.clone(), HostCommand::StoreAccepted));
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
        if fs::read(work.join("front")).unwrap_or_default() == b"routed 5 below /place/g/" {
            break;
        }
        assert!(Instant::now() < end, "the Front never reached the ingress");
    }
}

/// A stand-in Telemetry Unit (launch.md "The Telemetry Unit"): it answers the ingress
/// challenge under `HIRSEL_TELEMETRY`, and for each transfer checks that the region's
/// header is the `Attach` geometry, writes a word after the header, records the
/// process kind and name, and answers `Attached`.
const UNIT: &str = r#"#!/usr/bin/env python3
import mmap, os, socket, struct
_, rights, control = os.environ["HIRSEL_TELEMETRY"].split(":")
rights = socket.socket(fileno=int(rights))
control = socket.socket(fileno=int(control))
challenge = rights.recv(64)
assert challenge[:2] == b"\x01\x02" and len(challenge) == 22
assert struct.unpack("<I", challenge[2:6])[0] == os.getpid()
rights.send(b"\x01\x03" + challenge[2:])
attached = []
while True:
    record, fds, _, _ = socket.recv_fds(rights, 64, 4)
    assert record[:2] == b"\x01\x01" and record[2:18] == challenge[6:]
    assert len(record) == 26 and len(fds) == 1
    size = struct.unpack("<I", control.recv(4, socket.MSG_WAITALL))[0]
    order = control.recv(size, socket.MSG_WAITALL)
    assert order[:1] == b"\x01" and order[1:9] == record[18:]
    region = mmap.mmap(fds[0], 0)
    assert region[:48] == order[9:57]
    region[48:56] = b"telemetr"
    attached.append("%d %s" % (order[57], order[58:].decode()))
    with open("attached", "w") as f:
        f.write("\n".join(attached))
    control.sendall(struct.pack("<IB", 9, 1) + order[1:9])
"#;

/// A serving child that reports whether it inherited a sink region from the launcher
/// and, when it did, waits to read the Unit's word through it.
const SINK_CHILD: &str = r#"import mmap, os, time
sink = os.environ.get("HIRSEL_TELEMETRY_SINK")
if sink is None:
    seen = "none"
else:
    assert sink == "%d:5" % os.getppid(), sink
    region = mmap.mmap(5, 0)
    while region[48:56] != b"telemetr":
        time.sleep(0.01)
    seen = "read"
with open("sink.part", "w") as f:
    f.write(seen)
os.rename("sink.part", "sink")
"#;

/// The launcher derives the Unit's grants from `host.telemetry` as the spec's table
/// states them, builds the toolchain package's keyed entry with exactly those, starts the
/// Unit, and hands it the region of a serving child started afterwards: the same memory
/// the child reads. Without an endpoint no Unit is built and no child gets a region.
#[test]
fn telemetry_unit_gets_derived_grants_and_each_serving_childs_region() {
    for endpoint in [Some("https://otel.example:4318"), None] {
        let mut rig = rig(&["exec python3 child.py"]);
        let work = rig.work();
        rig.bind();
        fs::write(work.join("child.py"), SINK_CHILD).unwrap();
        let unit = work.join("unit");
        fs::write(&unit, UNIT).unwrap();
        fs::set_permissions(&unit, fs::Permissions::from_mode(0o755)).unwrap();
        let compiler = work.join("compiler");
        let stub = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{work}/build'\n\
             while [ $# -gt 0 ]; do\n\
             if [ \"$1\" = -o ]; then cp '{work}/unit' \"$2\"; fi\n\
             shift\ndone\n",
            work = work.display()
        );
        fs::write(&compiler, stub).unwrap();
        fs::set_permissions(&compiler, fs::Permissions::from_mode(0o755)).unwrap();
        let settings = endpoint.map(
            |endpoint| hirsel_config_schema::host_v1::TelemetrySettings {
                endpoint: Some(endpoint.into()),
                header: None,
                credential: Some("env:OTEL_KEY".into()),
                unit_sinks: None,
                tied_sinks: None,
                ring_bytes: None,
                open_spans: None,
                cells: None,
                memory_bytes: None,
                batch_bytes: None,
                interval_ms: None,
            },
        );
        rig.launcher
            .supervise_telemetry(
                hirsel_compiler_id::IDENTITY,
                settings.as_ref(),
                compiler,
                work.clone(),
            )
            .unwrap();

        rig.ask(launch(0, &work, Mode::Serving(3, serve(0, None))));
        let end = Instant::now() + Duration::from_secs(20);
        while !work.join("sink").exists() {
            assert!(
                Instant::now() < end,
                "the serving child never read its region"
            );
            rig.launcher.turn(Duration::from_millis(20)).unwrap();
        }
        let seen = fs::read_to_string(work.join("sink")).unwrap();
        let build = fs::read_to_string(work.join("build")).ok();
        if endpoint.is_none() {
            assert_eq!(seen, "none");
            assert_eq!(build, None, "a Unit was built without an endpoint");
            continue;
        }
        assert_eq!(seen, "read");
        let build: Vec<&str> = build.as_deref().unwrap().lines().collect();
        let after = |flag: &str| -> Vec<&str> {
            build
                .windows(2)
                .filter(|pair| pair[0] == flag)
                .map(|pair| pair[1])
                .collect()
        };
        assert_eq!(&build[..2], ["build", "telemetry@1"]);
        assert_eq!(after("--entry"), ["telemetry@1/exporter/main_keyed"]);
        let mut grants = after("--grant");
        grants.sort_unstable();
        assert_eq!(
            grants,
            [
                "Clock",
                "Net=Resolve otel.example;Connect 0.0.0.0/0 4318-4318;Connect ::/0 4318-4318;\
                 Tls otel.example 4318-4318 System",
                "Secret:key=env:OTEL_KEY to otel.example",
                "Tasks",
            ]
        );
        for _ in 0..10 {
            rig.launcher.turn(Duration::from_millis(20)).unwrap();
        }
        // One Attach, for a dedicated child (the second process kind) of group `g`.
        assert_eq!(fs::read_to_string(work.join("attached")).unwrap(), "2 g");
    }
}

// Provision ciphertext fixtures for the host that runs the child launcher.
fn test_edge_store(work: &Path) -> (crate::sealed_store::Vault, [u8; 32]) {
    let store = crate::sealed_store::Vault::at(work);
    store
        .init(hirsel_core_net::host_envelope::public(&[37; 32]).unwrap())
        .unwrap();
    let recipient = store.recipient().unwrap();
    (store, recipient)
}

fn install_test_generation(
    store: &crate::sealed_store::Vault,
    recipient: &[u8; 32],
    generation: u32,
    byte: u8,
) {
    let name = format!("edge.{generation}");
    let ciphertext = crate::sealed_store::encrypt(&name, 1, recipient, &[byte; 32]).unwrap();
    store.install(&name, &ciphertext, false).unwrap();
}

/// A stand-in ingress that records every control order (kind, word, body) it receives to
/// `orders.log`, answers Attach with Attached, and exits after seeing `exit_after` orders
/// on its first run (writing its PID to `pids.log`).
const ROUTES_INGRESS: &str = r#"#!/usr/bin/env python3
import os, socket, struct
parent, descriptor = map(int, os.environ["HIRSEL_SECRET_RIGHTS"].split(":"))
assert parent == os.getppid()
with os.fdopen(descriptor, "rb") as f:
    record = f.read()
version, label, policy_len = struct.unpack_from("<BQH", record)
assert (version, label, policy_len) == (1, (1 << 32) | 42, 4)
assert record[11:15] == b"wrap"
assert struct.unpack_from("<I", record, 15) == (32,)
material = record[19:]
with open("pids.log", "a+") as f:
    f.seek(0)
    run = len(f.read().splitlines()) + 1
assert material == bytes([run]) * 32
_, rights, control = os.environ["HIRSEL_INGRESS"].split(":")
rights = socket.socket(fileno=int(rights))
control = socket.socket(fileno=int(control))
challenge = rights.recv(64)
rights.send(b"\x01\x03" + challenge[2:])
with open("pids.log", "a") as f:
    f.write(f"{os.getpid()}\n")
seen = 0
while True:
    head = control.recv(4, socket.MSG_WAITALL)
    if len(head) < 4:
        break
    size = struct.unpack("<I", head)[0]
    order = control.recv(size, socket.MSG_WAITALL)
    kind = order[0]
    word = struct.unpack("<Q", order[1:9])[0]
    rest = order[9:]
    if kind == 1:
        _, fds, _, _ = socket.recv_fds(rights, 64, 4)
        for fd in fds:
            os.close(fd)
        control.sendall(struct.pack("<IBQ", 9, 1, word))
    with open("orders.log", "a") as f:
        f.write(f"run={run} kind={kind} word={word} hex={rest.hex()}\n")
    seen += 1
    if run == 1 and seen >= 2:
        break
"#;

/// The launcher keeps the latest edge routes table under a raised serial, sends
/// `Routes(4, serial, table)` to a running ingress at each update, and on an ingress
/// restart sends its kept table after the challenge and before any `Attach` with no
/// request from the catalog host. Each start reads the current KEK from its source
/// (docs/spec/launch.md "The edge feed").
#[test]
fn edge_routes_reach_ingress_before_attach_and_across_restart() {
    const LAW: &str = "launcher::laws::edge_routes_reach_ingress_before_attach_and_across_restart";
    if std::env::var_os("HIRSEL_TEST_EDGE_HOST").is_none() {
        let config = tempfile::tempdir().unwrap();
        let mut child = hirsel_test_platform::process::command();
        child
            .env("HIRSEL_TEST_EDGE_HOST", "1")
            .env("XDG_CONFIG_HOME", config.path());
        hirsel_test_platform::process::run_exactly(child, LAW);
        return;
    }
    let mut rig = rig(&["cat opened >&4\nexec sleep 60"]);
    let work = rig.work();
    let _address = rig.bind();
    let mut opened = Vec::new();
    let ready = PlaceReady {
        archive: None,
        version: 0,
        store_hi: 0,
        store_lo: 0,
        release: vec![4; 32],
        ready_ns: 1,
        ingress_sockets: 2,
        read: Vec::new(),
        describe: Vec::new(),
    };
    write_frame(&mut opened, &HostReply::Opened(ready)).unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    let ingress = work.join("ingress");
    fs::write(&ingress, ROUTES_INGRESS).unwrap();
    fs::set_permissions(&ingress, fs::Permissions::from_mode(0o755)).unwrap();
    let (vault, recipient) = test_edge_store(&work);
    install_test_generation(&vault, &recipient, 42, 1);
    rig.launcher
        .supervise_ingress(ingress, work.clone(), None, vec![42])
        .unwrap();

    let read_orders = |work: &Path| {
        fs::read_to_string(work.join("orders.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };

    // Wait for run 1 to confirm, then send two EdgeRoutes tables.
    let end = Instant::now() + Duration::from_secs(10);
    while fs::read_to_string(work.join("pids.log"))
        .unwrap_or_default()
        .lines()
        .count()
        < 1
    {
        assert!(Instant::now() < end, "run 1 ingress did not start");
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    // A replacement provisioned store has a different group key for the same
    // configured generation. The next ingress start must reopen the store.
    fs::rename(work.join("sealed"), work.join("original-sealed")).unwrap();
    let (replacement, recipient) = test_edge_store(&work);
    install_test_generation(&replacement, &recipient, 42, 2);
    rig.ask(Request::EdgeRoutes(vec![0xaa, 0xbb]));
    rig.ask(Request::EdgeRoutes(vec![0xcc, 0xdd, 0xee]));
    while read_orders(&work).len() < 2 {
        assert!(
            Instant::now() < end,
            "run 1 did not receive both Routes orders"
        );
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    let first = read_orders(&work);
    assert_eq!(
        first,
        vec![
            "run=1 kind=4 word=1 hex=aabb",
            "run=1 kind=4 word=2 hex=ccddee",
        ]
    );

    // Run 1 exits after its 2nd order. Start a selected+accepted serving child BEFORE run 2
    // confirms so run 2 has both a kept routes table and a pending Attach.
    let child = serving(1);
    rig.ask(launch(0, &work, Mode::Serving(1, serve(0, None))));
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &child))
    });
    rig.ask(Request::SelectServing(child.clone(), 1));
    rig.ask(Request::Command(child, HostCommand::StoreAccepted));

    // With NO new EdgeRoutes request from the catalog host, run 2 must receive
    // Routes(4, 2, ccddee) BEFORE Attach(1, ...).
    while read_orders(&work).len() < 4 {
        assert!(
            Instant::now() < end,
            "run 2 did not receive kept Routes and Attach: {:?}",
            read_orders(&work)
        );
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    let all = read_orders(&work);
    assert_eq!(all[2], "run=2 kind=4 word=2 hex=ccddee");
    assert!(
        all[3].starts_with("run=2 kind=1 "),
        "expected Attach after Routes on restart, got {:?}",
        all
    );
}

#[test]
fn supervise_ingress_rejects_missing_edge_kek_failfast() {
    let mut rig = rig(&[]);
    let work = rig.work();
    let ingress = work.join("ingress");
    fs::write(&ingress, INGRESS).unwrap();
    fs::set_permissions(&ingress, fs::Permissions::from_mode(0o755)).unwrap();

    let error = rig
        .launcher
        .supervise_ingress(ingress, work.clone(), None, vec![9])
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    let expected = work.join("sealed").join("values").join("edge.9");
    let message = error.to_string();
    assert!(
        message.contains(&expected.display().to_string()),
        "expected missing KEK path {} in error: {message}",
        expected.display()
    );
    assert!(
        rig.launcher.supervisor.ingress_timeout().is_none(),
        "failed supervise_ingress must not arm a spinning ingress restart timer"
    );
}

/// A stand-in edge ingress that receives the shared TCP 443, TCP 80 and UDP 443
/// descriptors in one `HIRSEL_INGRESS` list (`PPID:3:4:5:6:7`), answers the rights
/// challenge, and echoes one TCP request and one UDP datagram through the Place.
const EDGE_INGRESS: &str = r#"#!/usr/bin/env python3
import os, socket, struct
parent, rights, control, https_fd, http_fd, quic_fd = map(int, os.environ["HIRSEL_INGRESS"].split(":"))
assert parent == os.getppid() and (rights, control, https_fd, http_fd, quic_fd) == (3, 4, 5, 6, 7)
rights = socket.socket(fileno=rights)
control = socket.socket(fileno=control)
challenge = rights.recv(64)
assert challenge[:2] == b"\x01\x02" and len(challenge) == 22
assert struct.unpack("<I", challenge[2:6])[0] == os.getpid()
rights.send(b"\x01\x03" + challenge[2:])
https = socket.socket(fileno=https_fd)
http = socket.socket(fileno=http_fd)
quic = socket.socket(fileno=quic_fd)
assert https.type == http.type == socket.SOCK_STREAM
assert quic.type == socket.SOCK_DGRAM and quic.getsockname() == https.getsockname()
record, fds, _, _ = socket.recv_fds(rights, 64, 4)
assert record[:2] == b"\x01\x01" and record[2:18] == challenge[6:] and len(fds) == 1
size = struct.unpack("<I", control.recv(4, socket.MSG_WAITALL))[0]
order = control.recv(size, socket.MSG_WAITALL)
assert order[:1] == b"\x01" and order[1:9] == record[18:]
place = socket.socket(fileno=fds[0])
control.sendall(struct.pack("<IB", 9, 1) + order[1:9])
data, peer = quic.recvfrom(64)
quic.sendto(b"pong:" + data, peer)
client, _ = https.accept()
tcp_data = client.recv(4, socket.MSG_WAITALL)
client.sendall(b"tcp:" + tcp_data)
place.sendall(b"udp=" + data + b",tcp=" + tcp_data)
"#;

/// The edge UDP :443 socket travels in the same `HIRSEL_INGRESS` descriptor list beside
/// the TCP listeners and reaches the Place under the same rights challenge.
#[test]
fn edge_udp_reaches_ingress_under_same_rights_rule_as_tcp() {
    use std::io::{self, Read as _, Write as _};
    let mut rig = rig(&["cat opened >&4\ncat <&7 > front\nexec sleep 60"]);
    let work = rig.work();
    assert_eq!(
        rig.ask(Request::Bind(group(), String::new())),
        [Event::Bound(group(), String::new())]
    );
    let mut opened = Vec::new();
    let ready = PlaceReady {
        archive: None,
        version: 0,
        store_hi: 0,
        store_lo: 0,
        release: vec![4; 32],
        ready_ns: 1,
        ingress_sockets: 2,
        read: Vec::new(),
        describe: Vec::new(),
    };
    write_frame(&mut opened, &HostReply::Opened(ready)).unwrap();
    fs::write(work.join("opened"), opened).unwrap();

    let https = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let https_addr = https.local_addr().unwrap();
    let quic = std::net::UdpSocket::bind(https_addr).unwrap();
    let http = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let edge = super::ingress::Edge {
        https: Some(https),
        http,
        quic: Some(quic),
    };

    let ingress = work.join("ingress");
    fs::write(&ingress, EDGE_INGRESS).unwrap();
    fs::set_permissions(&ingress, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher
        .supervise_ingress(ingress, work.clone(), Some(edge), Vec::new())
        .unwrap();

    let child = serving(7);
    rig.ask(launch(0, &work, Mode::Serving(7, serve(0, None))));
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &child))
    });
    rig.ask(Request::SelectServing(child.clone(), 7));
    rig.ask(Request::Command(child.clone(), HostCommand::StoreAccepted));

    let end = Instant::now() + Duration::from_secs(10);
    // Queue one datagram on the shared socket. It must survive until the child proves
    // its challenge and receives the Place attachment; resending could mask a lost queue.
    let client_udp = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    client_udp
        .set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    client_udp.send_to(b"quic", https_addr).unwrap();
    let mut udp_reply = [0u8; 32];
    loop {
        assert!(Instant::now() < end, "edge UDP socket never answered");
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
        match client_udp.recv_from(&mut udp_reply) {
            Ok((n, from)) => {
                assert_eq!(
                    (from, &udp_reply[..n]),
                    (https_addr, b"pong:quic".as_slice())
                );
                break;
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                ()
            }
            Err(e) => panic!("edge UDP read: {e}"),
        }
    }
    let mut client_tcp = TcpStream::connect_timeout(&https_addr, Duration::from_secs(2)).unwrap();
    client_tcp
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client_tcp.write_all(b"http").unwrap();
    let mut tcp_reply = [0u8; 8];
    client_tcp.read_exact(&mut tcp_reply).unwrap();
    assert_eq!(&tcp_reply, b"tcp:http");
    while fs::read(work.join("front")).unwrap_or_default() != b"udp=quic,tcp=http" {
        assert!(Instant::now() < end, "Place never received edge UDP+TCP");
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
}

/// CERT-9 grants the entire descriptor at startup, even when it needs multiple
/// pipe writes. The watchdog bounds a launcher blocked before spawning its reader.
#[test]
fn launcher_delivers_secret_rights_larger_than_one_pipe_buffer() {
    use hirsel_config_schema::Config;
    use hirsel_config_schema::host_v1::{EdgeSettings, Host};
    use std::process::Command;
    use std::sync::Arc;

    const LAW: &str = "launcher::laws::launcher_delivers_secret_rights_larger_than_one_pipe_buffer";
    const WORK: &str = "HIRSEL_TEST_LARGE_SECRET_RIGHTS";
    if let Some(work) = std::env::var_os("HIRSEL_TEST_PROVISION_LARGE_EDGE") {
        let (vault, recipient) = test_edge_store(Path::new(&work));
        for generation in 0..700 {
            install_test_generation(&vault, &recipient, generation, 42);
        }
        return;
    }
    if let Some(work) = std::env::var_os(WORK) {
        let work = PathBuf::from(work);
        let state = super::private_dir(work.join("state")).unwrap();
        let cloudflare = work.join("cloudflare-token");
        let route53 = work.join("route53-secret");
        fs::write(&cloudflare, b"example-cloudflare-token").unwrap();
        fs::write(&route53, b"example-route53-secret").unwrap();
        let host_document = format!(
            r#"host_v1.Host(certs: Some(CertSettings(
                directory: Some("https://acme-staging-v02.api.letsencrypt.org/directory"),
                contact: Some("mailto:operator@example.org"), terms_agreed: Some(true),
                dns: Some([
                    DnsEntry(name: "--example", provider: Cloudflare(zone_id: "zone", token: File({}))),
                    DnsEntry(name: "aws", provider: Route53(hosted_zone: "ZTEST",
                        access_key_id: "AKIATEST", secret_key: File({}))),
                ]))))"#,
            serde_json::to_string(&cloudflare).unwrap(),
            serde_json::to_string(&route53).unwrap(),
        );
        let settings = Host::read(host_document.as_bytes(), Default::default()).unwrap();
        crate::launch_settings::HostPolicy::resolve(&mut Default::default(), Some(&settings))
            .unwrap();
        let script = r#"exec 2>rights.stderr
exec python3 -c '
import os, struct, sys
assert "--certs-directory=https://acme-staging-v02.api.letsencrypt.org/directory" in sys.argv
assert "--certs-contact=mailto:operator@example.org" in sys.argv
assert "--certs-terms-agreed" in sys.argv
def field(value):
    return struct.pack("<I", len(value)) + value
expected_grants = (
    struct.pack("<IQ", 2, 2 << 32)
    + field(b"--example") + struct.pack("<I", 0) + field(b"zone")
    + struct.pack("<Q", (2 << 32) | 1)
    + field(b"aws") + struct.pack("<I", 1) + field(b"ZTEST") + field(b"AKIATEST")
)
assert "--certs-dns-grants=" + expected_grants.hex() in sys.argv
assert all("example-cloudflare-token" not in arg and "example-route53-secret" not in arg
           for arg in sys.argv)
parent, descriptor = map(int, os.environ["HIRSEL_SECRET_RIGHTS"].split(":"))
assert parent == os.getppid()
with os.fdopen(descriptor, "rb") as f:
    record = f.read()
expected = b"\x01" + b"".join(
    struct.pack("<QH", (1 << 32) | generation, 4) + b"wrap" + struct.pack("<I", 32) + b"\x2a" * 32
    for generation in range(700)
)
for label, policy, material in [
    (2 << 32, b"tls_send(api.cloudflare.com)", b"example-cloudflare-token"),
    ((2 << 32) | 1, b"kdf", b"example-route53-secret"),
]:
    expected += struct.pack("<QH", label, len(policy)) + policy + field(material)
assert record == expected
open("rights_received", "x").close()
' "$@"
"#;
        let mut images = images(&work, &[script]);
        images.edge = Some(Arc::new(super::EdgeHost {
            program: images.scripts[0].clone(),
            state: work.clone(),
            settings: EdgeSettings {
                kek: (0..700).collect(),
            },
            certs: settings.certs,
        }));
        let mut launcher = Launcher::new(&state, Leader, || Ok(images)).unwrap();
        let bound = launcher.ask_request(Request::Bind(group(), "127.0.0.1:0".into()));
        let address = launcher.listener_addr(&group()).unwrap();
        assert_eq!(bound, [Event::Bound(group(), address.to_string())]);
        let mut events = launcher.ask_request(launch(0, &work, Mode::Serving(1, serve(0, None))));
        loop {
            for event in events {
                match event {
                    Event::Ended(child, end) if child == serving(1) => {
                        assert_eq!(
                            end.status,
                            Status::Code(0),
                            "{}",
                            fs::read_to_string(work.join("rights.stderr")).unwrap_or_default()
                        );
                        assert!(work.join("rights_received").is_file());
                        return;
                    }
                    Event::Refused(child, why) => panic!("launch refused for {child:?}: {why:?}"),
                    _ => {}
                }
            }
            launcher.turn(Duration::from_millis(20)).unwrap();
            events = launcher.take_events();
        }
    }

    let work = tempfile::tempdir().unwrap();
    const PROVISION: &str = "HIRSEL_TEST_PROVISION_LARGE_EDGE";
    let config = work.path().join("config");
    let mut provision = hirsel_test_platform::process::command();
    provision
        .env(PROVISION, work.path())
        .env("XDG_CONFIG_HOME", &config);
    hirsel_test_platform::process::run_exactly(provision, LAW);
    let mut launcher = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", LAW, "--nocapture"])
        .env(WORK, work.path())
        .env("XDG_CONFIG_HOME", config)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = launcher.try_wait().unwrap() {
            assert!(
                status.success(),
                "secret rights test launcher exited {status}"
            );
            break;
        }
        if Instant::now() >= deadline {
            launcher.kill().unwrap();
            launcher.wait().unwrap();
            panic!("launcher blocked while delivering the large rights descriptor");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(work.path().join("rights_received").is_file());
}

/// CERT-9: starting `certs@1` with a missing or malformed DNS-01 credential refuses the
/// launch with `Refusal::Spawn` naming the entry rather than starting ungranted.
#[test]
fn launcher_refuses_certs_start_on_missing_dns_credential() {
    use hirsel_config_schema::Config;
    use hirsel_config_schema::host_v1::{EdgeSettings, Host};
    use std::sync::Arc;

    const LAW: &str = "launcher::laws::launcher_refuses_certs_start_on_missing_dns_credential";
    const WORK: &str = "HIRSEL_TEST_MISSING_DNS_REFUSAL";
    if let Some(work) = std::env::var_os(WORK) {
        let work = PathBuf::from(work);
        let (vault, recipient) = test_edge_store(&work);
        install_test_generation(&vault, &recipient, 1, 42);
        let state = super::private_dir(work.join("state")).unwrap();
        let good_cf = work.join("good-cf-token");
        let missing_cf = work.join("missing-cf-token");
        fs::write(&good_cf, b"valid-cloudflare-token").unwrap();
        let host_document = format!(
            r#"host_v1.Host(certs: Some(CertSettings(
                directory: Some("https://acme-staging-v02.api.letsencrypt.org/directory"),
                contact: Some("mailto:operator@example.org"), terms_agreed: Some(true),
                dns: Some([
                    DnsEntry(name: "good", provider: Cloudflare(zone_id: "zone-a", token: File({}))),
                    DnsEntry(name: "missing-cf", provider: Cloudflare(zone_id: "zone-b", token: File({}))),
                ]))))"#,
            serde_json::to_string(&good_cf).unwrap(),
            serde_json::to_string(&missing_cf).unwrap(),
        );
        let settings = Host::read(host_document.as_bytes(), Default::default()).unwrap();
        let mut images = images(&work, &["touch should_not_run"]);
        images.edge = Some(Arc::new(super::EdgeHost {
            program: images.scripts[0].clone(),
            state: work.clone(),
            settings: EdgeSettings { kek: vec![1] },
            certs: settings.certs,
        }));
        let mut launcher = Launcher::new(&state, Leader, || Ok(images)).unwrap();
        let bound = launcher.ask_request(Request::Bind(group(), "127.0.0.1:0".into()));
        let address = launcher.listener_addr(&group()).unwrap();
        assert_eq!(bound, [Event::Bound(group(), address.to_string())]);
        let events = launcher.ask_request(launch(0, &work, Mode::Serving(1, serve(0, None))));
        let refused = events.iter().find_map(|event| match event {
            Event::Refused(child, Refusal::Spawn(why)) if *child == serving(1) => Some(why.clone()),
            _ => None,
        });
        let why = refused.unwrap_or_else(|| {
            panic!("expected Refusal::Spawn for missing DNS credential, got: {events:?}")
        });
        assert!(
            why.contains("host.certs.dns") && why.contains("missing-cf"),
            "refusal must name host.certs.dns and the failing entry: {why}"
        );
        assert!(
            !work.join("should_not_run").exists(),
            "certs_host must not start when a configured DNS credential is missing"
        );
        return;
    }

    let work = tempfile::tempdir().unwrap();
    let mut child = hirsel_test_platform::process::command();
    child
        .env(WORK, work.path())
        .env("XDG_CONFIG_HOME", work.path().join("config"));
    hirsel_test_platform::process::run_exactly(child, LAW);
}
