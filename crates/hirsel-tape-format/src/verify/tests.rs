use super::*;
use crate::{
    Chooser, Encoder, Ending, Grants, Header, Out, PostPublishMeta, PostedRead, PostedReadKind,
    SendMeta, Status, TakeBody, TakePoint, TapeKind, Value, block, encode_blob_payloads,
    encode_shared_payload, put_varint, stream_block,
};
use std::convert::Infallible;

fn read_slice(tape: &[u8]) -> impl FnMut(u64, &mut [u8]) -> Result<usize, Infallible> + '_ {
    move |offset, out| {
        let start = offset as usize;
        let n = out.len().min(tape.len().saturating_sub(start));
        if n != 0 {
            out[..n].copy_from_slice(&tape[start..start + n]);
        }
        Ok(n)
    }
}

fn test_header(tape_id: [u8; 16]) -> Vec<u8> {
    let h = Header {
        kind: TapeKind::Run(Grants::default()),
        tape_id,
        identity: b"app@1/main/main".to_vec(),
        revision: [7u8; 32],
        charge_policy: 0,
        limit: 65_536,
        bound: 0,
        chooser: Chooser::Fifo,
        arg: Vec::new(),
    };
    block(&tape_id, 0, 0, &h.encode([7u8; 32]).unwrap())
}

fn u64_shared_blob(v: u64) -> ([u8; 32], Vec<u8>) {
    let mut canon = Vec::new();
    put_varint(&mut canon, 8);
    canon.extend_from_slice(&v.to_le_bytes());
    put_varint(&mut canon, 0);
    let body = encode_shared_payload(8, &[], &canon);
    let digest = blob_digest(BlobKind::SharedPayload, &body);
    (digest, body)
}

fn helper_entry_block(tape_id: [u8; 16], stream_id: u32, parent: u32, spawn: u64) -> Vec<u8> {
    let mut entry_body = Vec::new();
    let desc = [hirsel_core_ids::CODE_IDENTITY_VERSION, b'r'];
    put_varint(&mut entry_body, desc.len() as u64);
    entry_body.extend_from_slice(&desc);
    entry_body.extend_from_slice(&4096u64.to_le_bytes());
    entry_body.push(0);
    entry_body.push(0);
    entry_body.push(0);
    let entry = Entry::decode(parent, spawn, entry_body).unwrap();
    let mut buf = Vec::new();
    let rest = entry.encode(&mut buf);
    assert!(rest.is_empty());
    stream_block(&tape_id, 0, stream_id, 0, &buf)
}

fn spawn_args_for_empty() -> Args {
    let mut a = Vec::new();
    let desc = [hirsel_core_ids::CODE_IDENTITY_VERSION, b'r'];
    put_varint(&mut a, desc.len() as u64);
    a.extend_from_slice(&desc);
    a.extend_from_slice(&4096u64.to_le_bytes());
    a.push(0);
    a.push(0);
    Args::of(&a)
}

fn encode_frames(frames: &[Frame]) -> Vec<u8> {
    let mut enc = Encoder::default();
    let mut out = Vec::new();
    for f in frames {
        let (head, data) = enc.frame(f).unwrap();
        out.extend(head);
        for d in data {
            out.extend(d);
        }
    }
    out
}

fn build_two_stream_posted_tape(
    root_frames: &[Frame],
    child_frames: &[Frame],
    blobs: &[([u8; 32], Vec<u8>)],
) -> Vec<u8> {
    let tape_id = [0x33u8; 16];
    let mut tape = test_header(tape_id);
    let mut blob_seq = 0u64;
    for (digest, body) in blobs {
        for payload in encode_blob_payloads(*digest, BlobKind::SharedPayload, body) {
            tape.extend(stream_block(&tape_id, 0, BLOB_STREAM, blob_seq, &payload));
            blob_seq += 1;
        }
    }
    tape.extend(helper_entry_block(tape_id, 1, 0, 0));
    tape.extend(stream_block(
        &tape_id,
        END,
        1,
        1,
        &encode_frames(child_frames),
    ));
    tape.extend(block(&tape_id, END, 1, &encode_frames(root_frames)));
    tape
}

fn empty_value() -> Value<'static> {
    Value::decode(&[0, 0]).unwrap()
}

fn posted_read_frame(
    rdr_ord: u64,
    home_stream: u32,
    home_reg_ord: u64,
    kind: PostedReadKind,
    version: u64,
    blob_digest: Option<[u8; 32]>,
    repeat_count: u64,
) -> Frame {
    Frame::Take {
        gap: 0,
        point: TakePoint::Operation,
        count: 0,
        body: TakeBody::encode(&Arrival::PostedRead(PostedRead {
            reader_ordinal: rdr_ord,
            home_stream,
            home_reg_ord,
            kind,
            version,
            blob_digest,
            repeat_count,
            nested_ordinals: Vec::new(),
        })),
    }
}

