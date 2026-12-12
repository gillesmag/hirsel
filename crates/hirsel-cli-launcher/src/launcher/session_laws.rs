use super::mode::Seat;
use super::*;
use hirsel_core_driver::code_admission::ObjectKind;
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::launch::MAX_MOVE_ENVELOPE;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn group() -> Group {
    Group {
        name: "g".into(),
        incarnation: 3,
    }
}
fn attempt() -> Attempt {
    Attempt {
        hi: 0x0102030405060708,
        lo: 0x1112131415161718,
    }
}
fn serving() -> Child {
    Child {
        group: group(),
        role: Role::Serving(7),
    }
}
fn preparing() -> Child {
    Child {
        group: group(),
        role: Role::Prepare(attempt()),
    }
}
fn launch(mode: Mode) -> Request {
    Request::Start(Launch {
        group: group(),
        assembly: (0..32).collect(),
        args: vec!["a".into()],
        mode,
        recording: None,
        generation: [0; 32],
        place: None,
        seat: None,
        memory: None,
        net_allowances: None,
        core_allowances: None,
    })
}

// A launch of Place 173 at incarnation 2 on its Bucket seat.
fn seated(mode: Mode) -> Request {
    let Request::Start(mut start) = launch(mode) else {
        unreachable!("launch builds a Start")
    };
    start.place = Some((173, 2));
    start.seat = Some((
        Seat {
            endpoint: "http://127.0.0.1:42".into(),
            region: "us-east-1".into(),
            bucket: "drill".into(),
            prefix: "fleet/place/173/".into(),
        },
        "acme".into(),
    ));
    start.memory = Some(268_435_456);
    Request::Start(start)
}

