use super::*;
use crate::launcher::{
    dev::DevEndpoint,
    session::{
        DeskAsker, DeskBoundary, DeskNote, DeskTarget, HostCommand, HostReply, Wire, write_frame,
    },
};

#[test]
fn selected_receipt_retains_first_cause_across_newer_saves() {
    let dir = tempfile::tempdir().unwrap();
    let state = State::new(None, json!({}));
    let _server = Server::start(dir.path(), state.clone()).unwrap();
    let path = socket_path(dir.path()).unwrap();
    let rejected = "a".repeat(64);
    let superseded = "b".repeat(64);
    let repaired = "c".repeat(64);
    let active = json!({"generation":"1"});
    state.active(Some(active.clone()));
    state.begin(rejected.clone()).unwrap();
    state.generation(2);
    state.failed(Cause::InstallRefused {
        reason: InstallRefusal::Predecessor(vec![65; MESSAGE_BYTES as usize]),
    });
    state.failed(Cause::Failure {
        summary: "recovery failed",
    });
    state.finish(Outcome::Failed, None);
    state.begin(superseded.clone()).unwrap();
    state.finish(Outcome::Superseded, None);
    state.begin(repaired.clone()).unwrap();
    state.active(Some(json!({"generation":"3"})));
    state.finish(Outcome::Activated, Some(active.clone()));

    let latest = query(&path, b"status").unwrap().unwrap();
    assert_eq!(latest["attempted"]["edit"], repaired);
    assert_eq!(latest["state"], "Activated");
    assert!(latest["cause"].is_null());
    let skipped = query(&path, superseded.as_bytes()).unwrap().unwrap();
    assert_eq!(skipped["state"], "Superseded");
    assert!(skipped["cause"].is_null());
    let failed = query(&path, rejected.as_bytes()).unwrap().unwrap();
    assert_eq!(failed["active"], active);
    assert_eq!(failed["attempted"]["generation"], "2");
    assert_eq!(
        failed["cause"],
        json!({"kind":"InstallRefused","reason":"Predecessor"})
    );
}

fn read_test_frame(stream: &mut UnixStream) -> Vec<u8> {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).unwrap();
    let size = u32::from_le_bytes(header) as usize;
    let mut body = vec![0u8; size];
    stream.read_exact(&mut body).unwrap();
    body
}

#[test]
fn host_command_desk_timeline_and_at_round_trip() {
    for cmd in [
        HostCommand::DeskTimeline(4096),
        HostCommand::DeskAt(
            7,
            DeskAsker::Operator,
            0,
            DeskTarget::Latest,
            b"cat".to_vec(),
        ),
        HostCommand::DeskAt(
            8,
            DeskAsker::Operator,
            42,
            DeskTarget::Version(0, 19),
            b"page".to_vec(),
        ),
        HostCommand::DeskAt(
            9,
            DeskAsker::Caller(2, b"sub".to_vec()),
            0,
            DeskTarget::At(0, 1_700_000_000_000),
            b"stats".to_vec(),
        ),
        HostCommand::DeskAt(
            10,
            DeskAsker::Operator,
            0,
            DeskTarget::Diff(DeskBoundary::Version(0, 4), DeskBoundary::Version(0, 5)),
            b"cat".to_vec(),
        ),
        HostCommand::DeskAt(
            11,
            DeskAsker::Operator,
            0,
            DeskTarget::DiffLast,
            b"cat".to_vec(),
        ),
        HostCommand::DeskAt(
            12,
            DeskAsker::Operator,
            99,
            DeskTarget::DiffBase,
            b"get".to_vec(),
        ),
    ] {
        let encoded = cmd.encode();
        let decoded = HostCommand::decode(&encoded).unwrap();
        assert_eq!(decoded, cmd);
    }
}

