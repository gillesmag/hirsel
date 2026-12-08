use super::*;
use std::convert::Infallible;

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

fn bytes(random: &mut SplitMix64, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        out.extend_from_slice(&random.next().to_le_bytes());
    }
    out.truncate(len);
    out
}

fn encode(frames: &[Frame]) -> Vec<u8> {
    let mut encoder = Encoder::default();
    let mut payload = Vec::new();
    for frame in frames {
        let (frame_bytes, data) = encoder.frame(frame).unwrap();
        payload.extend_from_slice(&frame_bytes);
        for chunk in data {
            payload.extend_from_slice(&chunk);
        }
    }
    payload
}

fn roundtrip(frames: &[Frame], end: bool, physical: bool) -> Result<Vec<Frame>, Corrupt> {
    let payload = encode(frames);
    let mut decoder = Decoder::default();
    decoder.physical = physical;
    decoder.block(&payload, end)
}

fn roundtrip_exact(frames: &[Frame]) {
    let decoded = roundtrip(frames, false, false).unwrap();
    assert_eq!(decoded, frames);
}

fn call_part(opcode: u8) -> bool {
    matches!(
        opcode,
        op::CALL_WORD | op::CALL_PAYLOAD | op::CALL_PAYLOAD_PREFIX
    )
}

/// docs/recording.md, "Unit operations" and the served-port paragraph: these
/// operations are only ever an `OP`.
fn op_only(opcode: u8) -> bool {
    matches!(
        opcode,
        op::UNIT_SPAWN
            | op::CONN_TRY_SEND
            | op::UNIT_CANCEL
            | op::PORT_REPLY
            | op::PORT_FILL
            | op::CLOCK_IDLE
    )
}

/// The same paragraph: a served port's `PORT_NEXT` is always an `ISSUE` and a
/// `DONE`, and the call parts are no frames at all.
fn shape_allowed(opcode: u8, issue: bool) -> bool {
    !call_part(opcode)
        && if issue {
            !op_only(opcode)
        } else {
            opcode != op::PORT_NEXT
        }
}

fn address() -> Vec<u8> {
    let mut out = vec![1];
    out.resize(19, 0);
    out
}

fn tls_payload() -> Vec<u8> {
    let mut out = vec![0];
    out.extend_from_slice(&[0; 32]);
    out.push(0);
    out
}

fn temp_suffix(size: usize) -> Vec<u8> {
    vec![b'a'; size.clamp(1, 32)]
}

fn port_next_out(size: usize, entropy: &[u8]) -> Out {
    if size < PORT_CALL_WORDS {
        return Out {
            written: Some(0),
            ..Out::default()
        };
    }
    let mut payload = Vec::with_capacity(size);
    // Stat on the root, followed by its one input field.
    for word in [3u64, 0, (size - PORT_CALL_WORDS) as u64, 0, 0, 0, 0, 0, 0] {
        payload.extend_from_slice(&word.to_le_bytes());
    }
    payload.extend_from_slice(&entropy[..size - PORT_CALL_WORDS]);
    Out {
        value: size as u64,
        written: Some(1),
        payload,
        ..Out::default()
    }
}

fn udp_receive_out(opcode: u8, size: usize, entropy: &[u8]) -> Out {
    if opcode == op::UDP_TRY_RECV && size == 0 {
        return Out {
            written: Some(0),
            ..Out::default()
        };
    }
    // Two packet records of 36 bytes each precede the received bytes.
    let data = &entropy[..size.saturating_sub(72)];
    let (first, second) = data.split_at(data.len() / 2);
    let mut payload = Vec::with_capacity(72 + data.len());
    for packet in [first, second] {
        let len = (packet.len() as u64).to_le_bytes();
        payload.extend_from_slice(&address());
        payload.extend_from_slice(&len);
        payload.extend_from_slice(&len);
        payload.push(0);
    }
    payload.extend_from_slice(data);
    Out {
        value: 2,
        written: Some(data.len() as u64),
        payload,
        ..Out::default()
    }
}

