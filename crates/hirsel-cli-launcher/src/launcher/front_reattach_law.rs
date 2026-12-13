#[test]
fn serving_end_keeps_ordered_stop_in_inventory() {
    let ignoring_term = "trap '' TERM\n: > ignoring-term\nexec sleep 30";
    let mut rig = rig(&[SINGLE, ignoring_term]);
    rig.bind();
    let armed = rig.work().join("ignoring-term");

    for (generation, order, signal) in [
        (1, Some(Request::SuspendServing(serving(1))), libc::SIGTERM),
        (2, Some(Request::SuspendServing(serving(2))), libc::SIGKILL),
        (
            3,
            Some(Request::Command(serving(3), HostCommand::Drain)),
            libc::SIGKILL,
        ),
        (4, None, libc::SIGKILL),
    ] {
        let child = serving(generation);
        let image = u8::from(signal == libc::SIGKILL);
        rig.ask(launch(image, Mode::Serving(generation, serve(1, None))));
        let ordered = order.is_some();
        if let Some(order) = order {
            if generation == 2 {
                rig.until(|_| armed.exists());
            }
            rig.ask(order);
        }
        if signal == libc::SIGKILL {
            rig.ask(Request::Kill(child.clone()));
        }
        let events = rig.until(|events| ended(events, &child));
        let end = events
            .into_iter()
            .find_map(|event| match event {
                Event::Ended(c, end) if c == child => Some(end),
                _ => None,
            })
            .expect("the generation ended");
        assert_eq!(end.status, Status::Signal(signal));
        assert_eq!(end.ordered_stop, ordered);
        assert!(
            rig.inventory()
                .0
                .iter()
                .any(|row| row.child == child && row.phase == Phase::Exited(end.clone()))
        );
    }
}

#[test]
fn certs_child_keeps_its_store_across_ingress_restarts() {
    let mut rig = rig(&["exec python3 child.py"]);
    let work = rig.dir.path().join("state/groups/certs=401");
    fs::create_dir_all(&work).unwrap();
    let group = Group {
        name: "certs@1".into(),
        incarnation: 1,
    };
    let child = Child {
        group: group.clone(),
        role: Role::Serving(5),
    };
    let bound = rig.ask(Request::Bind(group.clone(), "127.0.0.1:0".into()));
    let [Event::Bound(owner, address)] = bound.as_slice() else {
        panic!("group listener was not bound: {bound:?}");
    };
    assert_eq!(owner, &group);
    let address: std::net::SocketAddr = address.parse().unwrap();
    assert!(address.ip().is_loopback() && address.port() != 0);
    let ready = PlaceReady {
        version: 0,
        store_hi: 11,
        store_lo: 22,
        release: vec![4; 32],
        ready_ns: 1,
        ingress_sockets: 1,
        read: Vec::new(),
        describe: Vec::new(),
    };
    let mut opened = Vec::new();
    write_frame(&mut opened, &HostReply::Opened(ready)).unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    fs::write(
        work.join("child.py"),
        r#"import os, socket, struct, tempfile
control = socket.socket(fileno=4)
store = tempfile.TemporaryFile()
store.write(os.urandom(16))
control.sendall(open("opened", "rb").read())
def frame():
    n, = struct.unpack("<I", control.recv(4, socket.MSG_WAITALL))
    return control.recv(n, socket.MSG_WAITALL)
assert frame() == struct.pack("<I", 13)
front = socket.socket(fileno=7)
while True:
    transfer = front.recv(8, socket.MSG_WAITALL)
    assert len(transfer) == 8
    store.seek(0)
    front.sendall(struct.pack("<I", os.getpid()) + store.read() + transfer)
    assert front.recv(1) == b""
    front.close()
    assert frame() == b""
    tag, fds, _, _ = socket.recv_fds(control, 1, 1)
    assert tag == b"\x03" and len(fds) == 1
    front = socket.socket(fileno=fds[0])
"#,
    )
    .unwrap();
    let ingress = work.join("ingress");
    fs::write(
        &ingress,
        r#"#!/usr/bin/env python3
import os, socket, struct
_, rights, control = os.environ["HIRSEL_INGRESS"].split(":")
rights, control = socket.socket(fileno=int(rights)), socket.socket(fileno=int(control))
challenge = rights.recv(64)
rights.send(b"\x01\x03" + challenge[2:])
record, fds, _, _ = socket.recv_fds(rights, 64, 2)
assert record[2:18] == challenge[6:] and len(fds) == 2
size, = struct.unpack("<I", control.recv(4, socket.MSG_WAITALL))
order = control.recv(size, socket.MSG_WAITALL)
assert order[0] == 1 and order[1:9] == record[18:]
front = socket.socket(fileno=fds[1])
front.sendall(order[1:9])
answer = front.recv(28, socket.MSG_WAITALL)
assert len(answer) == 28 and answer[20:] == order[1:9]
with open("visits", "ab") as visits:
    visits.write(answer)
if os.path.getsize("visits") >= 84:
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
    let Request::Start(mut start) = launch(0, Mode::Serving(5, serve(0, None))) else {
        unreachable!()
    };
    start.group = group;
    start.assembly = super::CERTS_ASSEMBLY.to_vec();
    rig.ask(Request::Start(start));
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &child))
    });
    rig.ask(Request::SelectServing(child.clone(), 5));
    rig.ask(Request::Command(child.clone(), HostCommand::StoreAccepted));
    rig.until(|events| {
        assert!(
            !ended(events, &child),
            "ingress loss ended the selected certs child: {events:?}"
        );
        fs::metadata(work.join("visits")).is_ok_and(|f| f.len() == 84)
    });
    let visits = fs::read(work.join("visits")).unwrap();
    for (i, visit) in visits.chunks_exact(28).enumerate() {
        assert_eq!(&visit[..20], &visits[..20], "PID or open Store changed");
        assert_eq!(
            u64::from_le_bytes(visit[20..].try_into().unwrap()),
            i as u64 + 1
        );
    }
}
