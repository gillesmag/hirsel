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
generation, _ = struct.unpack("<QQ", order[9:25])
listener = socket.socket(fileno=fds[0])
place = socket.socket(fileno=fds[1])
control.sendall(struct.pack("<IB", 9, 1) + order[1:9])
client, _ = listener.accept()
place.sendall(b"generation %d: " % generation + client.recv(5, socket.MSG_WAITALL))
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
        version: 0,
        store_hi: 0,
        store_lo: 0,
        release: vec![4; 32],
        ready_ns: 1,
        read: Vec::new(),
    };
    write_frame(&mut opened, &HostReply::Opened(ready)).unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    let ingress = work.join("ingress");
    fs::write(&ingress, INGRESS).unwrap();
    fs::set_permissions(&ingress, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervise_ingress(ingress, work.clone(), None);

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
    while served(&mut rig) != b"generation 3: hello" {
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
        [Event::Bound(group())]
    );
    let mut opened = Vec::new();
    let ready = PlaceReady {
        version: 0,
        store_hi: 0,
        store_lo: 0,
        release: vec![4; 32],
        ready_ns: 1,
        read: Vec::new(),
    };
    write_frame(&mut opened, &HostReply::Opened(ready)).unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    let ingress = work.join("ingress");
    fs::write(&ingress, ROUTED_INGRESS).unwrap();
    fs::set_permissions(&ingress, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervise_ingress(ingress, work.clone(), None);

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