fn out_for(opcode: u8, size: usize, entropy: &[u8]) -> Out {
    if opcode == op::PORT_NEXT {
        return port_next_out(size, entropy);
    }
    if opcode == op::CLOCK_IDLE {
        return Out {
            value: size as u64,
            written: Some(u64::from(size != 0)),
            ..Out::default()
        };
    }
    if matches!(opcode, op::UDP_RECV | op::UDP_TRY_RECV) {
        return udp_receive_out(opcode, size, entropy);
    }
    let mut value = 0u64;
    let mut written = 0u64;
    let mut payload = Vec::new();
    if carries_payload(opcode) {
        if matches!(
            opcode,
            op::READ | op::READ_AT | op::RECV_BOUNDED | op::STDIN_READ
        ) {
            value = size as u64;
            payload = entropy[..size].to_vec();
        } else if opcode == op::RESOLVE {
            value = (size / hirsel_core_net::IP_RECORD_LEN) as u64;
            payload = entropy[..value as usize * hirsel_core_net::IP_RECORD_LEN].to_vec();
        } else if opcode == op::DATAGRAM_RECV {
            let total = size.max(1);
            written = (total - 1) as u64;
            payload = entropy[..total].to_vec();
        } else if matches!(opcode, op::RANDOM | op::NEXT_ENTRIES) {
            written = size as u64;
            payload = entropy[..size].to_vec();
        } else if matches!(
            opcode,
            op::LISTEN | op::ACCEPT | op::LOCAL_ADDR | op::PEER_ADDR
        ) {
            payload = address();
        } else if matches!(opcode, op::MKDTEMP | op::MKSTEMP) {
            payload = temp_suffix(size);
        } else if matches!(opcode, op::TLS_CONNECT | op::TLS_CONNECT_PROFILED) {
            payload = tls_payload();
        } else if opcode == op::TLS_HELLO {
            let name = size.min(253);
            payload = [&[name as u8][..], &vec![b'a'; name], b"\x02h2"].concat();
        } else if matches!(opcode, op::TLS_ACCEPT | op::TLS_ACCEPT_PROFILED) {
            payload = vec![(size % 17) as u8];
            if size % 2 == 1 {
                payload.extend([8].iter().chain(b"a.test.x").chain(&[7; 32]));
            }
        } else {
            payload = entropy[..size.min(PAYLOAD_CHUNK)].to_vec();
        }
    }
    if matches!(opcode, op::TLS_CONNECT_PROFILED | op::TLS_ACCEPT_PROFILED) {
        let auth = if opcode == op::TLS_CONNECT_PROFILED || size % 2 == 1 {
            2
        } else {
            3
        };
        payload.splice(..0, [1, 1, 4, 3, 0xec, 0x11, 2, 0x13, auth, 0]);
    }
    if has_written(opcode, Status::Ok)
        && !matches!(opcode, op::RANDOM | op::NEXT_ENTRIES | op::DATAGRAM_RECV)
    {
        written = size as u64;
    }
    if opcode == op::UNIT_SPAWN {
        value = size as u64 % u64::from(u32::MAX) + 1;
    } else if opcode == op::CONN_SEND {
        value = size as u64 % 2;
    } else if opcode == op::CONN_TRY_SEND {
        value = size as u64 % 3;
    } else if opcode == op::UNIT_CANCEL {
        value = 0;
    } else if matches!(
        opcode,
        op::MEDIA_SIGN_KEY | op::MEDIA_KEY_SHARE | op::SECRET_KDF | op::STDIN_SECRET
    ) {
        value = size as u64 + 1;
    } else if opcode == op::MEDIA_AGREEMENT {
        value = size as u64 % 3;
    } else if opcode == op::SCRAM_VERIFY {
        value = size as u64 % 2;
    } else if opcode == op::SCRAM {
        value = size as u64 + 1;
    }
    Out {
        value,
        written: has_written(opcode, Status::Ok).then_some(written),
        payload,
        ..Out::default()
    }
}

fn args_for(opcode: u8, size: usize, entropy: &[u8]) -> Args {
    if opcode == op::PORT_NEXT {
        return Args::Literal(if size % 2 == 0 { vec![] } else { vec![1] });
    }
    if opcode == op::UNIT_CANCEL {
        return Args::Literal(Vec::new());
    }
    let len = match size {
        0 | 1 | 15 | 16 | 17 => size,
        _ => 18 + size % 23,
    };
    Args::of(&entropy[..len])
}

