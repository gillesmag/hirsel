#[test]
fn standalone_fleet_seat_is_refused_before_pack_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let launcher =
        Launcher::new(&state, Leader, || Ok(Modules(images(dir.path(), &[""])))).unwrap();
    let mut rig = Rig { dir, launcher };
    rig.bind();
    let seat = Seat {
        endpoint: "http://127.0.0.1:9000".into(),
        region: "us-east-1".into(),
        bucket: "test".into(),
        prefix: "fleet/".into(),
    };
    rig.launcher.supervisor.bucket = Some(super::seat::Credentials::Local {
        broker: None,
        root: seat.clone(),
        material: b"synthetic-worker-key".to_vec().into(),
    });
    rig.launcher.supervise_pack_host(
        "/bin/false".into(),
        super::pack_host::WorkspaceSettings::DEFAULT,
        1,
        state,
    );
    let Request::Start(mut start) = launch(0, Mode::Serving(1, serve(0, None))) else {
        unreachable!()
    };
    start.seat = Some(seat);
    let events = rig.ask(Request::Start(start));
    assert_eq!(
        events,
        [Event::Refused(
            serving(1),
            Refusal::Unbuilt("a packed Fleet seat requires a journal slot".into())
        )]
    );
    assert!(rig.launcher.pack_host_pid().is_none());
    assert!(!rig.group_dir().exists());
}

#[test]
fn streamed_pack_start_delivers_only_seat_coordinates() {
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let launcher =
        Launcher::new(&state, Leader, || Ok(Modules(images(dir.path(), &[""])))).unwrap();
    let mut rig = Rig { dir, launcher };
    rig.bind();
    let seat = Seat {
        endpoint: "http://127.0.0.1:9000".into(),
        region: "test".into(),
        bucket: "pack".into(),
        prefix: "fleet/".into(),
    };
    rig.launcher.supervisor.bucket = Some(super::seat::Credentials::Local {
        broker: None,
        root: seat.clone(),
        material: b"synthetic-worker-key".to_vec().into(),
    });
    let helper = rig.dir.path().join("pack-host");
    fs::write(&helper, r#"#!/usr/bin/env python3
import os, socket, struct
orders = socket.socket(fileno=3)
head, fds, _, _ = socket.recv_fds(orders, 4, 16)
body = orders.recv(struct.unpack("<I", head)[0], socket.MSG_WAITALL)
assert len(fds) == 8 and body[:4] == struct.pack("<I", 1)
with os.fdopen(fds[4], "rb") as rights:
    raw = rights.read()
assert b"synthetic-worker-key" not in body + raw
wanted = bytearray([1])
for field, value in enumerate([b"http://127.0.0.1:9000", b"test", b"pack", b"fleet/"]):
    wanted += struct.pack("<QH", (3 << 32) + field, 4) + b"text" + struct.pack("<I", len(value)) + value
assert raw == wanted
open("coordinates-only", "xb").close()
"#).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervise_pack_host(
        helper,
        super::pack_host::WorkspaceSettings::DEFAULT,
        1,
        state.clone(),
    );
    let Request::Start(mut start) = launch(0, Mode::Serving(1, serve(0, None))) else {
        unreachable!()
    };
    start.seat = Some(seat);
    let launcher = &mut rig.launcher;
    let super::supervision::StartCheck::Ready(program) = launcher
        .supervisor
        .check_start(&start, &mut launcher.objects.images)
    else {
        panic!("valid seat")
    };
    let stream = || UnixStream::pair().unwrap().0;
    let journal = super::journal::SlotStreams {
        data: stream(),
        control: stream(),
        object: stream(),
    };
    let mut notices = Vec::new();
    launcher.supervisor.start_reserved(
        &launcher.poll,
        start,
        program,
        Some(journal),
        None,
        &mut notices,
    );
    launcher.apply_notices(notices);
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Refused(c, _) if *c == serving(1)))
    });
    assert!(state.join("coordinates-only").is_file());
}