#[test]
fn dev_control_desk_ingress_relays_frames_and_refuses_when_idle() {
    let dir = tempfile::tempdir().unwrap();
    let state = State::new(None, json!({}));
    let _server = Server::start(dir.path(), state.clone()).unwrap();
    let path = dir.path().to_str().unwrap();

    // No active serving Place yet -> Conflict refusal.
    let err = desk_exchange(path, 0, DeskTarget::Latest, b"ping").unwrap_err();
    assert_eq!(err.1, 1);
    assert!(err.0.contains("Conflict"), "unexpected error: {}", err.0);

    // Attach a simulated serving Place HostControl socketpair.
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    let endpoint = Arc::new(Mutex::new(Some(DevEndpoint::new(ours).unwrap())));
    state.set_desk(Some(DeskEndpoint::Dedicated(endpoint)));

    let responder = thread::spawn(move || {
        for expected_target in [
            DeskTarget::Version(0, 5),
            DeskTarget::Latest,
            DeskTarget::Diff(DeskBoundary::Version(0, 4), DeskBoundary::Latest),
            DeskTarget::DiffLast,
            DeskTarget::DiffBase,
        ] {
            let raw = read_test_frame(&mut theirs);
            let HostCommand::DeskAt(ask, asker, pin, target, frame) =
                HostCommand::decode(&raw).unwrap()
            else {
                panic!("expected DeskAt");
            };
            assert_eq!(asker, DeskAsker::Operator);
            assert_eq!(target, expected_target);
            let out_pin = if pin == 0 { 99 } else { pin };
            let reply = HostReply::Desk(
                ask,
                out_pin,
                [b"reply:".as_slice(), frame.as_slice()].concat(),
                DeskNote {
                    collection: "items".into(),
                    plan: 1,
                    rows: 1,
                    read_bytes: 10,
                    refused: false,
                },
            );
            write_frame(&mut theirs, &reply).unwrap();
        }
    });

    let (pin, reply1) = desk_exchange(path, 0, DeskTarget::Version(0, 5), b"v5").unwrap();
    assert_eq!(pin, 99);
    assert_eq!(reply1, b"reply:v5");

    let (pin2, reply2) = desk_exchange(path, pin, DeskTarget::Latest, b"p2").unwrap();
    assert_eq!(pin2, 99);
    assert_eq!(reply2, b"reply:p2");

    let (pin3, reply3) = desk_exchange(
        path,
        0,
        DeskTarget::Diff(DeskBoundary::Version(0, 4), DeskBoundary::Latest),
        b"diff",
    )
    .unwrap();
    assert_eq!(pin3, 99);
    assert_eq!(reply3, b"reply:diff");

    let (pin4, reply4) = desk_exchange(path, 0, DeskTarget::DiffLast, b"last").unwrap();
    assert_eq!(pin4, 99);
    assert_eq!(reply4, b"reply:last");

    let (pin5, reply5) = desk_exchange(path, pin4, DeskTarget::DiffBase, b"base").unwrap();
    assert_eq!(pin5, 99);
    assert_eq!(reply5, b"reply:base");

    responder.join().unwrap();
    state.set_desk(None);
}

#[test]
fn dev_timeline_bytes_setting_resolves_defaults_and_overrides() {
    use crate::launch_settings::{Assignments, DEV_DESK_TIMELINE_BYTES, DevTiming};
    let mut empty = Assignments::default();
    let default = DevTiming::resolve(&mut empty, None).unwrap();
    assert_eq!(default.desk_timeline_bytes, 16 << 20);

    let mut custom = Assignments::default();
    custom
        .insert(&format!("{}=8192", DEV_DESK_TIMELINE_BYTES.key))
        .unwrap();
    let resolved = DevTiming::resolve(&mut custom, None).unwrap();
    assert_eq!(resolved.desk_timeline_bytes, 8192);

    let mut zero = Assignments::default();
    zero.insert(&format!("{}=0", DEV_DESK_TIMELINE_BYTES.key))
        .unwrap();
    assert_eq!(
        DevTiming::resolve(&mut zero, None)
            .unwrap()
            .desk_timeline_bytes,
        0
    );
}
