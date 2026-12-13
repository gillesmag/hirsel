use super::*;

fn shared_value(ord: u64, home_stream: u32, home_ordinal: u64, digest: [u8; 32]) -> Vec<u8> {
    let mut out = Vec::new();
    put_varint(&mut out, 8);
    out.extend_from_slice(&[0u8; 8]);
    put_varint(&mut out, 1);
    out.push(1);
    out.push(1);
    put_varint(&mut out, ord);
    out.extend_from_slice(&home_stream.to_le_bytes());
    put_varint(&mut out, home_ordinal);
    out.extend_from_slice(&digest);
    put_varint(&mut out, 0);
    out
}

fn u64_plain_value(v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    put_varint(&mut out, 8);
    out.extend_from_slice(&v.to_le_bytes());
    put_varint(&mut out, 0);
    out
}

fn opaque_header_block(
    tape_id: [u8; 16],
    stream_id: u32,
    parent: u32,
    spawn: u64,
    desc: &[u8],
) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&parent.to_le_bytes());
    payload.extend_from_slice(&spawn.to_le_bytes());
    put_varint(&mut payload, desc.len() as u64);
    payload.extend_from_slice(desc);
    stream_block(&tape_id, crate::OPAQUE, stream_id, 0, &payload)
}

fn pruned_header_block(tape_id: [u8; 16], stream_id: u32, parent: u32, spawn: u64) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&parent.to_le_bytes());
    payload.extend_from_slice(&spawn.to_le_bytes());
    stream_block(&tape_id, crate::PRUNED, stream_id, 0, &payload)
}

#[test]
fn verify_valid_multi_unit_with_opaque_and_pruned_peers() {
    let tape_id = [0x41u8; 16];
    let (blob_d, blob_body) = u64_shared_blob(777);
    let opaque_desc = [hirsel_core_ids::CODE_IDENTITY_VERSION, b'n'];
    let mut opaque_spawn_raw = Vec::new();
    put_varint(&mut opaque_spawn_raw, opaque_desc.len() as u64);
    opaque_spawn_raw.extend_from_slice(&opaque_desc);
    opaque_spawn_raw.extend_from_slice(&4096u64.to_le_bytes());
    opaque_spawn_raw.extend_from_slice(&[0, 0]);

    let val_a = u64_plain_value(101);
    let val_b = u64_plain_value(202);
    let shared_from_opaque = shared_value(1, 2, 1, blob_d);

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
        Frame::Op {
            task: 0,
            op: op::UNIT_SPAWN,
            object: 0,
            args: Args::of(&opaque_spawn_raw),
            out: Out {
                status: Status::Ok,
                value: 2,
                ..Out::default()
            },
        },
        Frame::Op {
            task: 0,
            op: op::UNIT_SPAWN,
            object: 0,
            args: spawn_args_for_empty(),
            out: Out {
                status: Status::Ok,
                value: 3,
                ..Out::default()
            },
        },
        Frame::Op {
            task: 0,
            op: op::CONN_TRY_SEND,
            object: 10,
            args: Args::of(&val_a),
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
        Frame::Issue {
            task: 0,
            op: op::CONN_SEND,
            object: 10,
            args: Args::of(&val_b),
            send_target: Some(crate::SendTarget {
                inbox_stream: 1,
                conn_ordinal: 1,
            }),
        },
        Frame::Take {
            gap: 0,
            point: TakePoint::Pump,
            count: 0,
            body: TakeBody::encode(&Arrival::Settlement(5, Settlement::Accepted(1))),
        },
        Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 0,
            body: TakeBody::encode(&Arrival::HelperEnd(
                2,
                HelperOutcome::Returned(Value::decode(&shared_from_opaque).unwrap()),
                0,
                0,
                vec![crate::Survivor {
                    name: SurvivorName {
                        kind: SurvivorKind::Shared,
                        stream: 2,
                        ordinal: 1,
                    },
                    amount: 48,
                }],
            )),
        },
        Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 0,
            body: TakeBody::encode(&Arrival::HelperEnd(
                3,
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
            body: TakeBody::encode(&Arrival::HelperEnd(
                1,
                HelperOutcome::Returned(empty_value()),
                17,
                0,
                Vec::new(),
            )),
        },
        Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 0,
            body: TakeBody::encode(&Arrival::SharedRelease(2, 1)),
        },
        Frame::End {
            gap: 0,
            ending: Ending::returned(&0u32.to_le_bytes()),
        },
    ];

    let child1_frames = vec![
        Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 0,
            body: TakeBody::encode(&Arrival::Item(1, 0, 0, Value::decode(&val_a).unwrap())),
        },
        Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 0,
            body: TakeBody::encode(&Arrival::Item(1, 0, 1, Value::decode(&val_b).unwrap())),
        },
        Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 0,
            body: TakeBody::encode(&Arrival::Item(
                1,
                2,
                99,
                Value::decode(&shared_from_opaque).unwrap(),
            )),
        },
        Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 0,
            body: TakeBody::encode(&Arrival::Item(1, 3, 42, empty_value())),
        },
        Frame::HelperEnd {
            gap: 0,
            ending: HelperEnding::encode(
                &HelperOutcome::Returned(crate::CanonicalValue::decode(&[0, 0]).unwrap()),
                17,
                0,
            ),
        },
    ];

    let grandchild_frames = vec![Frame::HelperEnd {
        gap: 0,
        ending: HelperEnding::encode(
            &HelperOutcome::Returned(crate::CanonicalValue::decode(&[0, 0]).unwrap()),
            0,
            0,
        ),
    }];

    let mut tape = test_header(tape_id);
    for (seq, payload) in encode_blob_payloads(blob_d, BlobKind::SharedPayload, &blob_body)
        .into_iter()
        .enumerate()
    {
        tape.extend(stream_block(&tape_id, 0, BLOB_STREAM, seq as u64, &payload));
    }
    tape.extend(helper_entry_block(tape_id, 1, 0, 0));
    tape.extend(stream_block(
        &tape_id,
        END,
        1,
        1,
        &encode_frames(&child1_frames),
    ));
    tape.extend(opaque_header_block(tape_id, 2, 0, 1, &opaque_desc));
    tape.extend(pruned_header_block(tape_id, 3, 0, 2));
    tape.extend(helper_entry_block(tape_id, 4, 2, 0));
    tape.extend(stream_block(
        &tape_id,
        END,
        4,
        1,
        &encode_frames(&grandchild_frames),
    ));
    tape.extend(block(&tape_id, END, 1, &encode_frames(&root_frames)));

    let report = verify(read_slice(&tape)).unwrap();
    assert!(
        report.is_consistent(),
        "expected valid multi-unit + opaque + pruned tape, got: {:?}",
        report.violations
    );
    assert_eq!(
        (report.sealed, report.opaque, report.pruned, report.blobs),
        (3, 1, 1, 1)
    );
}