fn op_case(opcode: u8, size: usize, entropy: &[u8]) -> Vec<Vec<Frame>> {
    let task = 7 + size as u64 % 5;
    let object = if opcode == op::UNIT_SPAWN {
        0
    } else {
        3 + size as u64 % 11
    };
    let args = args_for(opcode, size, entropy);
    let out = out_for(opcode, size, entropy);
    let mut cases = Vec::new();
    if shape_allowed(opcode, false) {
        cases.push(vec![Frame::Op {
            task,
            op: opcode,
            object,
            args: args.clone(),
            out: out.clone(),
        }]);
    }
    if opcode == op::CONN_SEND {
        let body = TakeBody::decode(vec![3, 1, 2]).unwrap();
        cases.push(vec![
            Frame::Issue {
                task,
                op: opcode,
                object,
                args,
            },
            Frame::Take {
                gap: 0,
                point: TakePoint::Operation,
                count: 0,
                body,
            },
        ]);
    } else if shape_allowed(opcode, true) {
        cases.push(vec![
            Frame::Issue {
                task,
                op: opcode,
                object,
                args,
            },
            Frame::Done { gap: 0, task, out },
        ]);
    }
    cases
}

/// Boundary values for one survivor field: the varint length steps and the
/// type's extremes.
const EDGES: [u64; 7] = [0, 1, 127, 128, 16_383, 16_384, u64::MAX];

/// A helper-end TAKE body written from docs/recording.md alone: arrival kind 4,
/// the helper ordinal, outcome `Returned` with the unit value, then each
/// survivor as kind `u8`, origin kind `u8` for kinds 2 and 7, stream `u32`,
/// ordinal `varint` and amount `u64`.
fn helper_end_body(survivors: &[(u8, Option<u8>, u32, u64, u64)]) -> Vec<u8> {
    let mut body = vec![4, 3, 0, 0, 0, 0, 0];
    put_varint(&mut body, survivors.len() as u64);
    for &(kind, origin, stream, ordinal, amount) in survivors {
        body.push(kind);
        body.extend(origin);
        body.extend_from_slice(&stream.to_le_bytes());
        put_varint(&mut body, ordinal);
        body.extend_from_slice(&amount.to_le_bytes());
    }
    body
}

/// The survivor kinds recording.md names: connection 0 to sealed bytes 7.
const SURVIVOR_KINDS: [u8; 8] = [0, 1, 2, 3, 4, 5, 6, 7];

fn generated_survivors(random: &mut SplitMix64) -> Vec<(u8, Option<u8>, u32, u64, u64)> {
    let mut out = Vec::new();
    for kind in SURVIVOR_KINDS {
        for edge in 0..EDGES.len() {
            let pick = |random: &mut SplitMix64| EDGES[random.next() as usize % EDGES.len()];
            let origin = matches!(kind, 2 | 7).then(|| (random.next() % 6) as u8);
            let stream = [0, 1, u32::MAX, random.next() as u32][edge % 4];
            out.push((kind, origin, stream, EDGES[edge], pick(random)));
        }
    }
    out
}

