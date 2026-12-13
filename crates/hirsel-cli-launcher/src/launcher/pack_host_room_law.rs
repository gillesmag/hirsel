use super::*;

#[test]
fn serving_pool_process_is_locked_to_its_room() {
    use crate::launcher::session::{PoolId, ResolvedRoom as Room};

    let dir = tempfile::tempdir().unwrap();
    let state = crate::launcher::private_dir(dir.path().join("state")).unwrap();
    let launcher = Launcher::new(&state, Leader, || {
        Ok(Modules(images(dir.path(), &["exit 91"])))
    })
    .unwrap();
    let mut rig = Rig { dir, launcher };
    let work = rig.work();
    let host = work.join("room-pack-host");
    fs::write(
        &host,
        r#"#!/usr/bin/env python3
import os, socket, struct, sys
from pathlib import Path
# The pool argument is the hex of a static PoolId: tag 0, then the u32-length name.
raw = bytes.fromhex(sys.argv[-1])
assert raw[:4] == bytes(4) and len(raw) == 8 + struct.unpack("<I", raw[4:8])[0]
pool = raw[8:].decode()
orders = socket.socket(fileno=3)
held = []
while True:
    header, rights, _, _ = socket.recv_fds(orders, 4, 8)
    if not header:
        break
    body = orders.recv(struct.unpack("<I", header)[0], socket.MSG_WAITALL)
    assert struct.unpack_from("<I", body)[0] == 1
    matches = [
        n for n in (101, 102, 103)
        if struct.pack("<IQ", 1, n) in body
    ]
    assert len(matches) == 1
    n = matches[0]
    assert sys.argv[-2] == "0"
    assert pool == ("second" if n == 102 else "first")
    Path(f"pid-{n}").write_text(str(os.getpid()))
    child = Path(f"child-{n}").read_bytes()
    answer = struct.pack("<I", 1) + child
    orders.sendall(struct.pack("<I", len(answer)) + answer)
    held.extend(rights)
"#,
    )
    .unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervisor.retired_code_bytes = 0;
    rig.launcher.supervise_pack_host(
        host,
        crate::launcher::pack_host::WorkspaceSettings::DEFAULT,
        3,
        work.clone(),
    );
    for (generation, room) in [(101, "first"), (102, "second"), (103, "first")] {
        let mut child = serving(generation);
        child.group.name = format!("room-{generation}");
        let events = rig.ask(Request::Bind(child.group.clone(), "127.0.0.1:0".into()));
        assert!(matches!(events.as_slice(), [Event::Bound(group, _)] if group == &child.group));
        fs::write(work.join(format!("child-{generation}")), child.encode()).unwrap();
        let mut serving = serve(0, None);
        serving.room = if generation == 103 {
            crate::launcher::session::ServingRoom::Required(Room::Pool(PoolId::Static(room.into())))
        } else {
            crate::launcher::session::ServingRoom::OwnerPool(room.into())
        };
        let Request::Start(mut order) = launch(0, Mode::Serving(generation, serving)) else {
            unreachable!()
        };
        order.group = child.group.clone();
        rig.launcher.handle(Request::Start(order));
        assert_eq!(
            rig.launcher.wait_start_reply(&child),
            Event::Launched(child, Phase::Started)
        );
    }
    let pid = |generation| fs::read_to_string(work.join(format!("pid-{generation}"))).unwrap();
    assert_ne!(pid(101), pid(102), "distinct rooms shared one process");
    assert_eq!(pid(101), pid(103), "one room did not reuse its process");
}

