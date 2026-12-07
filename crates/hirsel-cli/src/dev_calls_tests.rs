use super::calls::{CallRecord, CallRing, MAX_BYTES, MAX_ENTRIES, RING_FILE};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

fn sample_record(path: &str, args_hex: &str, outcome_hex: &str) -> CallRecord {
    CallRecord {
        seq: 0,
        entry_path: path.into(),
        entry_kind: "Transact".into(),
        args_hex: args_hex.into(),
        args_json: Some(json!({"k": 1, "v": 2})),
        pre_call_version: Some(4),
        post_call_version: Some(5),
        caller_issuer: 2,
        caller_subject_hex: "aa".repeat(16),
        outcome_tag: "Returned".into(),
        outcome_hex: Some(outcome_hex.into()),
        outcome_json: Some(json!({"tag": "Ok", "value": 2})),
        duration_ns: 400_000,
        recorded_at_ms: 1_700_000_000_000,
        trace_hex: None,
    }
}

#[test]
fn dev_call_ring_caps_entries_and_bytes_and_persists_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let ring_path = dir.path().join(RING_FILE);
    let mut ring = CallRing::open(ring_path.clone());

    // Push 40 entries -> ring retains strictly the last 32 (seq 9..=40).
    for i in 1..=40u64 {
        let seq = ring.record(sample_record(&format!("runner/op_{i}"), "0102", "000304"));
        assert_eq!(seq, i);
    }
    let list = ring.list();
    assert_eq!(list.len(), MAX_ENTRIES);
    assert_eq!(list.first().unwrap().seq, 9);
    assert_eq!(list.last().unwrap().seq, 40);
    assert_eq!(ring.get("last").unwrap().seq, 40);
    assert_eq!(ring.get("9").unwrap().seq, 9);
    assert_eq!(ring.get("#40").unwrap().seq, 40);
    assert!(ring.get("8").is_err(), "evicted seq #8 must not resolve");

    // Verify owner-only 0o600 permissions and disk reload round-trip.
    let mode = std::fs::metadata(&ring_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "calls.ring must be owner-only 0o600");
    let reloaded = CallRing::open(ring_path.clone());
    assert_eq!(reloaded.list().len(), MAX_ENTRIES);
    assert_eq!(reloaded.get("last").unwrap().seq, 40);

    // Byte cap: push large ~1.5 MiB records -> total_bytes stays <= MAX_BYTES (4 MiB).
    let mut byte_ring = CallRing::in_memory();
    let big_hex = "ab".repeat(750_000); // 1.5 MB string
    for _ in 0..5 {
        byte_ring.record(sample_record("runner/big", &big_hex, "00"));
        assert!(
            byte_ring.total_bytes() <= MAX_BYTES,
            "ring exceeded 4 MiB byte cap: {}",
            byte_ring.total_bytes()
        );
    }
    assert!(byte_ring.list().len() <= 2);
}
