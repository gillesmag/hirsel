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
