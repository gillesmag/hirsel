use super::*;

#[test]
fn holder_replies_bind_the_attempt() {
    let status = Request::Command(
        serving(),
        HostCommand::ForkStatus("k".into(), 9, vec![0xab; 2], 11, 12),
    );
    let bytes = hex(
        "070000000100000067030000000000000001000000070000000000000019000000010000006b090000000000000002000000abab0b000000000000000c00000000000000",
    );
    assert_eq!(status.encode(), bytes);
    assert_eq!(Request::decode(&bytes).unwrap(), status);
    let reap = Request::ReapFork(serving(), group(), attempt(), 5, 11, 12, true, true);
    let bytes = hex(
        "2700000001000000670300000000000000010000000700000000000000010000006703000000000000000807060504030201181716151413121105000000000000000b000000000000000c000000000000000101",
    );
    assert_eq!(reap.encode(), bytes);
    assert_eq!(Request::decode(&bytes).unwrap(), reap);
    let drain = Request::DrainForkReader(Some(serving()), group(), attempt(), 5);
    let bytes = hex(
        "2a000000010000000100000067030000000000000001000000070000000000000001000000670300000000000000080706050403020118171615141312110500000000000000",
    );
    assert_eq!(drain.encode(), bytes);
    assert_eq!(Request::decode(&bytes).unwrap(), drain);
    let reaped = Event::ForkReaped(Some(serving()), group(), attempt(), 5);
    let bytes = hex(
        "2e000000010000000100000067030000000000000001000000070000000000000001000000670300000000000000080706050403020118171615141312110500000000000000",
    );
    assert_eq!(reaped.encode(), bytes);
    assert_eq!(Event::decode(&bytes).unwrap(), reaped);
    let barrier = Request::Command(serving(), HostCommand::FenceForkCapture(11, 12, [0xab; 16]));
    let raw = hex(
        "0700000001000000670300000000000000010000000700000000000000180000000b000000000000000c0000000000000010000000abababababababababababababababab",
    );
    assert_eq!(barrier.encode(), raw);
    assert_eq!(Request::decode(&raw).unwrap(), barrier);
    for (event, raw) in [
        (
            Event::Placed(serving(), HostReply::ForkFenced([0xab; 16], 11, 12)),
            "09000000010000006703000000000000000100000007000000000000002200000010000000abababababababababababababababab0b000000000000000c00000000000000",
        ),
        (
            Event::Placed(serving(), HostReply::ForkCaptured([0xab; 16], 11, 12, 13)),
            "09000000010000006703000000000000000100000007000000000000002000000010000000abababababababababababababababab0b000000000000000c000000000000000d00000000000000",
        ),
        (
            Event::Placed(serving(), HostReply::ForkRefused([0xab; 16], vec![19])),
            "09000000010000006703000000000000000100000007000000000000002100000010000000abababababababababababababababab0100000013",
        ),
    ] {
        assert_eq!(event.encode(), hex(raw));
        assert_eq!(Event::decode(&hex(raw)).unwrap(), event);
    }
    let refused = Event::Placed(
        serving(),
        HostReply::ForkSettled([0xab; 16], 12, Err(vec![14])),
    );
    let encoded = hex(
        "09000000010000006703000000000000000100000007000000000000001c00000010000000abababababababababababababababab0c0000000000000001000000010000000e",
    );
    assert_eq!(refused.encode(), encoded);
    assert_eq!(Event::decode(&encoded).unwrap(), refused);
    let reply_prefix = hex("09000000010000006703000000000000000100000007000000000000001c000000");
    let fork_reply = |attempt_len: usize, witness_len: usize| {
        let mut bytes = reply_prefix.clone();
        bytes.extend_from_slice(&(attempt_len as u32).to_le_bytes());
        bytes.resize(bytes.len() + attempt_len, 0xab);
        bytes.extend_from_slice(&12_u64.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&(witness_len as u32).to_le_bytes());
        bytes.resize(bytes.len() + witness_len, 0x5a);
        bytes
    };
    let settled = Event::Placed(
        serving(),
        HostReply::ForkSettled([0xab; 16], 12, Ok(vec![0x5a; 152])),
    );
    let expected = fork_reply(16, 152);
    assert_eq!(settled.encode(), expected);
    assert_eq!(Event::decode(&expected).unwrap(), settled);
    for (attempt_len, witness_len) in [(15, 152), (17, 152), (16, 151), (16, 153)] {
        assert!(Event::decode(&fork_reply(attempt_len, witness_len)).is_err());
    }
    assert!(Event::decode(&expected[..expected.len() - 1]).is_err());
    let mut trailing = expected;
    trailing.push(0);
    assert!(Event::decode(&trailing).is_err());
}

