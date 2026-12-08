use hirsel_wire_bench::Result;
use hirsel_wire_bench::codec::{
    self, Bad, CallCredit, Caller, Done, Entry, Fault, Frame, Freshness, Group, GroupEvent,
    LocalDone, LocalItem, Outcome, Part, PartKind, Position, Recovery, Refusal, ReplyOver, Room,
    Row, Server, StoreId, StreamId, Want, WindowWant,
};

const N: u32 = 0x01020304;
const V: u64 = 0x0102030405060708;
const AGE: u64 = 0x4142434445464748;
const APPLIED: Position = Position {
    store: StoreId {
        hi: V,
        lo: 0x1112131415161718,
    },
    branch: 7,
    version: 0x2122232425262728,
};

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}
fn want() -> Want {
    Want {
        identity: bytes("aabb"),
        args_fp: V,
        result_fp: 0x1112131415161718,
        recovery: Some(Recovery::Recovered),
    }
}
fn room() -> Room {
    Room {
        requested: V,
        available: 0x1112131415161718,
    }
}
const STREAM: StreamId = StreamId {
    t: V,
    n: 0x2122232425262728,
};
const P: u64 = 0x3132333435363738;
const KEYED_AT: u64 = 0x0000019a6b2c3d4e;
fn done() -> Done {
    Done {
        stream: STREAM,
        p: V,
        outcome: Outcome::Returned(bytes("0000000001")),
    }
}
const DEMAND: WindowWant = WindowWant {
    calls: 2,
    byte_count: 90,
    head_bytes: 38,
};
const GRANT: CallCredit = CallCredit {
    calls: 4,
    byte_count: 512,
    share_calls: 3,
    share_bytes: 384,
};
fn caller() -> Caller {
    Caller {
        issuer: 2,
        subject: bytes("000102030405060708090a0b0c0d0e0f"),
    }
}
fn budget_refusal() -> Done {
    Done {
        stream: STREAM,
        p: P,
        outcome: Outcome::Refused(Refusal::Budget(Room {
            requested: 0x4142434445464748,
            available: 0x5152535455565758,
        })),
    }
}
// Value construction follows W3a's frame-vector-helpers.hirsel; bytes come from
// its shared hand-derived JSON, independently of this Rust codec.
fn row(chunk: u32) -> Row {
    let mut key = N.to_be_bytes().to_vec();
    key.extend(chunk.to_be_bytes());
    let mut value = 64u32.to_le_bytes().to_vec();
    value.extend((0u8..64).map(|i| if chunk == 1953 && i >= 8 { 0 } else { i }));
    Row {
        slot: 0,
        key,
        value: Some(value),
    }
}