#[test]
fn generated_survivors_name_their_spec_fields() {
    for seed in 0..32u64 {
        let mut random = SplitMix64::new(0x1414_2222_0000_0000 + seed);
        let mut expected = generated_survivors(&mut random);
        // Shuffle so every kind sits beside every other at some seed.
        for i in (1..expected.len()).rev() {
            expected.swap(i, random.next() as usize % (i + 1));
        }
        let body = TakeBody::decode(helper_end_body(&expected))
            .unwrap_or_else(|err| panic!("seed {seed}: a spec survivor list gave {err:?}"));
        let Arrival::HelperEnd(3, _, _, _, survivors) = body.arrival() else {
            panic!("seed {seed}: a helper end decoded as another arrival")
        };
        let found = survivors
            .iter()
            .map(|s| {
                (
                    s.name.kind.tag(),
                    s.name.kind.origin(),
                    s.name.ordinal,
                    s.amount,
                )
            })
            .collect::<Vec<_>>();
        let want = expected
            .iter()
            .map(|&(kind, origin, _, ordinal, amount)| (kind, origin, ordinal, amount))
            .collect::<Vec<_>>();
        assert_eq!(found, want, "seed {seed}");
        let streams = survivors.iter().map(|s| s.name.stream).collect::<Vec<_>>();
        let want = expected.iter().map(|s| s.2).collect::<Vec<_>>();
        assert_eq!(streams, want, "seed {seed}");
        // The encoder writes them in the wire's ascending order.
        let mut sorted = expected.clone();
        sorted.sort_unstable();
        assert_eq!(
            TakeBody::encode(&body.arrival()).bytes(),
            helper_end_body(&sorted),
            "seed {seed}"
        );
        // The kind after the last one the format names is Corrupt.
        let past = SURVIVOR_KINDS[7] + 1;
        let mut bad = helper_end_body(&expected[..1]);
        bad[7] = past;
        assert_eq!(
            TakeBody::decode(bad),
            Err(Corrupt),
            "seed {seed} kind {past}"
        );
        let frame = Frame::Take {
            gap: random.next() >> 1,
            point: TakePoint::Pump,
            count: random.next() % 4,
            body,
        };
        roundtrip_exact(&[frame]);
    }
}

#[test]
fn generated_opcodes_and_payload_boundaries_round_trip() {
    let sizes = [
        0,
        1,
        15,
        16,
        17,
        PAYLOAD_CHUNK - 1,
        PAYLOAD_CHUNK,
        PAYLOAD_CHUNK + 1,
    ];
    for seed in 0..16u64 {
        let mut random = SplitMix64::new(0x1414_0000_0000_0000 + seed);
        let entropy = bytes(&mut random, PAYLOAD_CHUNK + 1);
        for &opcode in op::OPERATIONS {
            for size in sizes {
                for case in op_case(opcode, size, &entropy) {
                    let decoded = roundtrip(&case, false, false).unwrap_or_else(|err| {
                        panic!("seed {seed} opcode {opcode} size {size} failed with {err:?}")
                    });
                    assert_eq!(decoded, case, "seed {seed} opcode {opcode} size {size}");
                }
            }
            // A shape the spec forbids never decodes as some other frame.
            let args = args_for(opcode, 17, &entropy);
            let (task, object) = (1 + seed, 3);
            if !shape_allowed(opcode, true) {
                let issue = Frame::Issue {
                    task,
                    op: opcode,
                    object,
                    args: args.clone(),
                };
                assert_eq!(
                    roundtrip(&[issue], false, false),
                    Err(Corrupt),
                    "seed {seed}: opcode {opcode} decoded as an ISSUE"
                );
            }
            if !shape_allowed(opcode, false) {
                let one = Frame::Op {
                    task,
                    op: opcode,
                    object,
                    args,
                    out: Out {
                        written: has_written(opcode, Status::Ok).then_some(0),
                        ..Out::default()
                    },
                };
                assert_eq!(
                    roundtrip(&[one], false, false),
                    Err(Corrupt),
                    "seed {seed}: opcode {opcode} decoded as an OP"
                );
            }
        }
    }
}

/// Every taped grant body: each kind, a Dir and a stream both ways, and
/// Args and Exec at `size`. An Exec snapshot is never empty.
fn grant_bodies(size: usize, entropy: &[u8]) -> Vec<GrantBody> {
    let mut bodies = vec![
        GrantBody::Args(entropy[..size.min(entropy.len())].to_vec()),
        GrantBody::Dir { read_only: false },
        GrantBody::Dir { read_only: true },
    ];
    if size > 0 {
        bodies.push(GrantBody::Exec(entropy[..size.min(entropy.len())].to_vec()));
    }
    for kind in [StreamGrant::Stdout, StreamGrant::Stderr, StreamGrant::Stdin] {
        for terminal in [false, true] {
            bodies.push(GrantBody::Stream { kind, terminal });
        }
    }
    bodies.extend(
        [
            BareGrant::Net,
            BareGrant::Clock,
            BareGrant::Random,
            BareGrant::Env,
            BareGrant::Process,
            BareGrant::Tasks,
            BareGrant::Secret,
            BareGrant::Cred,
        ]
        .map(GrantBody::Bare),
    );
    bodies
}

