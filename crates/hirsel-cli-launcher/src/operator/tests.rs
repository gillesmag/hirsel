//! The operator socket's wire vectors, shared with operator_wire.hirsel.
use super::*;
use hirsel_core_driver::code_admission::ObjectKind;
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::launch::GrantKind;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
fn d() -> Vec<u8> {
    vec![0x21; 16]
}
fn group() -> Group {
    Group {
        name: "g".into(),
        incarnation: 3,
    }
}
fn registration() -> Box<Registration> {
    Box::new(Registration {
        name: "g".into(),
        tenant: "t".into(),
        desired: b"row".to_vec(),
        trusted: false,
        listen: "127.0.0.1:9".into(),
        memory: Some(4096),
        args: vec!["--port".into()],
        record: Some(Record { retention_s: 60 }),
        fronts: vec![Front {
            names: vec![FrontName {
                name: "edge.example".into(),
                challenge: Some(FrontChallenge::TlsAlpn01),
            }],
            forward: Forward::Stream,
        }],
        packages: vec![[0xee; 32]],
        classes: vec![ClassLine {
            param: "r".into(),
            code: Code::Pinned([0xdd; 32]),
            ceiling: crate::operator::ClassCeiling {
                cores: None,
                other: vec![CeilingBinding {
                    kind: GrantKind::Clock,
                    parameter: None,
                    values: vec!["Clock".into()],
                }],
            },
            room: Some(ClassRoom::Pool("tenant".into())),
            fork: Some(true),
            origin: Some(ClassOrigin::Suffix("*.apps.example".into())),
            asset_bytes: 0,
            children: 5,
            memory: None,
            retire: Disposal::Delete,
            net_allowances: None,
        }],
        assets: None,
        pitr_days: Some(30),
        affinity: None,
        net_allowances: None,
        core_allowances: None,
    })
}

fn condition() -> Precondition {
    Precondition {
        name: "g".into(),
        generation: 3,
        predecessor: Some(2),
        assembly: vec![],
        store_id: None,
        policy_digest: vec![],
    }
}
fn attempt() -> Attempt {
    Attempt {
        hi: 0x0102030405060708,
        lo: 0x1112131415161718,
    }
}
fn state(phase: Phase) -> Answer {
    Answer::State(
        d(),
        Principal::Uid(1001),
        group(),
        Input::Publication(vec![1]),
        phase,
    )
}
fn report(pause: Pause) -> Report {
    Report {
        fetch_ns: None,
        assemble_ns: None,
        pause,
        preview: Preview::default(),
    }
}
fn grants() -> Grants {
    Grants {
        added: vec!["Clock".into()],
        removed: vec!["Dir=a".into()],
    }
}
// A Prepared-stage decision: tree aa, no H, the grant diff, a migration and one unmatched
// held entry path.
fn decision() -> Decision {
    Decision {
        gate_toolchain: None,
        tree: Some(vec![0xaa]),
        root: None,
        stage: DecisionStage::Prepared,
        grants: grants(),
        approvals: None,
        migration: Some(Migration {
            plan_digest: vec![0xdd],
            digest: vec![0xbb],
            changes: vec!["t".into()],
        }),
        triggers: TriggerReport {
            rows: Vec::new(),
            unmatched: vec![vec![0x03]],
        },
        sizing: None,
        classes: vec![ClassCount {
            param: "repos".into(),
            children: 3,
        }],
    }
}