#[test]
fn pack_processes_bound_hosts_across_pools_until_reaped() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::launcher::private_dir(dir.path().join("state")).unwrap();
    let launcher = Launcher::new(&state, Leader, || {
        Ok(Modules(images(dir.path(), &["exit 91"])))
    })
    .unwrap();
    let mut rig = Rig { dir, launcher };
    let work = rig.work();
    let host = work.join("slot-pack-host");
    fs::write(
        &host,
        r#"#!/usr/bin/env python3
import socket, struct, sys
from pathlib import Path
# The pool argument is the hex of a static PoolId: tag 0, then the u32-length name.
raw = bytes.fromhex(sys.argv[-1])
assert raw[:4] == bytes(4) and len(raw) == 8 + struct.unpack("<I", raw[4:8])[0]
pool = raw[8:].decode()
orders = socket.socket(fileno=3)
held = []
started = 0
while True:
    header, rights, _, _ = socket.recv_fds(orders, 4, 8)
    if not header:
        break
    body = orders.recv(struct.unpack("<I", header)[0], socket.MSG_WAITALL)
    n = next(n for n in (101, 102, 103, 104) if struct.pack("<IQ", 1, n) in body)
    Path(f"room-{n}").write_text(pool)
    child = Path(f"child-{n}").read_bytes()
    answer = struct.pack("<I", 1) + child
    orders.sendall(struct.pack("<I", len(answer)) + answer)
    held.extend(rights)
    started += 1
    if pool == "first" and started == 2:
        sys.exit(0)
"#,
    )
    .unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervisor.retired_code_bytes = 0;
    rig.launcher.supervisor.pack_slots = crate::launcher::supervision::PackSlots::new(1);
    rig.launcher.supervise_pack_host(
        host,
        crate::launcher::pack_host::WorkspaceSettings::DEFAULT,
        3,
        work.clone(),
    );
    let mut start = |rig: &mut Rig<Modules>, generation: u64, room: &str| {
        let mut child = serving(generation);
        child.group.name = format!("slot-{generation}");
        let events = rig.ask(Request::Bind(child.group.clone(), "127.0.0.1:0".into()));
        assert!(matches!(events.as_slice(), [Event::Bound(group, _)] if group == &child.group));
        fs::write(work.join(format!("child-{generation}")), child.encode()).unwrap();
        let mut serving = serve(0, None);
        serving.room = crate::launcher::session::ServingRoom::OwnerPool(room.into());
        let Request::Start(mut order) = launch(0, Mode::Serving(generation, serving)) else {
            unreachable!()
        };
        order.group = child.group.clone();
        rig.launcher.handle(Request::Start(order));
        (rig.launcher.wait_start_reply(&child), child)
    };
    let (reply, child) = start(&mut rig, 101, "first");
    assert_eq!(reply, Event::Launched(child, Phase::Started));
    let (reply, child) = start(&mut rig, 102, "second");
    assert_eq!(reply, Event::Refused(child, Refusal::PackCapacity(1)));
    assert!(
        !work.join("room-102").exists(),
        "a refused start reached a pack host"
    );
    let (reply, first) = start(&mut rig, 103, "first");
    assert_eq!(reply, Event::Launched(first.clone(), Phase::Started));
    rig.until(|seen| {
        seen.iter()
            .any(|e| matches!(e, Event::Ended(c, _) if c == &first))
    });
    let (reply, child) = start(&mut rig, 104, "second");
    assert_eq!(reply, Event::Launched(child, Phase::Started));
    assert_eq!(fs::read_to_string(work.join("room-104")).unwrap(), "second");
}