/// Format 33 spells a read-only Dir as Dir's kind byte and a read-only bit.
/// Before it, kind byte 17 meant read-only Dir, the byte `Places` is in the
/// runtime ABI: a GRANT of 17 now names Places, which no tape grants. An
/// Exec snapshot is a carrier: total T, then a first chunk of 1 to
/// min(T, 64 KiB) bytes that DATA frames continue.
#[test]
fn read_only_dir_grant_keeps_its_kind_and_places_is_no_tape_grant() {
    let dir = |read_only| Frame::Grant {
        gap: 0,
        body: GrantBody::Dir { read_only },
    };
    assert_eq!(encode(&[dir(false)]), [F_GRANT, 0, 0, 0]);
    assert_eq!(encode(&[dir(true)]), [F_GRANT, 0, 0, 1]);
    roundtrip_exact(&[dir(true), dir(false)]);
    for refused in [
        vec![F_GRANT, 0, GrantKind::Places as u8],
        vec![F_GRANT, 0, GrantKind::Places as u8, 1],
        vec![F_GRANT, 0, 0],
        vec![F_GRANT, 0, 0, 2],
        vec![F_GRANT, 0, GrantKind::Exec as u8, 0, 0],
    ] {
        assert_eq!(
            Decoder::default().block(&refused, false),
            Err(Corrupt),
            "{refused:?}"
        );
    }
    // T = 2 as a 1-byte first chunk, then one DATA frame of 1 byte.
    let exec = [F_GRANT, 0, GrantKind::Exec as u8, 2, 1, b'a'];
    let exec = [&exec[..], &[F_DATA, 1, b'b']].concat();
    assert_eq!(
        Decoder::default().block(&exec, false),
        Ok(vec![Frame::Grant {
            gap: 0,
            body: GrantBody::Exec(b"ab".to_vec()),
        }])
    );
    // Every kind the runtime ABI names but no tape grants is refused.
    for kind in [
        GrantKind::Foreign,
        GrantKind::Compiler,
        GrantKind::Loader,
        GrantKind::Seed,
        GrantKind::Telemetry,
        GrantKind::TelemetrySource,
    ] {
        let bytes = [F_GRANT, 0, kind as u8];
        assert_eq!(Decoder::default().block(&bytes, false), Err(Corrupt));
    }
}

#[test]
fn generated_frame_variants_round_trip() {
    let mut random = SplitMix64::new(0x1414_1111_0000_0000);
    let entropy = bytes(&mut random, PAYLOAD_CHUNK + 1);
    for frame in [
        Frame::Wait { gap: 3, task: 9 },
        Frame::Wake {
            gap: 4,
            task: 9,
            reason: WakeReason::Ready,
        },
        Frame::Cancel { gap: 5, task: 9 },
        Frame::Retired {
            gap: 6,
            task: 9,
            stream: 3,
            pool: 2,
            point: TakePoint::Operation,
            count: 8,
        },
        Frame::Choose { gap: 7, index: 2 },
    ] {
        roundtrip_exact(&[frame]);
    }
    let repeat = [
        Frame::Choose { gap: 0, index: 1 },
        Frame::Choose { gap: 1, index: 2 },
        Frame::Repeat { count: 5 },
    ];
    assert_eq!(roundtrip(&repeat, false, true).unwrap(), repeat);
    for size in [0, 1, PAYLOAD_CHUNK, PAYLOAD_CHUNK + 1] {
        for body in grant_bodies(size, &entropy) {
            roundtrip_exact(&[Frame::Grant {
                gap: size as u64,
                body,
            }]);
        }
    }
    for len in [0, 1, 15, 16, 17, 64] {
        let args = if len == 64 {
            Args::Literal(entropy[..16].to_vec()).buffered([3, 4])
        } else {
            Args::of(&entropy[..len])
        };
        roundtrip_exact(&[Frame::Op {
            task: 1,
            op: op::CLOSE,
            object: 2,
            args,
            out: Out::default(),
        }]);
    }
    let end = [Frame::End {
        gap: 0,
        ending: Ending::returned(&0u32.to_le_bytes()),
    }];
    assert_eq!(roundtrip(&end, true, false).unwrap(), end);
}

const ID: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