fn frame(name: &str) -> Frame {
    match name {
        "want" => Frame::Hello(vec![want()], WindowWant::default(), None),
        "entry_ready" | "placed_ready" => Frame::Placed(Entry::Ready(N)),
        "entry_resolve" | "placed_resolve" => Frame::Placed(Entry::Resolve(7, bytes("cafe"))),
        "entry_gone" | "placed_gone" => Frame::Placed(Entry::Gone),
        "hello_empty" => Frame::Hello(vec![], WindowWant::default(), None),
        "hello_entry" => Frame::Hello(vec![want()], DEMAND, Some(APPLIED)),
        "call_streamid" => Frame::call(STREAM, P, 0x11121314, 0x21222324, bytes("aabb")),
        "call_trace" => {
            let trace = Some(
                bytes("4bf92f3577b34da6a3ce929d0e0e473600f067aa0ba902b701")
                    .try_into()
                    .unwrap(),
            );
            Frame::Call(
                vec![codec::CallItem {
                    stream: STREAM,
                    p: V,
                    slot: 2,
                    deadline_ms: 10,
                    arg: bytes("cafe"),
                    trace,
                }],
                vec![LocalItem {
                    id: 7,
                    slot: 3,
                    deadline_ms: 10,
                    arg: bytes("aabb"),
                    trace,
                }],
            )
        }
        "call_local" => Frame::Call(
            vec![],
            vec![LocalItem {
                id: 7,
                slot: 3,
                deadline_ms: 10,
                arg: bytes("aabb"),
                trace: None,
            }],
        ),
        "window" => Frame::Window(9, DEMAND, 3, 66),
        "credit" => Frame::Credit(9, GRANT),
        "window_refused" => Frame::WindowRefused(9, 513, 512),
        "subject_too_long" => Frame::SubjectTooLong(64, 71),
        "send_credit" => Frame::SendCredit(V),
        "ping" => Frame::Ping(V),
        "pong" => Frame::Pong(V),
        "latest" => Frame::Latest(STREAM),
        "latest_position_none" => Frame::LatestPosition(STREAM, None),
        "latest_position_some" => Frame::LatestPosition(STREAM, Some((P, (0..32).collect()))),
        "local_update" => Frame::Batch(
            V,
            Server::Reader,
            AGE,
            vec![],
            vec![],
            vec![LocalDone {
                id: 7,
                outcome: Outcome::Returned(bytes("aabb")),
            }],
        ),
        "subscribe_trace" => Frame::Subscribe(
            N,
            7,
            bytes("aabb"),
            None,
            None,
            Some(
                bytes("4bf92f3577b34da6a3ce929d0e0e473600f067aa0ba902b701")
                    .try_into()
                    .unwrap(),
            ),
        ),
        "subscribe_none" => Frame::Subscribe(N, 7, bytes("aabb"), None, None, None),
        "subscribe_some" => Frame::Subscribe(
            N,
            7,
            bytes("aabb"),
            Some(bytes("cafe")),
            Some(Freshness::AtLeast(APPLIED)),
            None,
        ),
        "subscribe_primary" => {
            Frame::Subscribe(N, 7, bytes("aabb"), None, Some(Freshness::Primary), None)
        }
        "subscribe_stale" => Frame::Subscribe(
            N,
            7,
            bytes("aabb"),
            None,
            Some(Freshness::BoundedStale(V)),
            None,
        ),
        "unsubscribe" => Frame::Unsubscribe(N),
        "welcome_times" => Frame::Welcome(
            caller(),
            9,
            GRANT,
            1048576,
            1048576,
            (0..32).collect(),
            "x86_64-unknown-linux-gnu".to_owned(),
            16777216,
            KEYED_AT,
            5184000000,
            APPLIED.store,
            APPLIED.branch,
        ),
        "done" | "reset_outcome" => Frame::Reset(V, Server::Reader, AGE, vec![done()], vec![]),
        "done_refused_request_mismatch" => Frame::Reset(
            V,
            Server::Reader,
            AGE,
            vec![Done {
                stream: STREAM,
                p: V,
                outcome: Outcome::Refused(Refusal::RequestMismatch),
            }],
            vec![],
        ),
        "done_refused_history_unavailable" => Frame::Reset(
            V,
            Server::Reader,
            AGE,
            vec![Done {
                stream: STREAM,
                p: V,
                outcome: Outcome::Refused(Refusal::HistoryUnavailable),
            }],
            vec![],
        ),
        "row_removed" => Frame::Batch(
            V,
            Server::Reader,
            AGE,
            vec![Group::changed(
                7,
                vec![Row {
                    slot: 3,
                    key: bytes("0102030405060708"),
                    value: None,
                }],
            )],
            vec![],
            vec![],
        ),
        "row" | "viewer_update" => Frame::Batch(
            V,
            Server::Reader,
            AGE,
            vec![Group::changed(7, vec![row(0x05060708)])],
            vec![],
            vec![],
        ),
        "batch_empty" => Frame::Batch(V, Server::Reader, AGE, vec![], vec![], vec![]),
        "empty_initial" => Frame::Batch(
            V,
            Server::Reader,
            AGE,
            vec![Group::whole(7, vec![])],
            vec![],
            vec![],
        ),
        "caller_update" => Frame::Batch(
            V,
            Server::Reader,
            AGE,
            vec![Group::changed(7, vec![row(0x05060708)])],
            vec![done()],
            vec![],
        ),
        "event_delta" => Frame::Batch(
            V,
            Server::Reader,
            AGE,
            vec![Group::Delta(
                7,
                None,
                vec![],
                vec![
                    GroupEvent {
                        order: 0,
                        payload: bytes("aabb"),
                    },
                    GroupEvent {
                        order: 2,
                        payload: bytes("cafe"),
                    },
                ],
            )],
            vec![],
            vec![],
        ),
        "delta_then_complete" => Frame::Batch(
            V,
            Server::Reader,
            AGE,
            vec![
                Group::changed(7, vec![row(0x05060708)]),
                Group::Complete(7, bytes("13000000"), vec![]),
            ],
            vec![],
            vec![],
        ),
        "full_board" => Frame::Batch(
            V,
            Server::Reader,
            AGE,
            vec![Group::whole(7, (0..1954).map(row).collect())],
            vec![],
            vec![],
        ),
        "slot_move" => Frame::Batch(
            V,
            Server::Reader,
            AGE,
            vec![Group::Delta(
                7,
                Some(19u32.to_le_bytes().to_vec()),
                vec![
                    Row {
                        slot: 0,
                        key: bytes("0102030405060708"),
                        value: None,
                    },
                    Row {
                        slot: 2,
                        key: bytes("0102030405060708"),
                        value: Some(vec![7]),
                    },
                ],
                vec![],
            )],
            vec![],
            vec![],
        ),
        "reset_empty" => Frame::Reset(V, Server::Holder, 0, vec![], vec![]),
        "done_refused_budget" => {
            Frame::Reset(V, Server::Reader, AGE, vec![budget_refusal()], vec![])
        }
        "batch_one_refusal" => Frame::Batch(
            0x6162636465666768,
            Server::Reader,
            AGE,
            vec![],
            vec![budget_refusal()],
            vec![],
        ),
        "reset_one_refusal" => Frame::Reset(
            0x6162636465666768,
            Server::Holder,
            0,
            vec![budget_refusal()],
            vec![],
        ),
        "open_behind" => Frame::RefusedOpen(Refusal::Behind(APPLIED)),
        "done_stream_future" => Frame::Reset(
            V,
            Server::Reader,
            AGE,
            vec![Done {
                stream: STREAM,
                p: 0,
                outcome: Outcome::Refused(Refusal::StreamFuture(KEYED_AT)),
            }],
            vec![],
        ),
        "set_state" => Frame::Set(7, Some(bytes("aabb"))),
        "send_direct" => Frame::Send(7, Some(8), bytes("aabb")),
        "live_minimum" => {
            let Frame::Live(mut parts) = frame("live_all_fields") else {
                unreachable!()
            };
            let part = &mut parts[0];
            part.joined[0].1.subject = (0..64).collect();
            part.states[0].1 = Some(Vec::new());
            part.msgs[0].2.clear();
            Frame::Live(parts)
        }
        "live_all_fields" => Frame::Live(vec![Part {
            sub: 7,
            kind: PartKind::Complete(Some(8)),
            incarnation: (0x0706050403020100, 0x0f0e0d0c0b0a0908),
            revision: V,
            snapshot: true,
            joined: vec![(9, caller())],
            states: vec![(9, Some(bytes("aabb")))],
            msgs: vec![(9, true, bytes("cafe"))],
            left: vec![10],
            gap: 11,
            lost: 12,
        }]),
        other => {
            let outcome = match other {
                "ended_returned" => Outcome::Returned(bytes("0000000001")),
                "ended_failed_raised" => Outcome::Failed(Fault::Raised(9)),
                "ended_failed_out_of_bytes" => Outcome::Failed(Fault::OutOfBytes(room())),
                "ended_failed_out_of_time" => Outcome::Failed(Fault::OutOfTime(V)),
                "ended_failed_gone" => Outcome::Failed(Fault::Gone),
                "ended_failed_conflict" => Outcome::Failed(Fault::Conflict("unique_value".into())),
                "ended_failed_reply_max" => Outcome::Failed(Fault::ReplyMax(ReplyOver {
                    reply_max: V,
                    size: 0x1112131415161718,
                })),
                "ended_refused_no_entry" => Outcome::Refused(Refusal::NoEntry),
                "ended_refused_malformed" => {
                    Outcome::Refused(Refusal::Malformed(Bad { kind: 6, at: V }))
                }
                "ended_refused_overloaded" => Outcome::Refused(Refusal::Overloaded),
                "ended_refused_deadline" => Outcome::Refused(Refusal::Deadline),
                "ended_refused_budget" => Outcome::Refused(Refusal::Budget(room())),
                "ended_refused_not_allowed" => Outcome::Refused(Refusal::NotAllowed),
                "ended_refused_request_mismatch" => Outcome::Refused(Refusal::RequestMismatch),
                "ended_refused_history_unavailable" => {
                    Outcome::Refused(Refusal::HistoryUnavailable)
                }
                "ended_refused_stream_future" => Outcome::Refused(Refusal::StreamFuture(KEYED_AT)),
                "ended_refused_room_membership_quota" => {
                    Outcome::Refused(Refusal::RoomMembershipQuota(8))
                }
                "ended_refused_behind" => Outcome::Refused(Refusal::Behind(APPLIED)),
                "ended_abandoned" => Outcome::Abandoned,
                "ended_in_doubt" => Outcome::InDoubt,
                _ => panic!("new W3a vector needs a Rust value constructor: {other}"),
            };
            Frame::Ended(N, outcome)
        }
    }
}

