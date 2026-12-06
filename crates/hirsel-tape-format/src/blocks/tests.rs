use super::{Blocks, ReadError, Stop};
use std::io::Read;

#[test]
fn truncation_marker_requires_empty_payload_and_no_end_flag() {
    // Block 1 after a header with a zero tape id. The final eight bytes of
    // each fixture are the little-endian XXH3-64 checksum from libxxhash.
    let empty = b"\x04\x48\x54\x42\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x3a\x52\xec\x6a\x91\xdd\x11\x4c";
    let with_payload = b"\x04\x48\x54\x42\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x67\x4c\x94\xb2\x86\x07\x6c\x49";
    let with_end = b"\x06\x48\x54\x42\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x19\x67\xa9\x7f\x40\x26\x2d\x60";

    let stops = [empty.as_slice(), with_payload, with_end].map(|mut bytes| {
        let mut blocks = Blocks {
            bytes: Vec::new(),
            seq: 1,
            tape_id: [0; 16],
            ended: false,
        };
        match blocks.next(|buf| bytes.read(buf)) {
            Err(ReadError::Format(stop)) => stop,
            result => panic!("expected a format stop, got {result:?}"),
        }
    });
    assert_eq!(stops, [Stop::Truncated, Stop::Damaged(1), Stop::Damaged(1)]);
}

#[test]
fn net_snapshot_distinguishes_public_udp_and_tls_client_rules() {
    let rules = vec![
        hirsel_core_net::GrantRule::parse("Connect 0.0.0.0/0 1-65535 public").unwrap(),
        hirsel_core_net::GrantRule::parse("UdpBind 127.0.0.0/8 1-65535").unwrap(),
        hirsel_core_net::GrantRule::parse("UdpSend 127.0.0.0/8 1-65535").unwrap(),
        hirsel_core_net::GrantRule::parse(&format!(
            "TlsClient *.test 443-443 Roots=sha256:{}",
            "aa".repeat(32)
        ))
        .unwrap(),
    ];
    let bytes = super::net_snapshot(&rules).unwrap();
    assert_eq!(bytes[0], 4, "rule count");
    assert_eq!(bytes[1], 9, "public address tag");
    assert_eq!(bytes[25], 6, "UDP bind direction");
    assert_eq!(bytes[71], 8, "TLS client tag");
    assert_eq!(super::read_net_snapshot(&bytes).unwrap(), rules);

    // A header writes no `Net` kind byte for a run without a root Net, so its
    // grant snapshot holds no rule count 0 (docs/recording.md), though a
    // capability snapshot may.
    let header = |net_rules: Vec<hirsel_core_net::GrantRule>| super::Header {
        kind: crate::KIND_RUN,
        tape_id: [0; 16],
        identity: Vec::new(),
        revision: [0; 32],
        charge_policy: 0,
        limit: 65_536,
        bound: 0,
        chooser: crate::CHOOSER_FIFO,
        arg: Vec::new(),
        net_rules,
        secret_grants: Vec::new(),
        cred_grants: Vec::new(),
        env: None,
    };
    let granted = header(rules);
    let payload = granted.encode([0; 32]).unwrap();
    assert_eq!(super::Header::decode(&payload).unwrap(), granted);
    assert_eq!(super::read_net_snapshot(&[0]).unwrap(), []);
    // With no grant the payload ends in the grant snapshot's length 0; put
    // the snapshot `[NET_KIND, 0]` there instead.
    let mut empty = header(Vec::new()).encode([0; 32]).unwrap();
    assert_eq!(empty.pop(), Some(0));
    empty.extend([2, 1, 0]);
    assert!(super::Header::decode(&empty).is_err());
}