// An independent encoder derived these vectors from core/std/api/codec.md.
// The same bytes appear in core/programs/platform/launcher_wire.hirsel.
#[test]
fn session_vectors() {
    let requests = [
        (seated(Mode::Reader(11, 4)), "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f010000000100000061060000000b00000000000000040000000000000000000000000000000000000000000000000000000000000000000000000000000000000001000000ad0000000000000002000000000000000100000013000000687474703a2f2f3132372e302e302e313a34320900000075732d656173742d31050000006472696c6c10000000666c6565742f706c6163652f3137332f0400000061636d650100000000000010000000000000000000000000".into()),
        (Request::ReadHubBindings(serving()), "2800000001000000670300000000000000010000000700000000000000".into()),
        (Request::Hello, "00000000".to_owned()),
        (
            Request::Bind(group(), "127.0.0.1:9".into()),
            "01000000010000006703000000000000000b0000003132372e302e302e313a39".into(),
        ),
        (
            Request::Close(group()),
            "0200000001000000670300000000000000".into(),
        ),
        (
            launch(Mode::Install(1, InstallKind::Genesis, Vec::new())),
            "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f01000000010000006100000000010000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000".into(),
        ),
        (
            launch(Mode::Install(1, InstallKind::Standalone(3), vec![0, 0xff])),
            "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610000000001000000000000000100000003000000000000000200000000ff0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000".into(),
        ),
        (
            launch(Mode::Install(
                1,
                InstallKind::Class {
                    activation: 3,
                    store: (11, 12),
                    binding: vec![7; 32],
                    candidate: vec![8; 32],
                    horizon: Vec::new(),
                    recipe: None,
                },
                Vec::new(),
            )),
            "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610000000001000000000000000200000003000000000000000b000000000000000c000000000000002000000007070707070707070707070707070707070707070707070707070707070707072000000008080808080808080808080808080808080808080808080808080808080808080000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000".into(),
        ),
        (
            launch(Mode::Install(
                1,
                InstallKind::Class {
                    activation: 3,
                    store: (11, 12),
                    binding: vec![7; 32],
                    candidate: vec![8; 32],
                    horizon: vec![SignedHorizonPolicy {
                        policy: HorizonPolicy {
                            request: 7,
                            fleet: vec![0x0a; 32],
                            scope: b"place/a".to_vec(),
                            revision: 2,
                            days: 3,
                            committed_at_ms: 1_700_000_000_000,
                        },
                        signature: vec![0x0b; 64],
                    }],
                    recipe: Some([0x0c; 32]),
                },
                Vec::new(),
            )),
            "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610000000001000000000000000200000003000000000000000b000000000000000c00000000000000200000000707070707070707070707070707070707070707070707070707070707070707200000000808080808080808080808080808080808080808080808080808080808080808010000000700000000000000200000000a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a07000000706c6163652f610200000000000000030000000068e5cf8b010000400000000b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b01000000200000000c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000".into(),
        ),
        (
            seated(Mode::Serving(
                7,
                Serve {
                    activation: 5,
                    idle: 250,
                    candidate: Some(6),
                    store_id: Some((1, 2)),
                    witness: None,
                    move_envelope: vec![0xff, 0, 0x80],
                    room: ServingRoom::Required(ResolvedRoom::Pool(PoolId::Scoped(
                        OwnerSpace {
                            tenant: "t".into(),
                            owner: OwnerBirth {
                                hub: ("h".into(), 3),
                                store: (1, 2),
                            },
                        },
                        CallScope {
                            class_name: "c".into(),
                            tag: [1, 2, 3, 4, 5],
                            fence: vec![0x0a],
                            incarnation: 4,
                        },
                        Partition::DelegateBirth("k".into()),
                    ))),
                    horizon: vec![SignedHorizonPolicy {
                        policy: HorizonPolicy {
                            request: 7,
                            fleet: vec![0x0a; 32],
                            scope: b"place/a".to_vec(),
                            revision: 2,
                            days: 3,
                            committed_at_ms: 1_700_000_000_000,
                        },
                        signature: vec![0x0b; 64],
                    }],
                    recipe: Some([0x0c; 32]),
                    hub_bindings: Vec::new(),
                    classes: vec![ClassBound {
                        param: 2,
                        tag: vec![1, 2, 3, 4, 5],
                        bound: 100,
                        fence: vec![0x0a, 0x0b],
                        key_bytes: 43,
                        seed_bytes: 107,
                        front_origin: "https://web.test".into(),
                        name: "runs".into(),
                        incarnation: 1,
                        room: crate::operator::ClassRoom::ScopedPool(8),
                        tenant: "acme".into(),
                        hub: ("h".into(), 3),
                    }],
                },
            )),
            "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610100000007000000000000000500000000000000fa0000000000000001000000060000000000000001000000010000000000000002000000000000000000000003000000ff00800100000000000000010000000100000074010000006803000000000000000100000000000000020000000000000001000000630102030405010000000a040000000000000001000000010000006b010000000700000000000000200000000a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a07000000706c6163652f610200000000000000030000000068e5cf8b010000400000000b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b01000000200000000c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c010000000200000005000000010203040564000000020000000a0b2b000000000000006b000000000000001000000068747470733a2f2f7765622e746573740400000072756e73010000000000000002000000080000000400000061636d65010000006803000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000001000000ad0000000000000002000000000000000100000013000000687474703a2f2f3132372e302e302e313a34320900000075732d656173742d31050000006472696c6c10000000666c6565742f706c6163652f3137332f0400000061636d650100000000000010000000000000000000000000".into(),
        ),
        (
            launch(Mode::Describe(attempt())),
            "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f01000000010000006102000000080706050403020118171615141312110000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000".into(),
        ),
        (
            launch(Mode::Preview(attempt(), vec![1])),
            "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f010000000100000061030000000807060504030201181716151413121101000000010000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000".into(),
        ),
        (
            launch(Mode::Prepare(attempt(), "x".into(), vec![0xf0])),
            "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610400000008070605040302011817161514131211010000007801000000f00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000".into(),
        ),
        (
            launch(Mode::StoreControl(
                7,
                StoreControl {
                    activation: 5,
                    store: (1, 2),
                    binding: [4; 32],
                    allowance: 33554432,
                    n_place: 1048576,
                    witness: Some(6),
                    claim: vec![0xc1, 0xc2],
                    horizon: vec![SignedHorizonPolicy {
                        policy: HorizonPolicy {
                            request: 7,
                            fleet: vec![0x0a; 32],
                            scope: b"place/a".to_vec(),
                            revision: 2,
                            days: 3,
                            committed_at_ms: 1_700_000_000_000,
                        },
                        signature: vec![0x0b; 64],
                    }],
                    recipe: Some([0x0c; 32]),
                    opening_recipe: Some([0x0d; 32]),
                    opening_generation: [0x9e; 32],
                },
            )),
            "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610500000007000000000000000500000000000000010000000000000002000000000000002000000004040404040404040404040404040404040404040404040404040404040404040000000200000000000010000000000001000000060000000000000002000000c1c2010000000700000000000000200000000a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a07000000706c6163652f610200000000000000030000000068e5cf8b010000400000000b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b01000000200000000c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c01000000200000000d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000".into(),
        ),
        (
            Request::Stop(Child {group: group(), role: Role::StoreControl(7)}),
            "0400000001000000670300000000000000050000000700000000000000".into(),
        ),
        (
            Request::Stop(serving()),
            "0400000001000000670300000000000000010000000700000000000000".into(),
        ),
        (
            Request::Kill(preparing()),
            "05000000010000006703000000000000000400000008070605040302011817161514131211"
                .into(),
        ),
        (
            Request::Acknowledge(serving()),
            "0600000001000000670300000000000000010000000700000000000000".into(),
        ),
        (
            Request::Command(
                serving(),
                HostCommand::Cutover(vec![0xaa], vec![0xbb], 2000, false, Vec::new(), None, [0x8d; 32]),
            ),
            "07000000010000006703000000000000000100000007000000000000000200000001000000aa01000000bbd0070000000000000000000000000000008d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d".into(),
        ),
        (
            Request::Command(serving(), HostCommand::Abort(vec![0xaa], Some(vec![0xbb]))),
            "07000000010000006703000000000000000100000007000000000000000300000001000000aa0100000001000000bb".into(),
        ),
        (
            Request::Command(
                serving(),
                HostCommand::Import(vec![0xaa], vec![0xbb], vec![0xcc], vec![0xdd]),
            ),
            "07000000010000006703000000000000000100000007000000000000000100000001000000aa01000000bb01000000cc01000000dd".into(),
        ),
        (
            Request::Command(serving(), HostCommand::StoreAccepted),
            "070000000100000067030000000000000001000000070000000000000004000000".into(),
        ),
        (
            Request::Command(serving(), HostCommand::Backup(vec![0xaa])),
            "07000000010000006703000000000000000100000007000000000000000500000001000000aa".into(),
        ),
        (
            Request::Command(
                serving(),
                HostCommand::Stage {
                    generation: [0x5a; 32],
                    revision: vec![0xaa],
                    digest: vec![0xbb],
                    target: "t".into(),
                    store: (1, 2),
                    activation: 3,
                    predecessor: vec![0xcc],
                    max_pause_ms: 2000,
                },
            ),
            "07000000010000006703000000000000000100000007000000000000000600000001000000aa01000000bb010000007401000000000000000200000000000000030000000000000001000000ccd0070000000000005a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a".into(),
        ),
        (
            Request::Command(serving(), HostCommand::Published),
            "070000000100000067030000000000000001000000070000000000000007000000".into(),
        ),
        (
            Request::Command(serving(), HostCommand::Hold(vec![0xaa])),
            "07000000010000006703000000000000000100000007000000000000000f00000001000000aa".into(),
        ),
        (
            Request::Command(
                serving(),
                HostCommand::Child("c1234".into(), 9, (1u8..=16).collect()),
            ),
            "0700000001000000670300000000000000010000000700000000000000100000000500000063313233340900000000000000100000000102030405060708090a0b0c0d0e0f10".into(),
        ),
        (
            Request::Command(
                serving(),
                HostCommand::HorizonTime(
                    9,
                    HorizonTimeAnswer::Proof(SignedHorizonTime {
                        time: HorizonTime {
                            fleet: vec![0x0a; 32],
                            scope: b"place/a".to_vec(),
                            revision: 2,
                            retired: false,
                            time_ms: 1_700_000_600_000,
                        },
                        signature: vec![0x0d; 64],
                    }),
                ),
            ),
            "070000000100000067030000000000000001000000070000000000000011000000090000000000000000000000200000000a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a07000000706c6163652f61020000000000000000c08feecf8b010000400000000d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d".into(),
        ),
        (
            Request::Command(
                serving(),
                HostCommand::HorizonTime(9, HorizonTimeAnswer::NoPolicy),
            ),
            "070000000100000067030000000000000001000000070000000000000011000000090000000000000001000000".into(),
        ),
        (
            Request::Command(
                serving(),
                HostCommand::HorizonTime(9, HorizonTimeAnswer::Unavailable),
            ),
            "070000000100000067030000000000000001000000070000000000000011000000090000000000000002000000".into(),
        ),
        (
            Request::Command(serving(), HostCommand::SettleForFork(1, 2, [0xab; 16], 12)),
            "0700000001000000670300000000000000010000000700000000000000120000000100000000000000020000000000000010000000abababababababababababababababab0c00000000000000".into(),
        ),
        (
            Request::Command(serving(), HostCommand::CaptureForkDirectory(1, 2, [0xab; 16], 4096)),
            "0700000001000000670300000000000000010000000700000000000000130000000100000000000000020000000000000010000000abababababababababababababababab0010000000000000".into(),
        ),
        (
            Request::Retire(group()),
            "0800000001000000670300000000000000".into(),
        ),
        (
            Request::Release(attempt()),
            "0900000008070605040302011817161514131211".into(),
        ),
        (Request::CollectBegin, "0a000000".into()),
        (
            Request::Collect(vec![vec![1, 2]]),
            "0b00000001000000020000000102".into(),
        ),
        (
            Request::Start(Launch {
                group: group(),
                assembly: (0..32).collect(),
                args: vec!["a".into()],
                mode: Mode::Serving(
                    7,
                    Serve {
                        activation: 5,
                        idle: 250,
                        candidate: None,
                        store_id: None,
                        witness: None,
                        move_envelope: Vec::new(),
                        room: ServingRoom::OwnerPool("g".into()),
                        horizon: Vec::new(),
                        recipe: None,
                        hub_bindings: Vec::new(),
                        classes: Vec::new(),
                    },
                ),
                recording: Some(Recording {
                    id: vec![0x21; 16],
                    capture: None,
                }),
                generation: [0x5a; 32],
                place: None,
                seat: None,
                memory: None,
                net_allowances: None,
                core_allowances: None,
            }),
            "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610100000007000000000000000500000000000000fa0000000000000000000000000000000000000000000000000000000100000067000000000000000000000000000000000100000010000000212121212121212121212121212121215a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a0000000000000000000000000000000000000000".into(),
        ),
        (
            Request::Admit(
                group(),
                attempt(),
                Input::Attested(vec![0xcc; 32], b"idx".to_vec()),
                Approvals {
                    recording: true,
                    foreign: vec!["f".into()],
                    exec: vec!["e".into()],
                    old: Some((0..32).collect()),
                    packages: vec![[0xdd; 32]],
                    publish: None,
                    room: None,
                },
                0x0102_0304_0506_0708,
            ),
            "0c00000001000000670300000000000000080706050403020118171615141312110000000020000000cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc03000000696478010100000001000000660100000001000000650100000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000020000000dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd00000000000000000807060504030201".into(),
        ),
        (
            Request::Admit(
                group(),
                attempt(),
                Input::Publication(vec![1]),
                Approvals {
                    ..Approvals::default()
                },
                0x0102_0304_0506_0708,
            ),
            "0c0000000100000067030000000000000008070605040302011817161514131211010000000100000001000000000000000000000000000000000000000000000000000807060504030201".into(),
        ),
        (
            Request::Admit(
                group(),
                attempt(),
                Input::Source(vec![1], true),
                Approvals {
                    publish: Some(PublishLimits {
                        cpu_seconds: 5,
                        memory_bytes: 1024,
                        wall_ms: 2000,
                    }),
                    ..Approvals::default()
                },
                0x0102_0304_0506_0708,
            ),
            "0c00000001000000670300000000000000080706050403020118171615141312110200000001000000010100000000000000000000000000000000000100000005000000000000000004000000000000d007000000000000000000000807060504030201".into(),
        ),
        (
            Request::AdmitData(attempt(), vec![1, 2]),
            "0d00000008070605040302011817161514131211020000000102".into(),
        ),
        (Request::AdmitEnd(attempt()), "0e00000008070605040302011817161514131211".into()),
        (
            Request::Assemble(attempt(), None),
            "0f0000000807060504030201181716151413121100000000".into(),
        ),
        (
            Request::Assemble(
                attempt(),
                Some(CodePrefix {
                    seat: Seat {
                        endpoint: "http://127.0.0.1:42".into(),
                        region: "us-east-1".into(),
                        bucket: "drill".into(),
                        prefix: "fleet/code/".into(),
                    },
                    prior: vec![vec![0xaa, 0xbb]],
                }),
            ),
            "0f000000080706050403020118171615141312110100000013000000687474703a2f2f3132372e302e302e313a34320900000075732d656173742d31050000006472696c6c0b000000666c6565742f636f64652f0100000002000000aabb".into(),
        ),
        (
            Request::CutoverAck(serving(), attempt()),
            "100000000100000067030000000000000001000000070000000000000008070605040302011817161514131211".into(),
        ),
        (Request::CollectAbort, "11000000".into()),
        (
            Request::SelectServing(serving(), 7),
            "12000000010000006703000000000000000100000007000000000000000700000000000000".into(),
        ),
        (
            Request::DeleteStore("g".into()),
            "130000000100000067".into(),
        ),
        (
            Request::PlacesAnswered(serving(), 2, vec![0]),
            "140000000100000067030000000000000001000000070000000000000002000000000000000100000000"
                .into(),
        ),
        (
            Request::PlaceFound("g".into(), Finding::Waking),
            "15000000010000006702000000".into(),
        ),
        (
            Request::StartLink("a".into(), 2, 3, vec![0xaa]),
            "1600000001000000610200000000000000030000000000000001000000aa".into(),
        ),
        (
            Request::EdgeRoutes(vec![1, 2]),
            "17000000020000000102".into(),
        ),
        (Request::RunFork(group(), group(), attempt(), 5, b"j".to_vec()), "250000000100000067030000000000000001000000670300000000000000080706050403020118171615141312110500000000000000010000006a".into()),
        (
            Request::DropPlace(173, 2),
            "24000000ad000000000000000200000000000000".into(),
        ),
    ];
    let events = [
        (
            Event::InstalledHubBindings(serving(), vec![0xa3]),
            "2f0000000100000067030000000000000001000000070000000000000001000000a3".into(),
        ),
        (
            Event::Inventory(
                vec![
                    ChildState {
                        child: serving(),
                        phase: Phase::Started,
                        selection: None,
                        store_accepted: true,
                        answer: None,
                    },
                    ChildState {
                        child: preparing(),
                        phase: Phase::Exited(End {
                            status: Status::Signal(9),
                            report: None,
                            readable: false,
                            oom_kills: None,
                            ordered_stop: false,
                        }),
                        selection: None,
                        store_accepted: false,
                        answer: None,
                    },
                ],
                vec![group()],
                vec![(serving(), attempt())],
            ),
            "00000000020000000100000067030000000000000001000000070000000000000000000000000000000000000001010000006703000000000000000400000008070605040302011817161514131211010000000100000009000000000000000000000000000000000000000000000100000001000000670300000000000000010000000100000067030000000000000001000000070000000000000008070605040302011817161514131211",
        ),
        (
            Event::Launched(serving(), Phase::Started),
            "010000000100000067030000000000000001000000070000000000000000000000",
        ),
        (
            Event::Refused(serving(), Refusal::Held),
            "020000000100000067030000000000000001000000070000000000000000000000",
        ),
        (
            Event::Refused(preparing(), Refusal::Spawn("e".into())),
            "02000000010000006703000000000000000400000008070605040302011817161514131211050000000100000065",
        ),
        (
            Event::Ended(
                serving(),
                End {
                    status: Status::Code(0),
                    report: Some(Some(2000)),
                    readable: true,
                    oom_kills: Some(3),
                    ordered_stop: true,
                },
            ),
            "030000000100000067030000000000000001000000070000000000000000000000000000000100000001000000d0070000000000000101000000030000000000000001",
        ),
        (
            Event::Arrived(group()),
            "0400000001000000670300000000000000",
        ),
        (
            Event::Bound(group(), "ip".into()),
            "0500000001000000670300000000000000020000006970",
        ),
        (
            Event::BindFailed(group(), "in use".into()),
            "060000000100000067030000000000000006000000696e20757365",
        ),
        (Event::Closed(group()), "0700000001000000670300000000000000"),
        (
            Event::Retired(group()),
            "0800000001000000670300000000000000",
        ),
        (
            Event::Placed(serving(), HostReply::Installed(4, true)),
            "090000000100000067030000000000000001000000070000000000000005000000040000000000000001",
        ),
        (
            Event::Placed(serving(), HostReply::Held(true)),
            "09000000010000006703000000000000000100000007000000000000001700000001",
        ),
        (
            Event::Placed(serving(), HostReply::Owed(vec![1, 2])),
            "090000000100000067030000000000000001000000070000000000000018000000020000000102",
        ),
        (
            Event::Placed(serving(), HostReply::MailboxDepth(17, 3)),
            "09000000010000006703000000000000000100000007000000000000001f00000011000000000000000300000000000000",
        ),
        (
            Event::WorkloadsSampled(
                15,
                vec![WorkloadSample {
                    child: serving(),
                    rss: None,
                    mailbox_depth: Some((17, 3)),
                }],
            ),
            "250000000f000000000000000100000001000000670300000000000000010000000700000000000000000000000100000011000000000000000300000000000000",
        ),
        (
            Event::TelemetryTailed(
                15,
                TailOutcome::Records {
                    cursor: vec![0xaa],
                    gap: true,
                    records: vec![0xbb, 0xcc],
                },
            ),
            "330000000f000000000000000000000001000000aa0102000000bbcc",
        ),
        (
            Event::TelemetryTailed(15, TailOutcome::Unavailable),
            "330000000f0000000000000001000000",
        ),
        (
            Event::TelemetryTailed(15, TailOutcome::Stopped),
            "330000000f0000000000000002000000",
        ),
        (
            Event::Placed(
                serving(),
                HostReply::Child(
                    "c1234".into(),
                    9,
                    ChildAnswer::Live(ChildFill {
                        key: vec![0xaa],
                        seed: vec![0xbb, 0xcc],
                        digest: vec![0xdd],
                        template: Some(vec![0xee]),
                        handed: Handed::Same,
                        room: ResolvedRoom::Pool(PoolId::Static("p".into())),
                    }),
                ),
            ),
            "09000000010000006703000000000000000100000007000000000000001900000005000000633132333409000000000000000000000001000000aa02000000bbcc01000000dd0100000001000000ee0100000000000000000000000100000070",
        ),
        (
            Event::Placed(
                serving(),
                HostReply::Child("c1234".into(), 9, ChildAnswer::None),
            ),
            "090000000100000067030000000000000001000000070000000000000019000000050000006331323334090000000000000001000000",
        ),
        (
            Event::Placed(
                serving(),
                HostReply::Child("c1234".into(), 9, ChildAnswer::Seated(vec![0xab, 0xcd])),
            ),
            "09000000010000006703000000000000000100000007000000000000001900000005000000633132333409000000000000000300000002000000abcd",
        ),
        (
            Event::Placed(
                serving(),
                HostReply::Child("c1234".into(), 9, ChildAnswer::Unavailable),
            ),
            "090000000100000067030000000000000001000000070000000000000019000000050000006331323334090000000000000002000000",
        ),
        (
            Event::Placed(serving(), HostReply::Awake(AwakeWhy::Session)),
            "09000000010000006703000000000000000100000007000000000000001a00000000000000",
        ),
        (
            Event::Placed(serving(), HostReply::Awake(AwakeWhy::TriggerDue)),
            "09000000010000006703000000000000000100000007000000000000001a00000004000000",
        ),
        (
            Event::Placed(serving(), HostReply::Awake(AwakeWhy::Control)),
            "09000000010000006703000000000000000100000007000000000000001a00000005000000",
        ),
        (
            Event::Placed(serving(), HostReply::Awake(AwakeWhy::DeployHold)),
            "09000000010000006703000000000000000100000007000000000000001a00000006000000",
        ),
        (
            Event::Placed(serving(), HostReply::HorizonTimeAsk(9)),
            "09000000010000006703000000000000000100000007000000000000001b0000000900000000000000",
        ),
        (
            Event::Placed(serving(), HostReply::Staged(4, vec![6])),
            "09000000010000006703000000000000000100000007000000000000001100000004000000000000000100000006",
        ),
        (
            Event::Placed(
                serving(),
                HostReply::Opened(PlaceReady {
                    version: 4,
                    store_hi: 1,
                    store_lo: 2,
                    release: vec![5],
                    ready_ns: 99,
                    ingress_sockets: 260,
                    read: vec![],
                    describe: vec![],
                }),
            ),
            "0900000001000000670300000000000000010000000700000000000000000000000400000000000000010000000000000002000000000000000100000005630000000000000004010000000000000000000000000000",
        ),
        (
            Event::Placed(
                serving(),
                HostReply::Imported(vec![0xaa], vec![0xbb], vec![b"t".to_vec()], vec![0xdd]),
            ),
            "09000000010000006703000000000000000100000007000000000000000400000001000000aa01000000bb01000000010000007401000000dd",
        ),
        (
            Event::Placed(serving(), HostReply::StoreMismatch(1, 2, 3, 4)),
            "09000000010000006703000000000000000100000007000000000000000a0000000100000000000000020000000000000003000000000000000400000000000000",
        ),
        (
            Event::Placed(
                Child {
                    group: group(),
                    role: Role::Install(1),
                },
                HostReply::InstallRefused(InstallRefusal::WrongVersion(2)),
            ),
            "09000000010000006703000000000000000000000001000000000000000b000000080000000200000000000000",
        ),
        (
            Event::Placed(serving(), HostReply::BackedUp(1, 2, 9, "b".into())),
            "09000000010000006703000000000000000100000007000000000000000c0000000100000000000000020000000000000009000000000000000100000062",
        ),
        (
            Event::Placed(
                serving(),
                HostReply::Deposed(
                    5,
                    vec![0xaa, 0xbb],
                    Some(Origin {
                        epoch: 5,
                        attempt: vec![1],
                        class: ClaimClass::Continue,
                        permit_epoch: 2,
                        permit_attempt: vec![2],
                    }),
                ),
            ),
            "09000000010000006703000000000000000100000007000000000000000d000000050000000000000002000000aabb01000000050000000000000001000000010100000002000000000000000100000002",
        ),
        (
            Event::Answered(preparing(), vec![1, 2]),
            "0c000000010000006703000000000000000400000008070605040302011817161514131211020000000102",
        ),
        (Event::Fenced, "0a000000"),
        (Event::Collected(3), "0b0000000300000000000000"),
        (Event::CollectFailed, "27000000"),
        (
            Event::ForkRan(attempt(), 5, b"j".to_vec()),
            "29000000080706050403020118171615141312110500000000000000010000006a".into(),
        ),
        (
            Event::PlaceDropped(173, 2),
            "28000000ad000000000000000200000000000000",
        ),
        (
            Event::AssetsStaged(attempt(), vec![0x5a; 32]),
            "2100000008070605040302011817161514131211200000005a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a",
        ),
        (
            Event::Need(
                attempt(),
                vec![
                    ObjectKey {
                        kind: ObjectKind::Group,
                        hash: ContentHash([0xaa; 32]),
                    },
                    ObjectKey {
                        kind: ObjectKind::ForeignArchive,
                        hash: ContentHash([0xbb; 32]),
                    },
                ],
                true,
            ),
            "0d00000008070605040302011817161514131211020000000000000020000000aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa0300000020000000bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb01",
        ),
        (
            Event::Admitted(
                attempt(),
                vec![0xcc; 32],
                Summary {
                    root_limit: 1024,
                    old_root_limit: 2048,
                    grants: Grants {
                        added: vec!["Clock".into()],
                        removed: vec!["Dir=a".into()],
                    },
                    bindings: vec![hirsel_core_driver::native::recipe_grants::EntryBinding {
                        kind: hirsel_core_ids::launch::GrantKind::Clock,
                        slot: 3,
                        param: "clock".into(),
                        values: vec!["Clock".into()],
                        policy: None,
                        hub: None,
                    }],
                    dedicated: Some("Env".into()),
                    target: "t".into(),
                    n_place: 3,
                    sizing: None,
                    gate: None,
                },
                "l".into(),
            ),
            "0e0000000807060504030201181716151413121120000000cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc000400000000000000080000000000000100000005000000436c6f636b01000000050000004469723d6101000000020000000300000005000000636c6f636b0100000005000000436c6f636b00000000000000000100000003000000456e76010000007403000000000000000000000000000000010000006c",
        ),
        (
            Event::Admitted(
                attempt(),
                vec![0xcc; 32],
                Summary {
                    root_limit: 1024,
                    old_root_limit: 2048,
                    grants: Grants {
                        added: vec!["Clock".into()],
                        removed: vec!["Dir=a".into()],
                    },
                    bindings: vec![hirsel_core_driver::native::recipe_grants::EntryBinding {
                        kind: hirsel_core_ids::launch::GrantKind::Hub,
                        slot: 3,
                        param: "vendor".into(),
                        values: vec!["complete".into()],
                        policy: None,
                        hub: Some(hirsel_core_ir::normal::HubSchemas {
                            argument: b"A".to_vec(),
                            result: b"RR".to_vec(),
                        }),
                    }],
                    dedicated: None,
                    target: "t".into(),
                    n_place: 3,
                    sizing: None,
                    gate: Some(Green {
                        tree: vec![0xaa],
                        root: vec![0xbb],
                        toolchain: vec![0xcc],
                    }),
                },
                "l".into(),
            ),
            "0e0000000807060504030201181716151413121120000000cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc000400000000000000080000000000000100000005000000436c6f636b01000000050000004469723d610100000015000000030000000600000076656e646f720100000008000000636f6d706c6574650000000001000000010000004102000000525200000000010000007403000000000000000100000001000000aa01000000bb01000000cc00000000010000006c",
        ),
        (
            Event::Assembled(attempt(), (0..32).collect(), vec![0xdd; 32], 5, 6),
            "0f0000000807060504030201181716151413121120000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20000000dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd05000000000000000600000000000000",
        ),
        (
            Event::AdmissionFailed(attempt(), Failure::Denied("no".into())),
            "100000000807060504030201181716151413121100000000020000006e6f",
        ),
        (
            Event::AdmissionFailed(attempt(), Failure::Red(vec!["a".into(), "b".into()])),
            "1000000008070605040302011817161514131211050000000200000001000000610100000062",
        ),
        (
            Event::AdmissionFailed(attempt(), Failure::GateLost("x".into())),
            "1000000008070605040302011817161514131211060000000100000078",
        ),
        (
            Event::AdmissionFailed(attempt(), Failure::MissingRecipe(vec![0xab, 0xcd])),
            "10000000080706050403020118171615141312110a00000002000000abcd",
        ),
        (
            Event::AdmissionFailed(
                attempt(),
                Failure::CodeMissing(vec![0xab, 0xcd], "x".into()),
            ),
            "10000000080706050403020118171615141312110b00000002000000abcd0100000078",
        ),
        (
            Event::AdmissionFailed(
                attempt(),
                Failure::Pack7 {
                    row: 7,
                    symbol: "sym".into(),
                    class: "launch".into(),
                },
            ),
            "100000000807060504030201181716151413121107000000070000000300000073796d060000006c61756e6368",
        ),
        (
            Event::CutoverResult(serving(), attempt(), HostReply::Installed(4, true)),
            "11000000010000006703000000000000000100000007000000000000000807060504030201181716151413121105000000040000000000000001",
        ),
        (Event::StoreDeleted("g".into()), "130000000100000067"),
        (
            Event::PlacesAsked(serving(), 2, "p".into(), vec![0x02, 0xaa]),
            "1400000001000000670300000000000000010000000700000000000000020000000000000001000000700200000002aa",
        ),
        (Event::PlaceSought("g".into()), "150000000100000067"),
        (
            Event::PlacesCancelled(serving(), 2),
            "32000000010000006703000000000000000100000007000000000000000200000000000000",
        ),
        (
            Event::EdgeRowsRefused(vec![EdgeRefused {
                name: "a".into(),
                version: 9,
                reason: "expired".into(),
            }]),
            "2600000001000000010000006109000000000000000700000065787069726564",
        ),
        (
            Event::LinkEnded(
                3,
                End {
                    status: Status::Code(66),
                    report: None,
                    readable: false,
                    oom_kills: None,
                    ordered_stop: false,
                },
            ),
            "160000000300000000000000000000004200000000000000000000000000",
        ),
    ];
    for (value, expected) in &requests {
        assert_eq!(value.encode(), hex(expected), "{value:?}");
        assert_eq!(&Request::decode(&hex(expected)).unwrap(), value);
    }
    // The same seated Serve as sent before the managed archive was removed: its
    // trailing managed-archive option after `packed_only` is refused, never read as later fields.
    assert!(Request::decode(&hex("030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610100000007000000000000000500000000000000fa0000000000000001000000060000000000000001000000010000000000000002000000000000000000000003000000ff008000000000010000000900000000000000200000000a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a030000000000000007000000000000000f00000068747470733a2f2f73332e746573740900000075732d656173742d31050000006472696c6c0e000000666c6565742f617263686976652f01000000010000000000000002000000000000000c00000000000000010000001e000000200000000b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0200000000000000200000000b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0300000000000000fa00000000000000000000000000000001000000ad0000000000000002000000000000000100000013000000687474703a2f2f3132372e302e302e313a34320900000075732d656173742d31050000006472696c6c10000000666c6565742f706c6163652f3137332f00000000")).is_err());
    assert!(Request::decode(&hex("030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610100000007000000000000000500000000000000fa0000000000000001000000060000000000000001000000010000000000000002000000000000000000000003000000ff00800000000000000000010000000200000005000000010203040564000000000000000000000001000000ad0000000000000002000000000000000100000013000000687474703a2f2f3132372e302e302e313a34320900000075732d656173742d31050000006472696c6c10000000666c6565742f706c6163652f3137332f00000000")).is_err());
    for (value, expected) in &events {
        assert_eq!(value.encode(), hex(expected), "{value:?}");
        assert_eq!(&Event::decode(&hex(expected)).unwrap(), value);
    }
    // Start, group, assembly, args, install tag, gen 1, genesis tag.
    let prefix = hex(
        "030000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f01000000010000006100000000010000000000000000000000",
    );
    let frame = |size: usize| {
        let mut bytes = prefix.clone();
        bytes.extend_from_slice(&(size as u32).to_le_bytes());
        bytes.resize(bytes.len() + size, 0xff);
        // No recording, release generation, place, seat, memory, net or core allowances.
        bytes.extend_from_slice(&[0; 32]);
        for _ in 0..6 {
            bytes.extend_from_slice(&0u32.to_le_bytes());
        }
        bytes
    };
    assert_eq!(
        Request::decode(&frame(MAX_MOVE_ENVELOPE)).unwrap(),
        launch(Mode::Install(
            1,
            InstallKind::Genesis,
            vec![0xff; MAX_MOVE_ENVELOPE],
        ))
    );
    let size = MAX_MOVE_ENVELOPE + 1;
    let error = Request::decode(&frame(size)).unwrap_err();
    assert_eq!(
        error.get_ref().unwrap().downcast_ref(),
        Some(&MoveEnvelopeTooLarge(size))
    );
    let mut old = prefix;
    old.extend_from_slice(&0u32.to_le_bytes());
    assert!(Request::decode(&old).is_err());
}

#[path = "session_refusal_laws.rs"]
mod refusal;

pub(in crate::launcher) fn serve_fixture(activation: u64, candidate: Option<u64>) -> Serve {
    Serve {
        activation,
        idle: 250,
        candidate,
        store_id: None,
        witness: None,
        move_envelope: Vec::new(),
        room: ServingRoom::OwnerPool("g".into()),
        horizon: Vec::new(),
        recipe: None,
        hub_bindings: Vec::new(),
        classes: Vec::new(),
    }
}

#[path = "session_journal_law.rs"]
mod journal;

#[path = "session_hub_laws.rs"]
mod hub;

#[path = "session_fork_law.rs"]
mod fork;

#[path = "session_manifest_law.rs"]
mod manifest;

#[path = "session_handover_laws.rs"]
mod handover;