#[test]
fn verify_catches_c1_through_c6_witnesses() {
    let tape_id = [0x52u8; 16];
    let (blob_d, blob_body) = u64_shared_blob(55);
    let val_a = u64_plain_value(1);
    let val_b = u64_plain_value(2);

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
            1,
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

    {
        let mut tape = test_header(tape_id);
        tape.extend(stream_block(
            &tape_id,
            crate::TRUNCATED,
            BLOB_STREAM,
            0,
            &[],
        ));
        tape.extend(block(&tape_id, END, 1, &encode_frames(&[root_end.clone()])));
        let rep = verify(read_slice(&tape)).unwrap();
        assert!(
            rep.violations.iter().any(|v| matches!(
                v,
                Violation::TruncatedStream {
                    stream,
                    ..
                } if *stream == BLOB_STREAM
            )),
            "expected BLOB_STREAM TruncatedStream, got {:?}",
            rep.violations
        );
    }

    {
        let missing_val = shared_value(1, 0, 1, blob_d);
        let tape = build_two_stream_posted_tape(
            &[
                root_spawn.clone(),
                Frame::Op {
                    task: 0,
                    op: op::CONN_SEND,
                    object: 2,
                    args: Args::of(&Value::decode(&missing_val).unwrap().canonical()),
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
                    body: TakeBody::encode(&Arrival::Item(
                        1,
                        0,
                        0,
                        Value::decode(&missing_val).unwrap(),
                    )),
                },
                child_end.clone(),
            ],
            &[],
        );
        let rep = verify(read_slice(&tape)).unwrap();
        assert!(
            rep.violations
                .iter()
                .any(|v| matches!(v, Violation::MissingBlob { digest, .. } if *digest == blob_d)),
            "expected MissingBlob, got {:?}",
            rep.violations
        );

        let d_a = [0xAA; 32];
        let d_b = [0xBB; 32];
        let mut deps = BTreeMap::new();
        deps.insert(d_a, vec![d_b]);
        deps.insert(d_b, vec![d_a]);
        let cycle = find_blob_cycle(&deps).expect("expected blob cycle");
        assert_eq!(cycle.len(), 3);
        assert_eq!(cycle.first(), cycle.last());
    }

    {
        let mut tape = test_header(tape_id);
        let bad_spawn = Frame::Op {
            task: 0,
            op: op::UNIT_SPAWN,
            object: 0,
            args: spawn_args_for_empty(),
            out: Out {
                status: Status::Ok,
                value: 9,
                ..Out::default()
            },
        };
        tape.extend(block(
            &tape_id,
            END,
            1,
            &encode_frames(&[bad_spawn, root_end.clone()]),
        ));
        let rep = verify(read_slice(&tape)).unwrap();
        assert!(
            rep.violations.iter().any(|v| matches!(
                v,
                Violation::MissingChildStream {
                    child_stream: 9,
                    ..
                }
            )),
            "expected MissingChildStream, got {:?}",
            rep.violations
        );

        let wrong_args_spawn = Frame::Op {
            task: 0,
            op: op::UNIT_SPAWN,
            object: 0,
            args: Args::Literal(vec![1, 2, 3]),
            out: Out {
                status: Status::Ok,
                value: 1,
                ..Out::default()
            },
        };
        let wrong_residual_take = Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 0,
            body: TakeBody::encode(&Arrival::HelperEnd(
                1,
                HelperOutcome::Returned(empty_value()),
                99,
                0,
                Vec::new(),
            )),
        };
        let tape = build_two_stream_posted_tape(
            &[wrong_args_spawn, wrong_residual_take, root_end.clone()],
            &[child_end.clone()],
            &[],
        );
        let rep = verify(read_slice(&tape)).unwrap();
        assert!(
            rep.violations.iter().any(|v| matches!(
                v,
                Violation::SpawnEntryMismatch {
                    child_stream: 1,
                    ..
                }
            )),
            "expected SpawnEntryMismatch, got {:?}",
            rep.violations
        );
        assert!(
            rep.violations.iter().any(|v| matches!(
                v,
                Violation::HelperEndMismatch {
                    field: "residual",
                    ..
                }
            )),
            "expected HelperEndMismatch residual, got {:?}",
            rep.violations
        );

        let tape = build_two_stream_posted_tape(&[root_end.clone()], &[child_end.clone()], &[]);
        let rep = verify(read_slice(&tape)).unwrap();
        assert!(
            rep.violations.iter().any(|v| matches!(
                v,
                Violation::SpawnEntryMismatch {
                    child_stream: 1,
                    ..
                }
            )),
            "expected reverse SpawnEntryMismatch for unspawned child, got {:?}",
            rep.violations
        );
    }

    {
        let tape = build_two_stream_posted_tape(
            &[
                root_spawn.clone(),
                Frame::Op {
                    task: 0,
                    op: op::CONN_SEND,
                    object: 5,
                    args: Args::of(&val_a),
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
                Frame::Op {
                    task: 0,
                    op: op::CONN_SEND,
                    object: 5,
                    args: Args::of(&val_b),
                    out: Out {
                        status: Status::Ok,
                        value: 0,
                        send: Some(SendMeta {
                            inbox_stream: 1,
                            conn_ordinal: 1,
                            send_seq: 1,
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
                    body: TakeBody::encode(&Arrival::Item(1, 0, 1, Value::decode(&val_a).unwrap())),
                },
                Frame::Take {
                    gap: 0,
                    point: TakePoint::Operation,
                    count: 0,
                    body: TakeBody::encode(&Arrival::Item(1, 0, 2, Value::decode(&val_a).unwrap())),
                },
                Frame::Take {
                    gap: 0,
                    point: TakePoint::Operation,
                    count: 0,
                    body: TakeBody::encode(&Arrival::Item(1, 99, 0, empty_value())),
                },
                child_end.clone(),
            ],
            &[],
        );
        let rep = verify(read_slice(&tape)).unwrap();
        assert!(
            rep.violations.iter().any(|v| matches!(
                v,
                Violation::FifoOrderViolation {
                    expected_seq: 0,
                    observed_seq: 1,
                    ..
                }
            )),
            "expected FifoOrderViolation, got {:?}",
            rep.violations
        );
        assert!(
            rep.violations
                .iter()
                .any(|v| matches!(v, Violation::SendTakePayloadMismatch { send_seq: 1, .. })),
            "expected SendTakePayloadMismatch, got {:?}",
            rep.violations
        );
        assert!(
            rep.violations
                .iter()
                .any(|v| matches!(v, Violation::UnmatchedTake { send_seq: 2, .. })),
            "expected UnmatchedTake for missing send seq 2, got {:?}",
            rep.violations
        );
        assert!(
            rep.violations.iter().any(
                |v| matches!(v, Violation::UnmatchedTake { sender, .. } if sender == "stream.99")
            ),
            "expected UnmatchedTake for unknown sender stream 99, got {:?}",
            rep.violations
        );
    }

    {
        let tape = build_two_stream_posted_tape(
            &[
                root_spawn.clone(),
                root_helper_end.clone(),
                Frame::Take {
                    gap: 0,
                    point: TakePoint::Operation,
                    count: 0,
                    body: TakeBody::encode(&Arrival::SharedRelease(0, 1)),
                },
                Frame::Take {
                    gap: 0,
                    point: TakePoint::Operation,
                    count: 0,
                    body: TakeBody::encode(&Arrival::SharedRelease(0, 1)),
                },
                Frame::Take {
                    gap: 0,
                    point: TakePoint::Operation,
                    count: 0,
                    body: TakeBody::encode(&Arrival::LastRelease(1, 3, 64, 0)),
                },
                root_end.clone(),
            ],
            &[child_end.clone()],
            &[],
        );
        let rep = verify(read_slice(&tape)).unwrap();
        assert!(
            rep.violations.iter().any(|v| matches!(
                v,
                Violation::DuplicateRelease {
                    kind: "Shared",
                    home_stream: 0,
                    home_ordinal: 1,
                    ..
                }
            )),
            "expected DuplicateRelease Shared, got {:?}",
            rep.violations
        );
        assert!(
            rep.violations.iter().any(|v| matches!(
                v,
                Violation::UnadoptedSurvivorRelease {
                    kind: "Connection",
                    home_stream: 1,
                    home_ordinal: 3,
                    ..
                }
            )),
            "expected UnadoptedSurvivorRelease Connection, got {:?}",
            rep.violations
        );
    }

    {
        let _ = blob_body;
        let tape = build_two_stream_posted_tape(
            &[
                root_spawn,
                Frame::Take {
                    gap: 0,
                    point: TakePoint::Operation,
                    count: 0,
                    body: TakeBody::encode(&Arrival::Item(1, 1, 0, Value::decode(&val_b).unwrap())),
                },
                Frame::Op {
                    task: 0,
                    op: op::CONN_SEND,
                    object: 5,
                    args: Args::of(&val_a),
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
                root_helper_end,
                root_end,
            ],
            &[
                Frame::Take {
                    gap: 0,
                    point: TakePoint::Operation,
                    count: 0,
                    body: TakeBody::encode(&Arrival::Item(1, 0, 0, Value::decode(&val_a).unwrap())),
                },
                Frame::Op {
                    task: 0,
                    op: op::CONN_SEND,
                    object: 5,
                    args: Args::of(&val_b),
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
                child_end,
            ],
            &[],
        );
        let rep = verify(read_slice(&tape)).unwrap();
        let cycle = rep.violations.iter().find_map(|v| match v {
            Violation::CausalCycle { edges } => Some((edges, v.to_string())),
            _ => None,
        });
        let (edges, display) = cycle.expect("expected CausalCycle");
        assert_eq!(
            edges.len(),
            4,
            "shortest cycle has 2 program_order + 2 conn_send edges: {edges:?}"
        );
        assert!(
            display.contains("--[conn_send]-->") && display.contains("--[program_order]-->"),
            "cycle witness Display must render edge path: {display}"
        );
    }
}