fn entry_body() -> Vec<u8> {
    let mut out = Vec::new();
    put_bytes(&mut out, &[3]);
    out.extend_from_slice(&0u64.to_le_bytes());
    out.push(0);
    out.extend_from_slice(&[0, 0]);
    out
}

fn helper_header(parent: u32, spawn: u64) -> Vec<u8> {
    let entry = Entry::decode(parent, spawn, entry_body()).unwrap();
    let mut out = Vec::new();
    let rest = entry.encode(&mut out);
    assert!(rest.is_empty());
    out
}

fn helper_end_frame() -> Frame {
    Frame::HelperEnd {
        gap: 0,
        ending: HelperEnding::decode(EndKind::Returned, vec![0, 0, 0, 0]).unwrap(),
    }
}

fn root_end_frame() -> Frame {
    Frame::End {
        gap: 0,
        ending: Ending::returned(&0u32.to_le_bytes()),
    }
}

fn refund_take() -> Frame {
    let mut body = vec![9, 0, 0];
    body.extend_from_slice(&48u64.to_le_bytes());
    Frame::Take {
        gap: 0,
        point: TakePoint::Pump,
        count: 0,
        body: TakeBody::decode(body).unwrap(),
    }
}

fn three_stream_tape() -> Vec<u8> {
    let header = Header {
        kind: TapeKind::Run(Grants::default()),
        tape_id: ID,
        identity: Vec::new(),
        revision: [0; 32],
        charge_policy: 0,
        limit: 65_536,
        bound: 0,
        chooser: Chooser::Fifo,
        arg: Vec::new(),
    }
    .encode([0; 32])
    .unwrap();
    let root0 = stream_block(&ID, 0, 0, 0, &header);
    let helper1 = stream_block(&ID, 0, 1, 0, &helper_header(0, 0));
    let helper2 = stream_block(&ID, 0, 2, 0, &helper_header(0, 1));
    let helper1_end = stream_block(&ID, END, 1, 1, &encode(&[helper_end_frame()]));
    let root_take = stream_block(&ID, 0, 0, 1, &encode(&[refund_take()]));
    let helper2_end = stream_block(&ID, END, 2, 1, &encode(&[helper_end_frame()]));
    let root_end = stream_block(&ID, END, 0, 2, &encode(&[root_end_frame()]));
    [
        root0,
        helper1,
        helper2,
        helper1_end,
        root_take,
        helper2_end,
        root_end,
    ]
    .concat()
}

fn positional(tape: &[u8]) -> impl FnMut(u64, &mut [u8]) -> Result<usize, Infallible> + '_ {
    |offset, output| {
        let start = usize::try_from(offset).unwrap();
        let n = output.len().min(tape.len().saturating_sub(start));
        output[..n].copy_from_slice(&tape[start..start + n]);
        Ok(n)
    }
}

#[derive(Debug)]
enum TapeReading {
    Sealed(Vec<(u32, Vec<Frame>)>),
    Damaged(u64),
    Corrupt(u64),
    Other(Stop),
}

fn stream_block_numbers() -> std::collections::BTreeMap<(u32, u64), u64> {
    [((1, 1), 3), ((0, 1), 4), ((2, 1), 5), ((0, 2), 6)]
        .into_iter()
        .collect()
}

