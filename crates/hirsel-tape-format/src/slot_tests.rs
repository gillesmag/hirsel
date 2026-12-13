use super::launch::{read_launch, write_launch};
use super::*;
use hirsel_core_ids::launch::Metadata;

fn hex(text: &str) -> Vec<u8> {
    let text: String = text.split_whitespace().collect();
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn hub_binding() -> Vec<u8> {
    hex(
        "15000000 03000000 06000000 76656e646f72 01000000 08000000 636f6d706c657465
         00000000 01000000 01000000 41 02000000 5252",
    )
}

fn decode(bytes: &[u8]) -> Result<Vec<Frame>, Corrupt> {
    Decoder::default().block(bytes, false)
}

fn encode(frames: &[Frame]) -> Vec<u8> {
    let mut encoder = Encoder::default();
    let mut out = Vec::new();
    for frame in frames {
        let (bytes, data) = encoder.frame(frame).unwrap();
        out.extend_from_slice(&bytes);
        data.iter().for_each(|chunk| out.extend_from_slice(chunk));
    }
    out
}

#[test]
fn slot_grant_keeps_the_exact_binding_of_its_own_kind() {
    let binding = hub_binding();
    let n = binding.len() as u8;
    assert_eq!(n, 53);
    let frame = Frame::Grant {
        gap: 0,
        body: GrantBody::Slot {
            kind: SlotGrant::Hub,
            binding: binding.clone(),
        },
    };
    let fixture = [&[F_GRANT, 0, GrantKind::Hub as u8, n, n][..], &binding].concat();
    assert_eq!(encode(std::slice::from_ref(&frame)), fixture);
    assert_eq!(decode(&fixture), Ok(vec![frame.clone()]));
    let split = [
        &[F_GRANT, 0, GrantKind::Hub as u8, n, 1, binding[0]][..],
        &[F_DATA, n - 1],
        &binding[1..],
    ]
    .concat();
    assert_eq!(decode(&split), Ok(vec![frame]));
    let forged = |kind: GrantKind, body: &[u8]| {
        let n = body.len() as u8;
        [&[F_GRANT, 0, kind as u8, n, n][..], body].concat()
    };
    let mut trailing = binding.clone();
    trailing.push(0);
    let clock = hex(
        "02000000 03000000 05000000 636c6f636b 01000000 05000000 436c6f636b
                     00000000 00000000",
    );
    for refused in [
        forged(GrantKind::Places, &binding),
        forged(GrantKind::ChildCall, &binding),
        forged(GrantKind::Hub, &clock),
        forged(GrantKind::Hub, &trailing),
        forged(GrantKind::Hub, &binding[..52]),
    ] {
        assert_eq!(decode(&refused), Err(Corrupt), "{refused:?}");
    }
    let split = [
        &[F_GRANT, 0, GrantKind::Places as u8, n, 1, binding[0]][..],
        &[F_DATA, n - 1],
        &binding[1..],
    ]
    .concat();
    assert_eq!(decode(&split), Err(Corrupt));
}

#[test]
fn seed_grant_keeps_nothing() {
    let seed = Frame::Grant {
        gap: 0,
        body: GrantBody::Bare(BareGrant::Seed),
    };
    let fixture = [F_GRANT, 0, GrantKind::Seed as u8];
    assert_eq!(encode(std::slice::from_ref(&seed)), fixture);
    assert_eq!(decode(&fixture), Ok(vec![seed]));
    assert_eq!(
        decode(&[F_GRANT, 0, GrantKind::Seed as u8, 0]),
        Err(Corrupt)
    );
}

#[test]
fn unit_snapshot_carrying_a_slot_or_seed_is_corrupt() {
    let snapshot = |kind: GrantKind| [0, 1, 1, 5, kind as u8, 1, 0];
    assert!(CanonicalValue::decode(&snapshot(GrantKind::Dir)).is_ok());
    for kind in [
        GrantKind::Places,
        GrantKind::Seed,
        GrantKind::Hub,
        GrantKind::ChildCall,
    ] {
        assert_eq!(
            CanonicalValue::decode(&snapshot(kind)),
            Err(Corrupt),
            "{kind:?}"
        );
    }
}

const BIRTH: &str = "cabcdefghijklmnopqrstuvwxyz234567abcdefgh";

fn managed() -> Metadata {
    Metadata::embedded(Some([7; 32]), "app@1/main/serve", 3, false)
        .with_launch_identity(Some([4; 32]), true)
        .with_wake(250)
        .with_witness(Some(9))
        .with_serving_generation(5)
        .with_caller_birth(Some(BIRTH.into()))
}

#[test]
fn launch_snapshot_bytes_and_the_managed_round_trip() {
    let build = [1; 32];
    let launch = managed();
    let mut arg = vec![0];
    write_launch(&mut arg, &launch, true, &build).unwrap();
    let fields = launch.serving_fields();
    let stack = launch.foreign.wasm_stack.to_le_bytes();
    let mut fixture = vec![0, 2 | 4 | 8 | 16 | 32];
    put_varint(&mut fixture, fields.len() as u64);
    fixture.extend_from_slice(&fields);
    fixture.extend_from_slice(BIRTH.as_bytes());
    fixture.extend_from_slice(&stack);
    fixture.extend_from_slice(&build);
    assert_eq!(arg, fixture);
    let (read, was_managed, read_build) = read_launch(&arg, [0; 32]).unwrap();
    assert!(was_managed);
    assert_eq!(read_build, build);
    assert_eq!(read.serving_fields(), fields);
    assert_eq!(read.caller_birth(), Some(BIRTH));

    let plain = Metadata::embedded(Some([7; 32]), "t", 3, false).with_wake(250);
    let mut arg = vec![0];
    write_launch(&mut arg, &plain, false, &build).unwrap();
    let fixture = [
        &[0, 4, 32][..],
        &[7; 32],
        &[1, b't'],
        &3u64.to_le_bytes(),
        &250u64.to_le_bytes(),
        &stack,
        &build,
    ]
    .concat();
    assert_eq!(arg, fixture);
    let (read, was_managed, _) = read_launch(&arg, [4; 32]).unwrap();
    assert!(!was_managed && read.is_wake() && read.idle_ms() == 250);
    assert_eq!(read.cores(), 0);

    let mut with_cores = vec![0];
    write_launch(
        &mut with_cores,
        &plain.clone().with_cores(300),
        false,
        &build,
    )
    .unwrap();
    let mut expected = fixture;
    expected[1] |= 64;
    let at = expected.len() - build.len();
    expected.splice(at..at, [0xac, 0x02]);
    assert_eq!(with_cores, expected);
    assert_eq!(read_launch(&with_cores, [4; 32]).unwrap().0.cores(), 300);
    expected.splice(at..at + 2, [0x80, 0x80, 0x80, 0x80, 0x10]);
    assert!(matches!(read_launch(&expected, [4; 32]), Err(Corrupt)));

    let birth = |b: &str| plain.clone().with_caller_birth(Some(b.into()));
    assert!(write_launch(&mut Vec::new(), &birth(BIRTH), false, &build).is_err());
    let upper = BIRTH.replace('a', "A");
    assert!(write_launch(&mut Vec::new(), &birth(&upper), true, &build).is_err());
}

#[test]
fn run_route_reads_the_recorded_executable_for_both_launch_forms() {
    use crate::{Chooser, Grants, Header, TapeKind, block, run_route};
    use hirsel_core_ids::ContentHash;
    use std::io::Read;

    let tape_id = [3; 16];
    let plain = Metadata::embedded(Some([8; 32]), "x86_64-unknown-linux-gnu", 3, false);
    for (launch, managed, digest) in [(plain, false, [8; 32]), (managed(), true, [7; 32])] {
        let mut arg = vec![1, 3, b'a', b'r', b'g'];
        write_launch(&mut arg, &launch, managed, &[9; 32]).unwrap();
        let header = Header {
            kind: TapeKind::Run(Grants::default()),
            tape_id,
            identity: b"app@1/main/serve".to_vec(),
            revision: [4; 32],
            charge_policy: 0,
            limit: 65_536,
            bound: 0,
            chooser: Chooser::Fifo,
            arg,
        };
        let bytes = block(&tape_id, 0, 0, &header.encode(header.revision).unwrap());
        let mut input = bytes.as_slice();
        assert_eq!(
            run_route(|buf| input.read(buf)).unwrap(),
            (tape_id, Some(ContentHash(digest))),
        );
    }
}

#[test]
fn launch_snapshot_refuses_unknown_and_inconsistent_flags() {
    let mut arg = vec![0];
    write_launch(&mut arg, &managed(), true, &[1; 32]).unwrap();
    let read = |arg: &[u8]| read_launch(arg, [0; 32]).map(|_| ());
    assert_eq!(read(&arg), Ok(()));
    let with_flags = |flags: u8| {
        let mut a = arg.clone();
        a[1] = flags;
        a
    };
    for flags in [
        2 | 4 | 8 | 16 | 32 | 64,
        2 | 4 | 8 | 16 | 32 | 128,
        3 | 4 | 8 | 16 | 32,
        2 | 8 | 32,
        2 | 4 | 16 | 32,
        2 | 4 | 8 | 32,
    ] {
        assert_eq!(read(&with_flags(flags)), Err(Corrupt), "{flags}");
    }
    let unmanaged = [0, 32, 0, 0]
        .iter()
        .chain(&[0; 8])
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(read(&unmanaged), Err(Corrupt));
    let at = arg.len() - 32 - 8 - 41;
    for (offset, byte) in [(5, b'A'), (0, b'd'), (7, b'1')] {
        let mut a = arg.clone();
        a[at + offset] = byte;
        assert_eq!(read(&a), Err(Corrupt), "{offset}");
    }
    assert_eq!(read(&arg[..arg.len() - 1]), Err(Corrupt));
    assert_eq!(read(&[&arg[..], &[0]].concat()), Err(Corrupt));
}

fn issue_done(opcode: u8, out: Out) -> Vec<Frame> {
    vec![
        Frame::Issue {
            task: 3,
            op: opcode,
            object: 1,
            args: Args::of(b"slot"),
            send_target: None,
        },
        Frame::Done {
            gap: 0,
            task: 3,
            out,
        },
    ]
}

fn answer(status: Status, payload: Vec<u8>) -> Out {
    Out {
        status,
        payload,
        ..Out::default()
    }
}

#[test]
fn slot_done_payloads_keep_exactly_the_answer() {
    use Status::{Aborted, Ok};
    let max = hirsel_core_ids::launch::exchange::MAX_ARGUMENT;
    let reply = |n: usize| [&[0][..], &vec![7; n]].concat();
    let admitted = [
        (op::HUB_CALL, answer(Ok, reply(0))),
        (op::HUB_CALL, answer(Ok, reply(max))),
        (op::HUB_CALL, answer(Ok, vec![3])),
        (op::CHILD_CALL, answer(Ok, vec![24])),
        (op::CHILD_CALL, answer(Aborted, vec![])),
        (op::PLACES_CALL, answer(Ok, vec![4])),
        (op::PLACES_CALL, answer(Ok, reply(max))),
        (op::SEED_READ, answer(Ok, vec![])),
        (op::SEED_READ, answer(Ok, vec![5; PAYLOAD_CHUNK + 3])),
        (op::PLACE_LINK_OPEN, answer(Ok, reply(42))),
        (op::PLACE_LINK_OPEN, answer(Ok, vec![5])),
        (op::PLACE_LINK_SEND, answer(Ok, vec![0])),
        (op::PLACE_LINK_RECV, answer(Ok, reply(262_144))),
    ];
    for (opcode, out) in admitted {
        let frames = issue_done(opcode, out);
        assert_eq!(decode(&encode(&frames)), core::result::Result::Ok(frames));
    }
    let refused = [
        (op::HUB_CALL, answer(Ok, reply(max + 1))),
        (op::HUB_CALL, answer(Ok, vec![1])),
        (op::CHILD_CALL, answer(Ok, vec![3, 0])),
        (op::PLACES_CALL, answer(Ok, vec![])),
        (op::PLACES_CALL, answer(Ok, vec![1])),
        (op::PLACES_CALL, answer(Ok, reply(max + 1))),
        (op::SEED_READ, answer(Aborted, vec![1])),
        (op::CHILD_CALL, answer(Aborted, vec![3])),
        (op::PLACE_LINK_OPEN, answer(Ok, vec![0])),
        (op::PLACE_LINK_SEND, answer(Ok, vec![0, 1])),
        (op::PLACE_LINK_RECV, answer(Ok, vec![])),
        (
            op::HUB_CALL,
            Out {
                value: 3,
                ..answer(Ok, vec![3])
            },
        ),
    ];
    for (opcode, out) in refused {
        let frames = issue_done(opcode, out.clone());
        assert_eq!(decode(&encode(&frames)), Err(Corrupt), "{opcode} {out:?}");
    }
}
