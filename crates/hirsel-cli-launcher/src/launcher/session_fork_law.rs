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
    let reaped = Event::ForkReaped(serving(), group(), attempt(), 5);
    let bytes = hex(
        "2e0000000100000067030000000000000001000000070000000000000001000000670300000000000000080706050403020118171615141312110500000000000000",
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
    let reply_prefix = hex("09000000010000006703000000000000000100000007000000000000001c000000");
    let fork_reply = |attempt_len: usize, witness_len: usize| {
        let mut bytes = reply_prefix.clone();
        bytes.extend_from_slice(&(attempt_len as u32).to_le_bytes());
        bytes.resize(bytes.len() + attempt_len, 0xab);
        bytes.extend_from_slice(&(witness_len as u32).to_le_bytes());
        bytes.resize(bytes.len() + witness_len, 0x5a);
        bytes
    };
    let settled = Event::Placed(
        serving(),
        HostReply::ForkSettled([0xab; 16], vec![0x5a; 152]),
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