fn read_tape(tape: &[u8]) -> TapeReading {
    let (mut index, _) = match Index::open(positional(tape)) {
        Ok(opened) => opened,
        Err(ReadError::Format(Stop::Damaged(block))) => return TapeReading::Damaged(block),
        Err(ReadError::Format(Stop::Corrupt)) => return TapeReading::Corrupt(0),
        Err(ReadError::Format(stop)) => return TapeReading::Other(stop),
        Err(ReadError::Source(error)) => match error {},
    };
    let ids = index.paths().map(|(id, _)| id).collect::<Vec<_>>();
    let numbers = stream_block_numbers();
    let mut streams = Vec::new();
    for id in ids {
        let Some(mut stream) = index.take(id) else {
            continue;
        };
        let mut decoder = match stream.decoder(positional(tape)) {
            Ok(decoder) => decoder,
            Err(ReadError::Format(Stop::Corrupt)) => return TapeReading::Corrupt(0),
            Err(ReadError::Format(Stop::Damaged(block))) => return TapeReading::Damaged(block),
            Err(ReadError::Format(stop)) => return TapeReading::Other(stop),
            Err(ReadError::Source(error)) => match error {},
        };
        let mut frames = Vec::new();
        let mut sequence = 0u64;
        loop {
            match stream.next(positional(tape)) {
                Ok(Some((flags, payload))) => {
                    sequence += 1;
                    match decoder.block(payload, flags & END != 0) {
                        Ok(decoded) => frames.extend(decoded),
                        Err(Corrupt) => {
                            let block = numbers.get(&(id, sequence)).copied().unwrap_or(0);
                            return TapeReading::Corrupt(block);
                        }
                    }
                }
                Ok(None) => break,
                Err(ReadError::Format(Stop::Damaged(block))) => return TapeReading::Damaged(block),
                Err(ReadError::Format(Stop::Corrupt)) => {
                    let block = numbers.get(&(id, sequence + 1)).copied().unwrap_or(0);
                    return TapeReading::Corrupt(block);
                }
                Err(ReadError::Format(stop)) => return TapeReading::Other(stop),
                Err(ReadError::Source(error)) => match error {},
            }
        }
        if decoder.unfinished() {
            return TapeReading::Corrupt(numbers.get(&(id, sequence)).copied().unwrap_or(0));
        }
        streams.push((id, frames));
    }
    TapeReading::Sealed(streams)
}

fn block_offsets(tape: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < tape.len() {
        let len = u32::from_le_bytes(tape[at + 16..at + 20].try_into().unwrap()) as usize;
        let end = at + BLOCK_HEAD + len + BLOCK_CHECK;
        out.push((at, end));
        at = end;
    }
    out
}

#[test]
fn every_byte_flip_is_damage_corruption_or_the_same_sealed_tape() {
    let tape = three_stream_tape();
    let TapeReading::Sealed(original) = read_tape(&tape) else {
        panic!("the generated three-stream tape does not seal")
    };
    let blocks = block_offsets(&tape);
    for index in 0..tape.len() {
        let block = blocks
            .iter()
            .position(|(start, end)| (*start..*end).contains(&index))
            .unwrap() as u64;
        let mut flipped = tape.clone();
        flipped[index] ^= 0xff;
        match read_tape(&flipped) {
            TapeReading::Damaged(found) => assert_eq!(found, block, "byte {index}"),
            TapeReading::Corrupt(found) => assert_eq!(found, block, "byte {index}"),
            TapeReading::Sealed(sealed) => {
                assert_eq!(sealed, original, "byte {index} decoded to a different tape")
            }
            TapeReading::Other(Stop::Truncated)
                if blocks
                    .iter()
                    .any(|(start, _)| (start + 16..start + 20).contains(&index)) => {}
            TapeReading::Other(stop) => panic!("byte {index} gave {stop:?}"),
        }
    }
}

#[test]
fn homed_clock_snapshots_keep_identity_and_reject_other_kinds() {
    // Two snapshots share home (stream 7, object 300). Receiving ordinals
    // are 2 and 2, and the canonical sender's form drops only those two bytes.
    let arrived = [
        0, 2, 1, 13, 2, 2, 7, 0, 0, 0, 0xac, 2, 1, 13, 2, 2, 7, 0, 0, 0, 0xac, 2,
    ];
    let expected = [
        0, 2, 1, 13, 2, 7, 0, 0, 0, 0xac, 2, 1, 13, 2, 7, 0, 0, 0, 0xac, 2,
    ];
    assert_eq!(Value::decode(&arrived).unwrap().canonical(), expected);
    assert!(CanonicalValue::decode(&expected).is_ok());

    let mut served_dir = arrived;
    served_dir[5] = 0;
    assert!(Value::decode(&served_dir).is_err());
    let mut empty_home = Vec::from(&arrived[..10]);
    empty_home.push(0);
    empty_home[1] = 1;
    assert!(Value::decode(&empty_home).is_err());
    let mut wide_home = Vec::from(&arrived[..10]);
    put_varint(&mut wide_home, u64::from(u32::MAX) + 1);
    wide_home[1] = 1;
    assert!(Value::decode(&wide_home).is_err());
}