// The two endpoints share the frame ceiling of the operator protocol.
#[test]
fn protocol_constants_agree_with_hirsel() {
    let source = include_str!("../../../../core/programs/platform/operator.hirsel");
    assert!(
        source
            .lines()
            .any(|line| line == format!("pub const MAX_FRAME: u64 = {MAX_FRAME}u64"))
    );
    let answer = Answer::Error(Class::Invalid, "x".repeat(128));
    let bytes = answer.encode();
    let total = bytes.len() as u64;
    let first = Answer::Part(total, 0, bytes[..7].to_vec());
    let last = Answer::Part(total, 7, bytes[7..].to_vec());
    let read = |cap, frames: &[Answer]| {
        let (mut sender, stream) = UnixStream::pair().unwrap();
        for frame in frames {
            let body = frame.encode();
            sender
                .write_all(&(body.len() as u32).to_le_bytes())
                .unwrap();
            sender.write_all(&body).unwrap();
        }
        drop(sender);
        Connection::stream(stream, cap).recv()
    };
    assert_eq!(
        read(total, std::slice::from_ref(&answer)).unwrap(),
        Some(answer.clone())
    );
    assert!(read(total - 1, std::slice::from_ref(&answer)).is_err());
    assert_eq!(
        read(512, &[first.clone(), last.clone()]).unwrap(),
        Some(answer)
    );
    assert!(read(total - 1, &[first.clone(), last]).is_err());
    assert!(read(512, std::slice::from_ref(&first)).is_err());
    assert!(read(512, &[first, Answer::Part(total, 8, bytes[7..].to_vec())]).is_err());
}

// The expected bytes are shared with core/programs/platform/operator_wire.hirsel. They were
// derived from core/std/api/codec.md's format by an encoder written apart from both
// implementations.
#[test]
fn class_wire_refuses_split_or_repeated_core_grants() {
    let mut line = registration().classes.remove(0);
    line.ceiling.cores = Some(CoreAllowances { dedicated: 2 });
    let grant = |n: u32| CeilingBinding {
        kind: GrantKind::Cores,
        parameter: None,
        values: vec![n.to_string()],
    };
    for bindings in [vec![], vec![grant(1)], vec![grant(2), grant(2)]] {
        // The old class carried the allowance after the network policy.
        let mut old = Writer(Vec::new());
        line.param.put(&mut old);
        line.code.put(&mut old);
        bindings.put(&mut old);
        line.children.put(&mut old);
        line.memory.put(&mut old);
        line.retire.put(&mut old);
        line.room.put(&mut old);
        line.fork.put(&mut old);
        line.origin.put(&mut old);
        line.asset_bytes.put(&mut old);
        line.net_allowances.put(&mut old);
        line.ceiling.cores.put(&mut old);
        assert!(ClassLine::decode(&old.0).is_err());
    }
    for cores in [None, Some(CoreAllowances { dedicated: 2 })] {
        line.ceiling.cores = cores;
        line.ceiling.other = vec![grant(2)];
        assert!(ClassLine::decode(&line.encode()).is_err());
    }
}

