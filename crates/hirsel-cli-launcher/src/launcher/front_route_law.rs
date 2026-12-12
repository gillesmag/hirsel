const ROUTED_INGRESS: &str = r#"#!/usr/bin/env python3
import os, socket, struct
_, rights, control = os.environ["HIRSEL_INGRESS"].split(":")
rights = socket.socket(fileno=int(rights))
control = socket.socket(fileno=int(control))
challenge = rights.recv(64)
rights.send(b"\x01\x03" + challenge[2:])
record, fds, _, _ = socket.recv_fds(rights, 64, 4)
assert record[:2] == b"\x01\x01" and record[2:18] == challenge[6:] and len(fds) in (1, 2)
size = struct.unpack("<I", control.recv(4, socket.MSG_WAITALL))[0]
order = control.recv(size, socket.MSG_WAITALL)
assert order[:1] == b"\x01" and order[1:9] == record[18:]
generation, _, role = struct.unpack("<QQQ", order[9:33])
assert role == 0
place = socket.socket(fileno=fds[-1])
control.sendall(struct.pack("<IB", 9, 1) + order[1:9])
place.sendall(b"generation %d, rights %d, key %s" % (generation, len(fds), order[33:]))
"#;

/// A group bound with no listener (a class child, launch.md "Front route") is still
/// started, and its selected child's Front reaches the ingress with no listener right,
/// under the key that routes `/place/<key>/` to it.
#[test]
fn a_group_with_no_listener_is_attached_by_its_key_alone() {
    check_front_binding(false, None, "generation 5, rights 1, key g");
}

#[test]
fn a_dev_listener_is_attached_by_its_explicit_key() {
    check_front_binding(true, Some("runner"), "generation 5, rights 2, key runner");
    check_front_binding(true, None, "generation 5, rights 2, key ");
}

fn check_front_binding(dev: bool, key: Option<&str>, expected: &str) {
    let mut rig = rig(&["cat opened >&4\ncat <&7 > front\nexec sleep 60"]);
    let work = rig.work();
    if dev {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        rig.launcher.bind_listener(group(), listener, key);
        assert_eq!(rig.launcher.take_events(), [Event::Bound(group(), address)]);
    } else {
        assert_eq!(
            rig.ask(Request::Bind(group(), String::new())),
            [Event::Bound(group(), String::new())]
        );
    }
    let mut opened = Vec::new();
    let ready = PlaceReady {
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
        .supervise_ingress(
            ingress,
            work.clone(),
            None,
            Vec::new(),
            super::ingress::WAKE_WAITERS,
        )
        .unwrap();

    let child = serving(5);
    rig.ask(launch(0, Mode::Serving(5, serve(0, None))));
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
        let found = fs::read(work.join("front")).unwrap_or_default();
        if found == expected.as_bytes() {
            break;
        }
        assert!(
            Instant::now() < end,
            "the Front reported {:?}, expected {expected:?}",
            String::from_utf8_lossy(&found)
        );
    }
}