fn post_publish_frame(
    pub_ord: u64,
    home_stream: u32,
    home_reg_ord: u64,
    new_version: u64,
    blob_digest: [u8; 32],
) -> Frame {
    Frame::Op {
        task: 0,
        op: op::POST_PUBLISH,
        object: pub_ord,
        args: Args::Literal(Vec::new()),
        out: Out {
            status: Status::Ok,
            value: new_version,
            post_publish: Some(PostPublishMeta {
                home_stream,
                home_reg_ord,
                blob_digest,
            }),
            ..Out::default()
        },
    }
}

#[test]
fn verify_valid_posted_tape_passes_c1_through_c7() {
    let (d1, b1) = u64_shared_blob(10);
    let (d2, b2) = u64_shared_blob(20);
    let root_frames = vec![
        Frame::Op {
            task: 0,
            op: op::UNIT_SPAWN,
            object: 0,
            args: spawn_args_for_empty(),
            out: Out {
                status: Status::Ok,
                value: 1,
                ..Out::default()
            },
        },
        post_publish_frame(2, 0, 1, 2, d2),
        Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 0,
            body: TakeBody::encode(&Arrival::HelperEnd(
                4,
                HelperOutcome::Returned(empty_value()),
                0,
                0,
                Vec::new(),
            )),
        },
        Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 0,
            body: TakeBody::encode(&Arrival::PostedRelease(0, 1)),
        },
        Frame::End {
            gap: 0,
            ending: Ending::returned(&0u32.to_le_bytes()),
        },
    ];
    let child_frames = vec![
        posted_read_frame(1, 0, 1, PostedReadKind::Read, 1, Some(d1), 5),
        posted_read_frame(1, 0, 1, PostedReadKind::ReadIfNewerNone, 1, None, 12),
        posted_read_frame(1, 0, 1, PostedReadKind::ReadIfNewerSome, 2, Some(d2), 1),
        Frame::HelperEnd {
            gap: 0,
            ending: HelperEnding::encode(
                &HelperOutcome::Returned(crate::CanonicalValue::decode(&[0, 0]).unwrap()),
                0,
                0,
            ),
        },
    ];
    let tape = build_two_stream_posted_tape(&root_frames, &child_frames, &[(d1, b1), (d2, b2)]);
    let report = verify(read_slice(&tape)).unwrap();
    assert!(
        report.is_consistent(),
        "violations: {:?}",
        report.violations
    );
    assert_eq!(
        (report.sealed, report.opaque, report.pruned, report.blobs),
        (2, 0, 0, 2)
    );
}