#[test]
fn operator_vectors() {
    let asks = [
        (
            Ask::ForkReserveReply(
                ForkReservation {
                    fleet: b"f".to_vec(),
                    request: b"r".to_vec(),
                    place: 1,
                    group: "g".into(),
                    group_incarnation: 2,
                    candidate: 3,
                    node: 4,
                    incarnation: 5,
                    scope: b"s".to_vec(),
                    stream: ("t".into(), 6, 7),
                    attempt: InlineBytes([8; 16]),
                    generation: 9,
                    plan: InlineBytes([10; 32]),
                    binding: InlineBytes([11; 32]),
                    child: CatalogStore { hi: 12, lo: 13 },
                    pool: b"p".to_vec(),
                    cut: None,
                },
                ForkReserveResult::ForkReserveRefused(PlaceWhy::Taken),
                b"z".to_vec(),
            ),
            "3e00000001000000660100000072010000000000000001000000670200000000000000030000000400000000000000050000000000000001000000730100000074060000000000000007000000000000000808080808080808080808080808080809000000000000000a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0c000000000000000d000000000000000100000070000000000100000000000000010000007a",
        ),
        (
            Ask::ForkSourceObserved(
                ForkSourceQuery {
                    fleet: b"f".to_vec(),
                    node: 1,
                    incarnation: 2,
                    group: "g".into(),
                    group_incarnation: 3,
                    allocation_attempt: 4,
                    scope: b"s".to_vec(),
                    expected: CatalogStore { hi: 5, lo: 6 },
                    attempt: InlineBytes(std::array::from_fn(|i| i as u8)),
                    job_generation: 7,
                    round: 8,
                },
                ForkSourceState::ForkNoHistory,
                b"z".to_vec(),
            ),
            "3c0000000100000066010000000000000002000000000000000100000067030000000000000004000000010000007305000000000000000600000000000000000102030405060708090a0b0c0d0e0f0700000000000000080000000000000001000000010000007a",
        ),
        (
            Ask::Begin(
                d(),
                condition(),
                BeginInput::Attested(vec![0xcc; 32]),
                vec!["f".into()],
                vec!["e".into()],
                registration(),
                true,
            ),
            "000000001000000021212121212121212121212121212121010000006703000000000000000100000002000000000000000000000000000000000000000000000020000000cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc01000000010000006601000000010000006501000000670100000074000b0000003132372e302e302e313a3901000000001000000000000001000000060000002d2d706f7274010000003c0000000000000001000000010000000c000000656467652e6578616d706c650100000001000000010000000100000020000000eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee0100000001000000720000000020000000dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd0100000002000000000000000100000005000000436c6f636b000000000500000000000000000000000100000001000000000000000600000074656e616e74010000000101000000000000000e0000002a2e617070732e6578616d706c6500000000000000000000000003000000726f7700000000010000001e00000000000000000000000000000001",
        ),
        (
            Ask::Begin(
                d(),
                condition(),
                BeginInput::Source {
                    manifest: vec![1],
                    gate: true,
                },
                Vec::new(),
                Vec::new(),
                registration(),
                false,
            ),
            "0000000010000000212121212121212121212121212121210100000067030000000000000001000000020000000000000000000000000000000000000002000000010000000101000000000000000001000000670100000074000b0000003132372e302e302e313a3901000000001000000000000001000000060000002d2d706f7274010000003c0000000000000001000000010000000c000000656467652e6578616d706c650100000001000000010000000100000020000000eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee0100000001000000720000000020000000dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd0100000002000000000000000100000005000000436c6f636b000000000500000000000000000000000100000001000000000000000600000074656e616e74010000000101000000000000000e0000002a2e617070732e6578616d706c6500000000000000000000000003000000726f7700000000010000001e00000000000000000000000000000000",
        ),
        (
            Ask::Data(d(), attempt(), vec![1, 2]),
            "01000000100000002121212121212121212121212121212108070605040302011817161514131211020000000102",
        ),
        (
            Ask::End(d(), attempt()),
            "02000000100000002121212121212121212121212121212108070605040302011817161514131211",
        ),
        (
            Ask::Confirm(d(), attempt(), vec![0xdd; 32]),
            "0300000010000000212121212121212121212121212121210807060504030201181716151413121120000000dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
        ),
        (
            Ask::Status(d()),
            "040000001000000021212121212121212121212121212121",
        ),
        (
            Ask::Resolve(vec![0x31; 16]),
            "050000001000000031313131313131313131313131313131",
        ),
        (Ask::Lookup("g".into()), "060000000100000067"),
        (Ask::Backup("g".into()), "090000000100000067"),
        (
            Ask::StackRollback(vec![0xcc; 32]),
            "2900000020000000cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        ),
        (
            Ask::Decide(
                d(),
                vec![0xaa],
                Verdict::Approve(Fates {
                    all: Some(HeldFate::Release),
                    entries: Vec::new(),
                }),
            ),
            "08000000100000002121212121212121212121212121212101000000aa00000000010000000000000000000000",
        ),
        (
            Ask::Register(
                d(),
                registration(),
                Input::Publication(vec![1]),
                Vec::new(),
                Vec::new(),
                condition(),
                false,
            ),
            "07000000100000002121212121212121212121212121212101000000670100000074000b0000003132372e302e302e313a3901000000001000000000000001000000060000002d2d706f7274010000003c0000000000000001000000010000000c000000656467652e6578616d706c650100000001000000010000000100000020000000eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee0100000001000000720000000020000000dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd0100000002000000000000000100000005000000436c6f636b000000000500000000000000000000000100000001000000000000000600000074656e616e74010000000101000000000000000e0000002a2e617070732e6578616d706c6500000000000000000000000003000000726f7700000000010000001e00000000000000000000000000000001000000010000000100000000000000000100000067030000000000000001000000020000000000000000000000000000000000000000",
        ),
        (
            Ask::PlaceRefused(PlaceRefusal {
                request: vec![0x21; 16],
                why: PlaceWhy::Full,
                signature: vec![0xee; 2],
            }),
            "3000000010000000212121212121212121212121212121210100000002000000eeee",
        ),
    ];
    let answers = [
        (
            Answer::State(
                d(),
                Principal::Uid(1001),
                group(),
                Input::Attested(vec![0xcc; 32]),
                Phase::AwaitInput(attempt()),
            ),
            "00000000100000002121212121212121212121212121212100000000e9030000010000006703000000000000000000000020000000cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc0000000008070605040302011817161514131211",
        ),
        (
            state(Phase::Pending(attempt(), 5)),
            "00000000100000002121212121212121212121212121212100000000e90300000100000067030000000000000001000000010000000105000000080706050403020118171615141312110500000000000000",
        ),
        (
            state(Phase::Undecided(attempt(), 5, "lost".into())),
            "00000000100000002121212121212121212121212121212100000000e90300000100000067030000000000000001000000010000000106000000080706050403020118171615141312110500000000000000040000006c6f7374",
        ),
        (
            state(Phase::Installed(
                5,
                vec![0xaa; 32],
                Report {
                    fetch_ns: Some(7),
                    assemble_ns: None,
                    pause: Pause::Measured(2000),
                    preview: Preview {
                        grants: Grants {
                            added: vec!["Clock".into()],
                            removed: Vec::new(),
                        },
                        entries: vec![EntryLine {
                            identity: vec![0xee],
                            change: EntryChange::Changed,
                            previous_revision: Some(b"a".to_vec()),
                            revision: Some(b"b".to_vec()),
                        }],
                        triggers: TriggerReport {
                            rows: vec![TriggerLine {
                                class: 1,
                                kind: 1,
                                path: vec![1],
                                schema: vec![2],
                                hold: Some(HeldBy::Request(true)),
                                fate: Some(HeldFate::Cancel),
                                count: 3,
                                earliest_due: 4,
                            }],
                            unmatched: vec![vec![3]],
                        },
                        sizing: None,
                        migration: Some(Migration {
                            plan_digest: vec![0xdd],
                            digest: vec![0xbb],
                            changes: vec!["t".into()],
                        }),
                    },
                },
            )),
            "00000000100000002121212121212121212121212121212100000000e90300000100000067030000000000000001000000010000000107000000050000000000000020000000aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa0100000007000000000000000000000002000000d0070000000000000100000005000000436c6f636b000000000100000001000000ee02000000010000000100000061010000000100000062010000000100000001000000010000000101000000020100000002000000010100000001000000030000000000000004000000000000000100000001000000030100000001000000bb01000000010000007401000000dd00000000",
        ),
        (
            state(Phase::Installed(
                0,
                vec![0xaa; 32],
                report(Pause::StartFailed("x".into())),
            )),
            "00000000100000002121212121212121212121212121212100000000e90300000100000067030000000000000001000000010000000107000000000000000000000020000000aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa000000000000000004000000010000007800000000000000000000000000000000000000000000000000000000",
        ),
        (
            state(Phase::Failed(
                Class::Denied,
                "no".into(),
                report(Pause::NotStarted),
            )),
            "00000000100000002121212121212121212121212121212100000000e9030000010000006703000000000000000100000001000000010800000001000000020000006e6f00000000000000000000000000000000000000000000000000000000000000000000000000000000",
        ),
        (
            state(Phase::AwaitDecision(Box::new(decision()))),
            "00000000100000002121212121212121212121212121212100000000e90300000100000067030000000000000001000000010000000109000000000000000100000001000000aa00000000010000000100000005000000436c6f636b01000000050000004469723d61000000000100000001000000bb01000000010000007401000000dd0000000001000000010000000301000000050000007265706f730300000000000000",
        ),
        (
            Answer::Need(
                d(),
                attempt(),
                vec![Needed::Object(ObjectKey {
                    kind: ObjectKind::Group,
                    hash: ContentHash([0xaa; 32]),
                })],
                true,
            ),
            "01000000100000002121212121212121212121212121212108070605040302011817161514131211010000000000000020000000aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa01",
        ),
        (
            Answer::Need(d(), attempt(), vec![Needed::Blob([0xcc; 32])], false),
            "01000000100000002121212121212121212121212121212108070605040302011817161514131211010000000500000020000000cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc00",
        ),
        (
            Answer::Need(d(), attempt(), vec![Needed::Recipe([0xdd; 32])], true),
            "01000000100000002121212121212121212121212121212108070605040302011817161514131211010000000600000020000000dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd01",
        ),
        (
            Answer::Need(d(), attempt(), vec![Needed::AssetBlob([0xee; 32])], true),
            "01000000100000002121212121212121212121212121212108070605040302011817161514131211010000000700000020000000eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee01",
        ),
        (
            Answer::Display(d(), attempt(), vec![0xcc; 32], "foreign: x\n".into()),
            "0200000010000000212121212121212121212121212121210807060504030201181716151413121120000000cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc0b000000666f726569676e3a20780a",
        ),
        (
            Answer::Pin(Resolved::Found(vec![0xaa; 32])),
            "030000000000000020000000aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ),
        (Answer::Pin(Resolved::Gone), "0300000001000000"),
        (
            Answer::Error(Class::NotInstalledAfterRecovery, "x".into()),
            "040000000b0000000100000078",
        ),
        (Answer::Group(group()), "0500000001000000670300000000000000"),
        (
            Answer::Part(10, 0, vec![1, 2]),
            "060000000a000000000000000000000000000000020000000102",
        ),
        (
            Answer::Backup(group(), 1, 2, 9, "b".into()),
            "07000000010000006703000000000000000100000000000000020000000000000009000000000000000100000062",
        ),
        (Answer::BackupOffline, "08000000"),
        (
            Answer::AlreadyAt {
                recipe: vec![0xaa; 32],
                desired_digest: vec![0xbb; 32],
            },
            "1d00000020000000aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa20000000bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        ),
        (
            Answer::StackRollback(StackRollbackPlan {
                stack: "app".into(),
                revision: vec![0xaa; 32],
                current_head: vec![0xbb; 32],
                is_current: true,
                roots: vec![StackRollbackRoot {
                    name: "api".into(),
                    job: false,
                    action: StackRollbackAction::RollbackUnchanged("ok".into()),
                }],
            }),
            "1e0000000300000061707020000000aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa20000000bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb0101000000030000006170690002000000020000006f6b",
        ),
        (
            Answer::PlaceNeed(Some((
                173,
                PlaceWant {
                    request: vec![0x22; 16],
                    place: 173,
                    group: "g".into(),
                    group_incarnation: 3,
                    hub: "h".into(),
                    node: 0x0102030405060708,
                    incarnation: 2,
                    stream: ("s".into(), 7, 9),
                    // HorizonClassScope("h", 3, "p", 1).
                    scope: hex("010000000100000068030000000000000001000000700100000000000000"),
                    room: crate::launcher::session::ResolvedRoom::Pool(
                        crate::launcher::session::PoolId::Static("p".into()),
                    ),
                    affinity: None,
                    pool: b"q".to_vec(),
                    signature: Vec::new(),
                    net_allowances: None,
                    core_allowances: None,
                },
            ))),
            "2300000001000000ad000000000000001000000022222222222222222222222222222222ad00000000000000010000006703000000000000000100000068080706050403020102000000000000000100000073070000000000000009000000000000001e00000001000000010000006803000000000000000100000070010000000000000000000000000000000100000070000000000100000071000000000000000000000000",
        ),
        (
            Answer::Node(Node {
                enrolled: Some(7),
                incarnation: 2,
                max_places: 64,
                places: 3,
                reserved: 1,
                reservations: Vec::new(),
                assignments: Vec::new(),
                seed: None,
                link_identity_missing: false,
                stream_owed: Vec::new(),
                asking: 4,
                asking_oldest_ms: 250,
                refused: 5,
                hot: 6,
                resident_bytes: 1024,
                wanted_bytes: 2048,
                capacity_bytes: 4096,
                awake: vec![
                    (crate::launcher::session::AwakeWhy::Session, 1),
                    (crate::launcher::session::AwakeWhy::Control, 2),
                ],
                owed_count: 9,
                journal_ready: true,
                region: Some("eu-west".into()),
                dedicated_total: 3,
                net: NodeNetCapabilities {
                    tcp_kernel_bytes_total: 4_294_967_297,
                    udp_kernel_bytes_total: 8192,
                    busy_poll_us_max: 50,
                    hw_timestamps: true,
                },
            }),
            "10000000010000000700000000000000020000000000000040000000000000000300000000000000010000000000000000000000000000000000000000000000000400000000000000fa00000000000000050000000000000006000000000000000004000000000000000800000000000000100000000000000200000000000000010000000000000005000000020000000000000009000000000000000103000000010000000100000000200000000000003200000001010000000700000065752d77657374",
        ),
    ];
    for (value, expected) in &asks {
        assert_eq!(value.encode(), hex(expected), "{value:?}");
        assert_eq!(&Ask::decode(&hex(expected)).unwrap(), value);
    }
    for (value, expected) in &answers {
        assert_eq!(value.encode(), hex(expected), "{value:?}");
        assert_eq!(&Answer::decode(&hex(expected)).unwrap(), value);
    }
}

#[test]
fn uid_mismatch_hints_include_sudo_user_and_config_dir() {
    use std::os::unix::fs::PermissionsExt;

    let my_uid = operator_uid();
    assert_eq!(service_user_hint(my_uid, my_uid, None), None);

    let with_cfg = service_user_hint(0, my_uid, Some(Path::new("/var/lib/hirsel-credentials")))
        .expect("mismatch hint");
    assert!(with_cfg.contains("sudo -u "), "{with_cfg}");
    assert!(
        with_cfg.contains("env XDG_CONFIG_HOME=/var/lib/hirsel-credentials hirsel ..."),
        "{with_cfg}"
    );
    assert!(with_cfg.contains(&format!("uid {my_uid}")), "{with_cfg}");
    assert!(with_cfg.contains("current uid is 0"), "{with_cfg}");

    let unknown_uid = 999_991;
    let fallback = service_user_hint(0, unknown_uid, None).expect("fallback hint");
    assert!(fallback.contains("uid 999991"), "{fallback}");
    assert!(
        fallback.contains("sudo -u #999991 hirsel ..."),
        "{fallback}"
    );

    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    check_state_for_uid(&state, my_uid).unwrap();

    let other_uid = if my_uid == 0 { 1000 } else { 0 };
    let err = check_state_for_uid(&state, other_uid).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    let msg = err.to_string();
    assert!(
        msg.contains("the host state directory is not the operator's private directory"),
        "{msg}"
    );
    assert!(msg.contains("sudo -u "), "{msg}");
    assert!(msg.contains(&format!("uid {my_uid}")), "{msg}");
    assert!(
        msg.contains(&format!("current uid is {other_uid}")),
        "{msg}"
    );
}