#[test]
fn hello_waits_for_every_hub_worker_across_rooms() {
    use crate::launcher::session::{PoolId, ResolvedRoom as Room};
    let dir = tempfile::tempdir().unwrap();
    let state = crate::launcher::private_dir(dir.path().join("state")).unwrap();
    let dedicated = "cat <&4 > received";
    let launcher = Launcher::new(&state, Leader, || {
        Ok(Modules(images(dir.path(), &["", dedicated])))
    })
    .unwrap();
    let mut rig = Rig { dir, launcher };
    let work = rig.work();
    let mut witness = Vec::new();
    write_frame(&mut witness, &HostReply::Rows(b"released".to_vec())).unwrap();
    fs::write(work.join("witness"), witness).unwrap();
    let host = work.join("hub-worker");
    fs::write(
        &host,
        r#"#!/usr/bin/env python3
import socket, struct, sys
from pathlib import Path
# The pool argument is the hex of a static PoolId: tag 0, then the u32-length name.
raw = bytes.fromhex(sys.argv[-1])
assert raw[:4] == bytes(4) and len(raw) == 8 + struct.unpack("<I", raw[4:8])[0]
pool = raw[8:].decode()
room = pool
orders = socket.socket(fileno=3)
header, rights, _, _ = socket.recv_fds(orders, 4, 8)
orders.recv(struct.unpack("<I", header)[0], socket.MSG_WAITALL)
child = Path(room + ".child").read_bytes()
started = struct.pack("<I", 1) + child
orders.sendall(struct.pack("<I", len(started)) + started)
life = socket.socket(fileno=rights[0])
def frame():
    size = struct.unpack("<I", life.recv(4, socket.MSG_WAITALL))[0]
    return life.recv(size, socket.MSG_WAITALL)
call = frame()
assert struct.unpack_from("<I", call)[0] == 22
ticket = call[4:28]
assert frame() == struct.pack("<I", 23) + ticket
def reply(t):
    body = struct.pack("<I", 30) + t + struct.pack("<I", 2) + b"\x00s"
    life.sendall(struct.pack("<I", len(body)) + body)
# The test releases each Room independently over its own lifecycle stream.
assert struct.unpack_from("<I", frame())[0] == 21
if room == "first":
    reply(ticket[:16] + struct.pack("<Q", 2))
reply(ticket)
# The ordinary Rows reply is an independent ordered witness that Launcher read both.
body = Path("witness").read_bytes()
life.sendall(body)
if room == "last":
    call = frame()
    assert struct.unpack_from("<I", call)[0] == 22
    assert call[4:20] == bytes([12]) * 16
    assert struct.unpack_from("<Q", call, 20)[0] == 1
    reply(call[4:28])
orders.recv(4)
"#,
    )
    .unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervise_pack_host(
        host,
        crate::launcher::pack_host::WorkspaceSettings::DEFAULT,
        3,
        work.clone(),
    );
    let command = |ticket| {
        HostCommand::HubCall(HubCall {
            ticket,
            caller: format!("c{}", "a".repeat(40)),
            group_inc: 1,
            generation: 1,
            source_class: "tenant".into(),
            source_fence: vec![],
            store: (2, 3),
            activation: 4,
            binding: 0,
            end_ns: u64::MAX,
            arg: vec![1],
        })
    };
    let mut targets = Vec::new();
    for (generation, pool) in [(1, Some("first")), (2, Some("last")), (3, None)] {
        let mut target = serving(generation);
        target.group.name = format!("worker-{generation}");
        rig.ask(Request::Bind(target.group.clone(), "127.0.0.1:0".into()));
        let mut fields = serve(0, None);
        let image = if let Some(room) = pool {
            fs::write(work.join(format!("{room}.child")), target.encode()).unwrap();
            fields.room = ServingRoom::Required(Room::Pool(PoolId::Static(room.into())));
            0
        } else {
            fields.room = ServingRoom::Required(Room::Process);
            1
        };
        let Request::Start(mut order) = launch(image, Mode::Serving(generation, fields)) else {
            unreachable!()
        };
        order.group = target.group.clone();
        rig.launcher.handle(Request::Start(order));
        assert_eq!(
            rig.launcher.wait_start_reply(&target),
            Event::Launched(target.clone(), Phase::Started)
        );
        let ticket = HubTicket {
            session: [11; 16],
            sequence: generation,
        };
        let call = command(ticket);
        assert!(rig.ask(Request::Command(target.clone(), call)).is_empty());
        targets.push(target);
    }
    assert!(rig.ask(Request::Hello).is_empty());
    let fresh = HubTicket {
        session: [12; 16],
        sequence: 1,
    };
    assert!(
        rig.ask(Request::Command(targets[1].clone(), command(fresh)))
            .is_empty()
    );
    let mut observed = rig.ask(Request::Kill(targets[2].clone()));
    if !ended(&observed, &targets[2]) {
        observed.extend(rig.until(|ev| ended(ev, &targets[2])));
    }
    assert!(!observed.iter().any(|e| matches!(e, Event::Inventory(..))));
    for (i, target) in targets[..2].iter().enumerate() {
        let signal = HostCommand::RegistryCountsRelease(vec![1]);
        let ack = Event::Placed(target.clone(), HostReply::Rows(b"released".to_vec()));
        let mut events = rig.ask(Request::Command(target.clone(), signal));
        if !events.contains(&ack) {
            events.extend(rig.until(|ev| ev.contains(&ack)));
        }
        observed.extend(events);
        if i == 0 {
            assert!(!observed.iter().any(|e| matches!(e, Event::Inventory(..))));
        }
    }
    if !observed.iter().any(|e| matches!(e, Event::Inventory(..))) {
        observed.extend(rig.until(|ev| ev.iter().any(|e| matches!(e, Event::Inventory(..)))));
    }
    assert_eq!(
        observed
            .iter()
            .filter(|e| matches!(e, Event::Inventory(..)))
            .count(),
        1
    );
    assert!(
        !observed
            .iter()
            .any(|e| matches!(e, Event::Placed(_, HostReply::CallAnswer(..))))
    );
    let answer = Event::Placed(
        targets[1].clone(),
        HostReply::CallAnswer(fresh, vec![0, b's']),
    );
    let mut events = rig.ask(Request::Command(targets[1].clone(), command(fresh)));
    if !events.contains(&answer) {
        events.extend(rig.until(|ev| ev.contains(&answer)));
    }
    assert_eq!(events.iter().filter(|e| **e == answer).count(), 1);
}
