use super::super::*;
use super::hex;
use hirsel_core_driver::code_admission::{
    AdmissionError, AdmissionLimits, AdmissionStore, ControlConnection, NativeSemantics,
    limits::control_limits,
};
use hirsel_core_ids::{CompilerIdentity, ContentHash, DefPath};
use hirsel_core_ir::{
    Identity,
    release_recipe::{Backend, Export, Launch as RecipeLaunch, Recipe, Serve as RecipeServe},
};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

// 9432b + 9431 W: boundaries that refuse pre-A1 and pre-W frames before any shifted or
// added tag can be misinterpreted:
// 1. Admission resolves `recipe.prepared` against the host installation before `Need`
//    (docs/spec/launch.md:436), so a release packed under another toolchain is refused
//    before any object is requested or any child starts.
// 2. Even if an already-assembled pre-A1 executable runs, its opening `PlaceOpened`
//    carries the deleted trailing `archive: Option[ArchiveActivationReceipt]` (at least
//    four trailing bytes for `None`, or `Some(...)`), so `HostReply::decode` refuses it
//    with trailing bytes and `ChildReport::read` closes the lifecycle stream with
//    `ProtocolError` without relaying `PlaceOpened`.
// 3. Pre-W `Serve`, `ClassInstall`, and `StoreControl` frames (missing `horizon` and
//    `recipe`) are refused by `Request::decode`, and each new host-wire tag (HostCommand
//    tag 17 `HorizonTime`, HostReply tag 27 `HorizonTimeAsk`) refuses malformed/pre-W
//    frames and rejects out-of-range tags.
#[test]
fn pre_a1_runner_child_is_refused_before_serving() {
    use super::super::super::control_session::{ChildReport, Conn};
    use super::super::super::ready::Readiness;

    // 1. Admission refuses a recipe naming another toolchain's prepared library digest
    //    before sending any `Need` frame or starting a child.
    let dir = tempfile::tempdir().unwrap();
    let store = AdmissionStore::open(&dir.path().join("code"), 1 << 20).unwrap();
    let recipe = Recipe {
        exports: vec![Export::serve(
            Identity::plain(DefPath::from_full("app@1/main/main").unwrap()),
            ContentHash::default(),
            ContentHash::default(),
            RecipeServe::Program,
        )],
        groups: vec![],
        inline_groups: vec![],
        packs: vec![],
        bodies: vec![],
        sources: Vec::new(),
        values: vec![],
        foreign_modules: vec![],
        foreign_archives: vec![],
        toolchain: vec![],
        prepared: vec![ContentHash([0xaa; 32])],
        launch: RecipeLaunch {
            backend: Backend::Cranelift,
            target: hirsel_core_driver::host::HOST_TARGET.triple().into(),
            root_limit: 1,
            n_place: 1,
            exit_status: false,
            sizing: None,
            grants: vec![],
        },
    };
    let recipe_bytes = recipe.encode();
    let root = Recipe::hash(&recipe_bytes);
    let (mut sender, receiver) = UnixStream::pair().unwrap();
    sender.write_all(&root.0).unwrap();
    sender
        .write_all(&(recipe_bytes.len() as u64).to_le_bytes())
        .unwrap();
    sender.write_all(&recipe_bytes).unwrap();
    sender.flush().unwrap();
    let limits = AdmissionLimits {
        timeout: Some(Duration::from_secs(10)),
        ..control_limits()
    };
    let mut control = ControlConnection::local(receiver);
    let refused = store
        .admit(
            CompilerIdentity::new(ContentHash([0xbb; 32])),
            &mut control,
            &limits,
            &NativeSemantics,
        )
        .err()
        .expect("a recipe naming another toolchain's prepared record must be refused");
    assert!(
        matches!(refused, AdmissionError::Binding("prepared library digest")),
        "unexpected admission error: {refused:?}"
    );
    drop(control);
    let mut need = Vec::new();
    assert_eq!(
        sender.read_to_end(&mut need).unwrap(),
        0,
        "admission must refuse before requesting objects"
    );

    // 2. On the launcher–child lifecycle stream, a pre-A1 Runner's opening `PlaceOpened`
    //    carries `archive: None` (4 trailing zero bytes) or `Some(ArchiveActivationReceipt)`;
    //    `HostReply::decode` refuses both and `ChildReport::read` shuts down the stream.
    let post_a1_opened = HostReply::Opened(PlaceReady {
        version: 4,
        store_hi: 1,
        store_lo: 2,
        release: vec![5],
        ready_ns: 99,
        ingress_sockets: 260,
        read: vec![],
        describe: vec![],
    })
    .encode();
    let pre_a1_none = [post_a1_opened.as_slice(), &0u32.to_le_bytes()].concat();
    let pre_a1_some = [
        post_a1_opened.as_slice(),
        &hex("010000000900000000000000200000000a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a030000000000000007000000000000000f00000068747470733a2f2f73332e746573740900000075732d656173742d31050000006472696c6c0e000000666c6565742f617263686976652f01000000010000000000000002000000000000000100000000000000020000000000000008000000000000001300000000000000"),
    ]
    .concat();
    let poll = Readiness::new().unwrap();
    for frame in [&pre_a1_none, &pre_a1_some] {
        let error = HostReply::decode(frame).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "trailing session bytes");

        let (ours, mut child) = UnixStream::pair().unwrap();
        let mut conn = Conn::new(&poll, ours).unwrap();
        child
            .write_all(&(frame.len() as u32).to_le_bytes())
            .unwrap();
        child.write_all(frame).unwrap();
        child.flush().unwrap();

        let mut report = ChildReport::default();
        let replies = report.read(&mut conn, "g", Some);
        assert!(
            replies.is_empty(),
            "pre-A1 PlaceOpened must never be relayed"
        );
        assert!(conn.closed, "pre-A1 PlaceOpened must close the stream");
        assert_eq!(
            report.ended(Status::Code(0)),
            None,
            "ProtocolError must stay terminal"
        );
        let mut eof = [0u8; 1];
        assert_eq!(
            child.read(&mut eof).unwrap(),
            0,
            "child peer must observe EOF when the launcher refuses its opening frame"
        );
    }

    // 3. 9431 W: pre-W `Serve`, `ClassInstall`, and `StoreControl` frames (missing
    //    `horizon` and `recipe`) are refused by `Request::decode`, never decoded into later
    //    fields, and each new host-wire tag (HostCommand tag 17 `HorizonTime`, HostReply
    //    tag 27 `HorizonTimeAsk`) refuses malformed/pre-W frames and rejects out-of-range tags.
    let pre_w_requests = [
        // Pre-W seated Serve (no `horizon` or `recipe` after `packed_only`).
        "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610100000007000000000000000500000000000000fa0000000000000001000000060000000000000001000000010000000000000002000000000000000000000003000000ff008000010000000200000005000000010203040564000000000000000000000001000000ad0000000000000002000000000000000100000013000000687474703a2f2f3132372e302e302e313a34320900000075732d656173742d31050000006472696c6c10000000666c6565742f706c6163652f3137332f010000000000001000000000",
        // Pre-W Serve with recording (no `horizon` or `recipe`).
        "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610100000007000000000000000500000000000000fa0000000000000000000000000000000000000000000000000000000001000000100000002121212121212121212121212121212101000000200000005a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a000000000000000000000000",
        // Pre-W ClassInstall (no `horizon` or `recipe`).
        "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610000000001000000000000000200000003000000000000000b000000000000000c00000000000000200000000707070707070707070707070707070707070707070707070707070707070707200000000808080808080808080808080808080808080808080808080808080808080808000000000000000000000000000000000000000000000000",
        // Pre-W StoreControl (no `horizon` or `recipe`).
        "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610500000007000000000000000500000000000000010000000000000002000000000000002000000004040404040404040404040404040404040404040404040404040404040404040000000200000000000010000000000001000000060000000000000002000000c1c20000000000000000000000000000000000000000",
    ];
    for old_frame in pre_w_requests {
        assert!(
            Request::decode(&hex(old_frame)).is_err(),
            "pre-W Start frame must be refused: {old_frame}"
        );
    }
    // HostCommand tag 17 (`HorizonTime`): truncated body, unknown answer tag, and tag 18.
    assert!(HostCommand::decode(&hex("110000000900000000000000")).is_err());
    assert!(HostCommand::decode(&hex("11000000090000000000000003000000")).is_err());
    assert!(HostCommand::decode(&hex("12000000")).is_err());
    // HostReply tag 27 (`HorizonTimeAsk`): pre-A1 `PlaceAwake` (tag 27 + 4-byte `AwakeWhy`)
    // is refused as truncated by post-W's 8-byte request ID, tag 27 with trailing bytes is
    // refused, and tag 28 is outside 0..=27.
    let pre_a1_awake = hex("1b00000000000000");
    assert!(HostReply::decode(&pre_a1_awake).is_err());
    {
        let (ours, mut child) = UnixStream::pair().unwrap();
        let mut conn = Conn::new(&poll, ours).unwrap();
        child
            .write_all(&(pre_a1_awake.len() as u32).to_le_bytes())
            .unwrap();
        child.write_all(&pre_a1_awake).unwrap();
        child.flush().unwrap();
        let mut report = ChildReport::default();
        assert!(report.read(&mut conn, "g", Some).is_empty());
        assert!(conn.closed, "pre-A1 tag-27 frame must close the stream");
    }
    assert!(HostReply::decode(&hex("1b000000090000000000000000000000")).is_err());
    assert!(HostReply::decode(&hex("1c000000")).is_err());
}