#[test]
fn clock_idle_distinguishes_none_from_deadline_zero() {
    fn idle(written: u64, value: u64) -> Result<Vec<Frame>, Corrupt> {
        roundtrip(
            &[Frame::Op {
                task: 0,
                op: op::CLOCK_IDLE,
                object: 1,
                args: Args::of(&[]),
                out: Out {
                    written: Some(written),
                    value,
                    ..Out::default()
                },
            }],
            false,
            false,
        )
    }
    let none = idle(0, 0).unwrap();
    let zero = idle(1, 0).unwrap();
    assert_ne!(none, zero);
    assert!(
        matches!(&zero[..], [Frame::Op { out, .. }] if out.written == Some(1) && out.value == 0)
    );
    assert!(idle(0, 1).is_err());
    assert!(idle(2, 0).is_err());
}

#[test]
fn out_fields_follow_the_status_and_written_table() {
    // docs/recording.md `Out`: status u8, value varint, an ERROR's tag u8 and
    // code varint, then written varint when the op's row records it.
    let frame_of = |opcode: u8, out: Out| Frame::Op {
        task: 0,
        op: opcode,
        object: 1,
        args: Args::of(&[]),
        out,
    };
    // The frame bytes before `Out`: a success Out is [0, 0], plus written 0 on WRITE.
    let head = |opcode: u8| {
        let out = Out {
            written: (opcode == op::WRITE).then_some(0),
            ..Out::default()
        };
        let bare = encode(&[frame_of(opcode, out)]);
        bare[..bare.len() - if opcode == op::WRITE { 3 } else { 2 }].to_vec()
    };
    let failed = |written| Out {
        status: Status::Error { tag: 5, code: 3 },
        written,
        ..Out::default()
    };
    let written = |n| Out {
        written: Some(n),
        ..Out::default()
    };
    for (opcode, out, tail) in [
        // A writing op records written after the error, whatever the status.
        (op::WRITE, failed(Some(2)), vec![1, 0, 5, 3, 2]),
        (op::WRITE, written(2), vec![0, 0, 2]),
        // SEND_SECRET records written only when it failed.
        (op::SEND_SECRET, failed(Some(2)), vec![1, 0, 5, 3, 2]),
        (op::SEND_SECRET, Out::default(), vec![0, 0]),
    ] {
        let frame = frame_of(opcode, out);
        let wire = encode(std::slice::from_ref(&frame));
        assert_eq!(wire, [head(opcode), tail].concat(), "{frame:?}");
        assert_eq!(Decoder::default().block(&wire, false), Ok(vec![frame]));
    }
    // Encode refuses, writing nothing, a written its row does not record (it
    // would be dropped) or a missing written its row records (it would be
    // invented), under each status.
    let with = |status, written| Out {
        status,
        written,
        ..Out::default()
    };
    let error = Status::Error { tag: 5, code: 3 };
    for (opcode, out) in [
        (op::WRITE, with(Status::Ok, None)),
        (op::WRITE, with(error, None)),
        (op::SEND_SECRET, with(Status::Ok, Some(2))),
        (op::SEND_SECRET, with(error, None)),
        (op::SEND_SECRET, with(Status::Aborted, None)),
        (op::SEND_SECRET, with(Status::TimedOut, None)),
        (op::OPEN, with(Status::Ok, Some(0))),
        (op::OPEN, with(Status::Aborted, Some(1))),
        (op::OPEN, with(Status::TimedOut, Some(1))),
    ] {
        let frame = frame_of(opcode, out);
        let mut bytes = Vec::new();
        assert_eq!(
            Encoder::default().frame_into(&frame, &mut bytes, &mut Vec::new()),
            Err(Corrupt),
            "{frame:?}"
        );
        assert!(bytes.is_empty(), "{frame:?}");
    }
    // A status past TIMED_OUT, and rows missing the written they must carry.
    for (opcode, tail) in [
        (op::WRITE, vec![4, 0, 0]),
        (op::WRITE, vec![1, 0, 5, 3]),
        (op::SEND_SECRET, vec![1, 0, 5, 3]),
    ] {
        let wire = [head(opcode), tail].concat();
        assert_eq!(
            Decoder::default().block(&wire, false),
            Err(Corrupt),
            "{wire:?}"
        );
    }
}