#[test]
fn frame_vectors_match_w3a_and_decode_strictly() -> Result<()> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../core/programs/runner/frame-vectors.json");
    let fixtures: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let vectors = fixtures["vectors"].as_array().unwrap();
    for vector in vectors {
        let name = vector["name"].as_str().unwrap();
        let mut expected = bytes(vector["hex"].as_str().unwrap());
        // Wrap standalone type vectors in their corresponding Frame fields.
        // Prefixes and suffixes follow the shared declaration's fixed widths.
        let mut prefix = Vec::new();
        let mut suffix = Vec::new();
        match vector["type"].as_str().unwrap() {
            "Frame" => (),
            "Want" => {
                prefix.extend(bytes("0000000001000000"));
                suffix.extend([0; 20]);
            }
            "Entry" => prefix.extend(5u32.to_le_bytes()),
            "Done" => {
                prefix.extend(8u32.to_le_bytes());
                prefix.extend(V.to_le_bytes());
                prefix.extend(1u32.to_le_bytes());
                prefix.extend(AGE.to_le_bytes());
                prefix.extend(1u32.to_le_bytes());
                suffix.extend(0u32.to_le_bytes());
            }
            "Row" => {
                prefix.extend(6u32.to_le_bytes());
                prefix.extend(V.to_le_bytes());
                prefix.extend(1u32.to_le_bytes());
                prefix.extend(AGE.to_le_bytes());
                prefix.extend(1u32.to_le_bytes());
                prefix.extend(1u32.to_le_bytes());
                prefix.extend(7u32.to_le_bytes());
                prefix.extend(0u32.to_le_bytes());
                prefix.extend(1u32.to_le_bytes());
                suffix.extend(0u32.to_le_bytes());
                suffix.extend(0u32.to_le_bytes());
                suffix.extend(0u32.to_le_bytes());
            }
            other => panic!("unknown W3a type {other}"),
        }
        prefix.append(&mut expected);
        prefix.append(&mut suffix);
        expected = prefix;
        let value = frame(name);
        assert_eq!(codec::encode(&value), expected, "{name} encode");
        assert_eq!(codec::decode(&expected)?, value, "{name} decode");
        if let Some(wire_bytes) = vector["wire_bytes"].as_u64() {
            let header = if expected.len() <= 125 {
                2
            } else if expected.len() <= 65535 {
                4
            } else {
                10
            };
            assert_eq!(
                (expected.len() + header) as u64,
                wire_bytes,
                "{name} wire bytes"
            );
        }
        let mut trailing = expected.clone();
        trailing.push(0);
        assert!(codec::decode(&trailing).is_err(), "{name} trailing");
        let prefixes: Vec<usize> = if expected.len() < 512 {
            (0..expected.len()).collect()
        } else {
            vec![0, 3, 4, 12, 16, 20, 28, expected.len() - 1]
        };
        for end in prefixes {
            assert!(
                codec::decode(&expected[..end]).is_err(),
                "{name} prefix {end}"
            );
        }
    }
    println!("matched {} canonical hirsel.12 vectors", vectors.len());
    assert!(codec::decode(&[255; 16]).is_err());
    assert!(codec::decode(&bytes("0000000000000000ffffffff")).is_err());
    Ok(())
}
