use super::*;

const PREPARE: &str = r#"#!/usr/bin/env python3
from pathlib import Path
import socket
import sys

_, mode, _, _, _, _, _, _, _, scratch, attempt, places, entries = sys.argv
assert mode == "--prepare" and places == entries == "0"
export = Path(scratch)
life = socket.socket(fileno=4)
fates = sys.stdin.buffer.read()
if attempt == "01000000000000000100000000000000":
    assert export.name == "export-1" and fates == b"A"
    sys.exit(1)
assert attempt == "02000000000000000200000000000000"
assert export.name == "export-2" and fates == b"B"
life.sendall(Path("rows-ready").read_bytes())
message = Path("rows-end").read_bytes()
assert life.recv(len(message), socket.MSG_WAITALL) == message
(export / "TRIGGERS").write_bytes(b"retry report")
"#;

#[test]
fn packed_prepare_keeps_failed_report_out_of_retry() {
    let dir = tempfile::tempdir().unwrap();
    let state = super::super::private_dir(dir.path().join("state")).unwrap();
    let helper = dir.path().join("pack-host");
    fs::write(&helper, PREPARE).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    let launcher =
        Launcher::new(&state, Leader, || Ok(Modules(images(dir.path(), &[""])))).unwrap();
    let mut rig = Rig { dir, launcher };
    rig.bind();
    let workdir = rig.work();
    rig.launcher.supervise_pack_host(
        helper,
        crate::launcher::pack_host::WorkspaceSettings::DEFAULT,
        1,
        workdir.clone(),
    );
    let scratch = rig.launcher.scratch_of(&group());
    let first = scratch.join("export-1");
    fs::create_dir_all(&first).unwrap();
    fs::write(first.join("TRIGGERS"), b"stale report").unwrap();
    fs::create_dir(scratch.join("export-2")).unwrap();

    let failed = role(Role::Prepare(attempt(1)));
    let mut events = rig.ask(launch(
        0,
        Mode::Prepare(attempt(1), "export-1".into(), b"A".to_vec()),
    ));
    if !ended(&events, &failed) {
        events.extend(rig.until(|events| ended(events, &failed)));
    }
    assert!(
        events.iter().any(|e| matches!(e, Event::Ended(c, end)
        if c == &failed && end.status == Status::Code(1))),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Answered(c, _) if c == &failed)),
        "{events:?}"
    );

    let ready = HostReply::Rows(vec![1, 7]);
    let command = HostCommand::Rows(vec![2, 8]);
    let mut wire = Vec::new();
    write_frame(&mut wire, &ready).unwrap();
    fs::write(workdir.join("rows-ready"), &wire).unwrap();
    wire.clear();
    write_frame(&mut wire, &command).unwrap();
    fs::write(workdir.join("rows-end"), &wire).unwrap();

    let retry = role(Role::Prepare(attempt(2)));
    let mut events = rig.ask(launch(
        0,
        Mode::Prepare(attempt(2), "export-2".into(), b"B".to_vec()),
    ));
    let ready = Event::Placed(retry.clone(), ready);
    if !events.contains(&ready) {
        events.extend(rig.until(|events| events.contains(&ready)));
    }
    events.extend(rig.ask(Request::Command(retry.clone(), command)));
    if !ended(&events, &retry) {
        events.extend(rig.until(|events| ended(events, &retry)));
    }
    let end = events
        .iter()
        .position(|e| {
            matches!(e, Event::Ended(c, status)
        if c == &retry && status.status == Status::Code(0))
        })
        .unwrap_or_else(|| panic!("{events:?}"));
    assert!(
        events[..end].contains(&Event::Answered(retry, b"retry report".to_vec())),
        "{events:?}"
    );
}
