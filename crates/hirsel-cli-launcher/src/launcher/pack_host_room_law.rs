use super::*;

#[test]
fn serving_pool_process_is_locked_to_its_room() {
    use crate::operator::Room;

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
    assert sys.argv[-1] == ("second" if n == 102 else "first")
    Path(f"pid-{n}").write_text(str(os.getpid()))
    child = Path(f"child-{n}").read_bytes()
    answer = struct.pack("<I", 1) + child
    orders.sendall(struct.pack("<I", len(answer)) + answer)
    held.extend(rights)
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
    for (generation, room) in [(101, "first"), (102, "second"), (103, "first")] {
        let mut child = serving(generation);
        child.group.name = format!("room-{generation}");
        let events = rig.ask(Request::Bind(child.group.clone(), "127.0.0.1:0".into()));
        assert!(matches!(events.as_slice(), [Event::Bound(group, _)] if group == &child.group));
        fs::write(work.join(format!("child-{generation}")), child.encode()).unwrap();
        let mut serving = serve(0, None);
        serving.room = if generation == 103 {
            crate::launcher::session::ServingRoom::Required(Room::Pool(room.into()))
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