#[test]
fn bucket_point_reader_wire() {
    let request = Request::ReadForkPoint(ForkPointRequest {
        source: serving(),
        target: group(),
        attempt: attempt(),
        generation: 5,
        place: 17,
        tenant: "t".into(),
        image: b"i".to_vec(),
        selection: b"p".to_vec(),
        pool: "B/packs/a/b/".into(),
    });
    let wire = hex(
        "29000000010000006703000000000000000100000007000000000000000100000067030000000000000008070605040302011817161514131211050000000000000011000000000000000100000074010000006901000000700c000000422f7061636b732f612f622f",
    );
    assert_eq!(request.encode(), wire);
    assert_eq!(Request::decode(&wire).unwrap(), request);
    assert!(Request::decode(&wire[..wire.len() - 1]).is_err());
    let result = Event::ForkPointRead(attempt(), 5, b"x".to_vec());
    let expected = hex("300000000807060504030201181716151413121105000000000000000100000078");
    assert_eq!(result.encode(), expected);
    assert_eq!(Event::decode(&expected).unwrap(), result);
    let found = Request::FoundBucketFork(BucketFounderRequest {
        source: serving(),
        target: group(),
        attempt: attempt(),
        generation: 5,
        parent: 17,
        place: 18,
        tenant: "t".into(),
        image: b"i".to_vec(),
        keys: vec!["k".into()],
        job: b"j".to_vec(),
        pool: "B/packs/a/b/".into(),
    });
    let wire = hex(
        "2b0000000100000067030000000000000001000000070000000000000001000000670300000000000000080706050403020118171615141312110500000000000000110000000000000012000000000000000100000074010000006901000000010000006b010000006a0c000000422f7061636b732f612f622f",
    );
    assert_eq!(found.encode(), wire);
    assert_eq!(Request::decode(&wire).unwrap(), found);
    let cut = Request::FoundCutFork(CutFounderRequest {
        target: group(),
        attempt: attempt(),
        generation: 5,
        place: 0,
        tenant: "t".into(),
        image: b"i".to_vec(),
        keys: vec![],
        job: b"j".to_vec(),
        pool: "p/".into(),
        cut: "c/".into(),
    });
    let wire = hex(
        "2e0000000100000067030000000000000008070605040302011817161514131211050000000000000000000000000000000100000074010000006900000000010000006a02000000702f02000000632f",
    );
    assert_eq!(cut.encode(), wire);
    assert_eq!(Request::decode(&wire).unwrap(), cut);
    let founded = Event::BucketForkFounded(attempt(), 5, 18, b"x".to_vec());
    let expected =
        hex("3100000008070605040302011817161514131211050000000000000012000000000000000100000078");
    assert_eq!(founded.encode(), expected);
    assert_eq!(Event::decode(&expected).unwrap(), founded);
    let decision = Request::ForkLinkDecision(9, attempt(), 5, Some("x".into()));
    let wire = hex(
        "2d0000000900000000000000080706050403020118171615141312110500000000000000010000000100000078",
    );
    assert_eq!(decision.encode(), wire);
    assert_eq!(Request::decode(&wire).unwrap(), decision);
    let offered = Event::ForkLinkOffered(9, attempt(), 5, 0, vec!["k".into()]);
    let expected = hex(
        "340000000900000000000000080706050403020118171615141312110500000000000000000000000000000001000000010000006b",
    );
    assert_eq!(offered.encode(), expected);
    assert_eq!(Event::decode(&expected).unwrap(), offered);
}