#[test]
fn verify_catches_non_monotonic_unmatched_stale_hb_causal_cycle_and_blob_tamper() {
    let (d1, b1) = u64_shared_blob(10);
    let (d2, b2) = u64_shared_blob(20);
    let (d3, b3) = u64_shared_blob(30);

    let child_end = Frame::HelperEnd {
        gap: 0,
        ending: HelperEnding::encode(
            &HelperOutcome::Returned(crate::CanonicalValue::decode(&[0, 0]).unwrap()),
            0,
            0,
        ),
    };
    let root_spawn = Frame::Op {
        task: 0,
        op: op::UNIT_SPAWN,
        object: 0,
        args: spawn_args_for_empty(),
        out: Out {
            status: Status::Ok,
            value: 1,
            ..Out::default()
        },
    };
    let root_helper_end = Frame::Take {
        gap: 0,
        point: TakePoint::Operation,
        count: 0,
        body: TakeBody::encode(&Arrival::HelperEnd(
            4,
            HelperOutcome::Returned(empty_value()),
            0,
            0,
            Vec::new(),
        )),
    };
    let root_end = Frame::End {
        gap: 0,
        ending: Ending::returned(&0u32.to_le_bytes()),
    };

    let tape_mono = build_two_stream_posted_tape(
        &[
            root_spawn.clone(),
            post_publish_frame(2, 0, 1, 2, d2),
            root_helper_end.clone(),
            root_end.clone(),
        ],
        &[
            posted_read_frame(1, 0, 1, PostedReadKind::Read, 2, Some(d2), 1),
            posted_read_frame(1, 0, 1, PostedReadKind::Read, 1, Some(d1), 1),
            child_end.clone(),
        ],
        &[(d1, b1.clone()), (d2, b2.clone())],
    );
    let rep = verify(read_slice(&tape_mono)).unwrap();
    assert!(
        rep.violations.iter().any(|v| matches!(
            v,
            Violation::RegisterViolation(RegisterWitness::NonMonotonicRead {
                prev_version: 2,
                observed_version: 1,
                ..
            })
        )),
        "expected NonMonotonicRead, got {:?}",
        rep.violations
    );

    let tape_unmatched = build_two_stream_posted_tape(
        &[
            root_spawn.clone(),
            post_publish_frame(2, 0, 1, 2, d2),
            root_helper_end.clone(),
            root_end.clone(),
        ],
        &[
            posted_read_frame(1, 0, 1, PostedReadKind::Read, 3, Some(d3), 1),
            child_end.clone(),
        ],
        &[(d2, b2.clone()), (d3, b3.clone())],
    );
    let rep = verify(read_slice(&tape_unmatched)).unwrap();
    assert!(
        rep.violations.iter().any(|v| matches!(
            v,
            Violation::RegisterViolation(RegisterWitness::UnmatchedRead { version: 3, .. })
        )),
        "expected UnmatchedRead, got {:?}",
        rep.violations
    );

    let tape_stale = build_two_stream_posted_tape(
        &[
            root_spawn.clone(),
            post_publish_frame(2, 0, 1, 2, d2),
            Frame::Op {
                task: 0,
                op: op::CONN_SEND,
                object: 5,
                args: Args::of(&[0, 0]),
                out: Out {
                    status: Status::Ok,
                    value: 0,
                    send: Some(SendMeta {
                        inbox_stream: 1,
                        conn_ordinal: 1,
                        send_seq: 0,
                    }),
                    ..Out::default()
                },
            },
            root_helper_end.clone(),
            root_end.clone(),
        ],
        &[
            Frame::Take {
                gap: 0,
                point: TakePoint::Operation,
                count: 0,
                body: TakeBody::encode(&Arrival::Item(1, 0, 0, empty_value())),
            },
            posted_read_frame(1, 0, 1, PostedReadKind::Read, 1, Some(d1), 1),
            child_end.clone(),
        ],
        &[(d1, b1.clone()), (d2, b2.clone())],
    );
    let rep = verify(read_slice(&tape_stale)).unwrap();
    assert!(
        rep.violations.iter().any(|v| matches!(
            v,
            Violation::RegisterViolation(RegisterWitness::StaleReadAfterPublish {
                publish_version: 2,
                read_version: 1,
                ..
            })
        )),
        "expected StaleReadAfterPublish, got {:?}",
        rep.violations
    );

    let tape_cycle = build_two_stream_posted_tape(
        &[
            root_spawn.clone(),
            Frame::Take {
                gap: 0,
                point: TakePoint::Operation,
                count: 0,
                body: TakeBody::encode(&Arrival::Item(1, 1, 0, empty_value())),
            },
            post_publish_frame(2, 0, 1, 2, d2),
            root_helper_end.clone(),
            root_end.clone(),
        ],
        &[
            posted_read_frame(1, 0, 1, PostedReadKind::Read, 2, Some(d2), 1),
            Frame::Op {
                task: 0,
                op: op::CONN_SEND,
                object: 2,
                args: Args::of(&[0, 0]),
                out: Out {
                    status: Status::Ok,
                    value: 0,
                    send: Some(SendMeta {
                        inbox_stream: 0,
                        conn_ordinal: 1,
                        send_seq: 0,
                    }),
                    ..Out::default()
                },
            },
            child_end.clone(),
        ],
        &[(d2, b2.clone())],
    );
    let rep = verify(read_slice(&tape_cycle)).unwrap();
    assert!(
        rep.violations
            .iter()
            .any(|v| matches!(v, Violation::CausalCycle { .. })),
        "expected CausalCycle, got {:?}",
        rep.violations
    );

    let mut tampered_body = b2.clone();
    *tampered_body.last_mut().unwrap() ^= 0xff;
    let tape_tampered = build_two_stream_posted_tape(
        &[
            root_spawn.clone(),
            post_publish_frame(2, 0, 1, 2, d2),
            root_helper_end.clone(),
            root_end.clone(),
        ],
        &[
            posted_read_frame(1, 0, 1, PostedReadKind::Read, 2, Some(d2), 1),
            child_end.clone(),
        ],
        &[(d2, tampered_body)],
    );
    let rep = verify(read_slice(&tape_tampered)).unwrap();
    assert!(
        rep.violations
            .iter()
            .any(|v| matches!(v, Violation::BlobDigestMismatch { digest, .. } if *digest == d2)),
        "expected BlobDigestMismatch, got {:?}",
        rep.violations
    );

    let tape_c5 = build_two_stream_posted_tape(
        &[
            root_spawn,
            root_helper_end,
            Frame::Take {
                gap: 0,
                point: TakePoint::Operation,
                count: 0,
                body: TakeBody::encode(&Arrival::PostedRelease(0, 1)),
            },
            Frame::Take {
                gap: 0,
                point: TakePoint::Operation,
                count: 0,
                body: TakeBody::encode(&Arrival::PostedRelease(0, 1)),
            },
            Frame::Take {
                gap: 0,
                point: TakePoint::Operation,
                count: 0,
                body: TakeBody::encode(&Arrival::PostedRelease(1, 9)),
            },
            root_end,
        ],
        &[child_end],
        &[],
    );
    let rep = verify(read_slice(&tape_c5)).unwrap();
    assert!(
        rep.violations.iter().any(|v| matches!(
            v,
            Violation::DuplicateRelease {
                kind: "Posted",
                home_stream: 0,
                home_ordinal: 1,
                ..
            }
        )),
        "expected DuplicateRelease for Posted, got {:?}",
        rep.violations
    );
    assert!(
        rep.violations.iter().any(|v| matches!(
            v,
            Violation::UnadoptedSurvivorRelease {
                kind: "Posted",
                home_stream: 1,
                home_ordinal: 9,
                ..
            }
        )),
        "expected UnadoptedSurvivorRelease for Posted, got {:?}",
        rep.violations
    );
}

#[path = "history_tests.rs"]
mod history_tests;