#[test]
fn assigned_reader_attaches_and_withdraws_without_holder_tenure() {
    const ISOLATED: &str = "HIRSEL_LAW_READER_CONFIG";
    if std::env::var_os(ISOLATED).is_none() {
        let config = tempfile::tempdir_in("/tmp").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "launcher::laws::assigned_reader_attaches_and_withdraws_without_holder_tenure",
                "--nocapture",
            ])
            .env(ISOLATED, "1")
            .env("XDG_CONFIG_HOME", config.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let mut rig = rig(&[
        SINGLE,
        r#"
test -z "$HIRSEL_STORE_FD" && test -z "$HIRSEL_HANDOVER_FD" || exit 10
case "$*" in *--hirsel-wake*) exit 11;; esac
case "$PWD" in */reader-5) ;; *) exit 12;; esac
python3 - "$@" <<'PYTHON' || exit 13
import os, sys
fd = int(os.environ['HIRSEL_SECRET_RIGHTS'].split(':')[1])
raw = os.read(fd, 65536)
assert b'sealed:fleet_reader_4' in raw
assert '--hirsel-generation=5' in sys.argv
os.write(4, open(sys.argv[-1], 'rb').read())
PYTHON
exec sleep 30"#,
    ]);
    let work = rig.work();
    let state = rig.dir.path().join("state");
    let vault = crate::sealed_store::Vault::at(&state);
    vault.init([7u8; 32]).unwrap();
    let name = "fleet_reader_4";
    let envelope = crate::sealed_store::encrypt(
        name,
        1,
        &vault.recipient().unwrap(),
        br#"{"Version":1,"AccessKeyId":"SYNTH","SecretAccessKey":"SYNTHETIC"}"#,
    )
    .unwrap();
    vault.install(name, &envelope, false).unwrap();
    rig.bind();
    let ingress = work.join("ingress");
    fs::write(
        &ingress,
        ROUTED_INGRESS
            .split("assert role == 0")
            .next()
            .unwrap()
            .to_owned()
            + r#"
assert role == 1 and generation == 5 and order[33:] == b'g' and len(fds) == 1
control.sendall(struct.pack("<IB", 9, 1) + order[1:9])
open(os.path.join(os.path.dirname(__file__), 'attached'), 'w').close()
assert control.recv(13, socket.MSG_WAITALL) == struct.pack("<IB", 9, 2) + order[1:9]
open(os.path.join(os.path.dirname(__file__), 'withdrawn'), 'w').close()
control.recv(1)
"#,
    )
    .unwrap();
    fs::set_permissions(&ingress, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher
        .supervise_ingress(
            ingress,
            work.clone(),
            None,
            Vec::new(),
            super::ingress::WAKE_WAITERS,
        )
        .unwrap();
    let mut read = Vec::new();
    read.extend(7u64.to_le_bytes());
    read.extend(8u64.to_le_bytes());
    read.extend(32u32.to_le_bytes());
    read.extend([3; 32]);
    read.extend(1u32.to_le_bytes());
    read.extend(65536u64.to_le_bytes());
    read.extend([0; 9]); // empty prepared, no witness, no claim
    let mut opened = Vec::new();
    write_frame(
        &mut opened,
        &HostReply::Opened(PlaceReady {
            version: 1,
            store_hi: 7,
            store_lo: 8,
            release: vec![4; 32],
            ready_ns: 1,
            ingress_sockets: 2,
            read,
            describe: Vec::new(),
        }),
    )
    .unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    assert_eq!(
        rig.ask(launch(0, Mode::Serving(5, serve(1, None)))),
        [Event::Launched(serving(5), Phase::Started)]
    );
    let Request::Start(mut start) = launch(1, Mode::Reader(5, 0)) else {
        unreachable!()
    };
    let reader = start.child();
    start.args = vec![work.join("opened").display().to_string()];
    start.place = Some((3, 1));
    start.memory = Some(268435456);
    start.seat = Some((
        Seat {
            endpoint: "http://127.0.0.1:42".into(),
            region: "us-east-1".into(),
            bucket: "drill".into(),
            prefix: "fleet/place/4/".into(),
        },
        "tenant".into(),
    ));
    assert_eq!(
        rig.ask(Request::Start(start.clone())),
        [Event::Refused(reader.clone(), Refusal::Mismatch)]
    );
    // The credentials for Place 4 cannot be used to launch a reader of 3.
    let mut other = start.clone();
    other.seat.as_mut().unwrap().0.prefix = "fleet/place/3/".into();
    assert!(matches!(rig.ask(Request::Start(other)).as_slice(),
        [Event::Refused(c, Refusal::Spawn(_))] if c == &reader));
    start.place = Some((4, 1));
    assert_eq!(
        rig.ask(Request::Start(start)),
        [Event::Launched(reader.clone(), Phase::Started)]
    );
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &reader))
    });
    assert!(!work.join("attached").exists());
    rig.ask(Request::Command(reader.clone(), HostCommand::StoreAccepted));
    rig.until(|_| work.join("attached").exists());
    rig.ask(Request::Stop(reader.clone()));
    rig.until(|events| ended(events, &reader) && work.join("withdrawn").exists());
    rig.ask(Request::Acknowledge(reader));
    assert_eq!(
        rig.ask(launch(0, Mode::Serving(6, serve(1, None)))),
        [Event::Refused(serving(6), Refusal::Held)]
    );
    rig.ask(Request::Kill(serving(5)));
    rig.until(|e| ended(e, &serving(5)));
}
