use super::*;
use crate::blobs::{blob_digest, encode_shared_payload};
use crate::verify::verify;
use crate::{
    Args, CanonicalValue, Chooser, Encoder, Ending, Entry, Grants, Header, HelperEnding, OPAQUE,
    Out, PostPublishMeta, PostedRead, PostedReadKind, Status, TakeBody, TakePoint, TapeKind, Value,
    block, put_varint,
};
use std::convert::Infallible;

fn reader(tape: &[u8]) -> impl FnMut(u64, &mut [u8]) -> Result<usize, Infallible> + '_ {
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
        revision: [9u8; 32],
        charge_policy: 0,
        limit: 65_536,
        bound: 0,
        chooser: Chooser::Fifo,
        arg: Vec::new(),
    };
    block(&tape_id, 0, 0, &h.encode([9u8; 32]).unwrap())
}

fn make_shared_blob(raw: &[u8], nested: Option<(u32, u64, [u8; 32])>) -> ([u8; 32], Vec<u8>) {
    let mut canon = Vec::new();
    put_varint(&mut canon, 8);
    canon.extend_from_slice(&[0u8; 8]);
    let parts = if nested.is_some() { 2 } else { 1 };
    put_varint(&mut canon, parts);
    canon.push(0);
    put_varint(&mut canon, raw.len() as u64);
    canon.extend_from_slice(raw);
    if let Some((hs, ho, nd)) = nested {
        canon.push(1);
        canon.push(1);
        canon.extend_from_slice(&hs.to_le_bytes());
        put_varint(&mut canon, ho);
        canon.extend_from_slice(&nd);
    }
    let body = encode_shared_payload(8, &[[0, 0, 1, 1]], &canon);
    let digest = blob_digest(BlobKind::SharedPayload, &body);
    (digest, body)
}

fn shared_value(ord: u64, hs: u32, ho: u64, digest: [u8; 32], nested_ords: &[u64]) -> Vec<u8> {
    let mut v = Vec::new();
    put_varint(&mut v, 8);
    v.extend_from_slice(&[0u8; 8]);
    put_varint(&mut v, 1);
    v.push(1);
    v.push(1);
    put_varint(&mut v, ord);
    v.extend_from_slice(&hs.to_le_bytes());
    put_varint(&mut v, ho);
    v.extend_from_slice(&digest);
    put_varint(&mut v, nested_ords.len() as u64);
    for &no in nested_ords {
        put_varint(&mut v, no);
    }
    v
}

fn plain_value() -> Vec<u8> {
    let mut v = Vec::new();
    put_varint(&mut v, 0);
    put_varint(&mut v, 0);
    v
}

fn helper_entry_body(descriptor: &[u8], value_bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    put_varint(&mut body, descriptor.len() as u64);
    body.extend_from_slice(descriptor);
    body.extend_from_slice(&4096u64.to_le_bytes());
    body.push(0);
    body.extend_from_slice(value_bytes);
    body
}

fn unit_spawn_args_for(descriptor: &[u8], value_bytes: &[u8]) -> Args {
    let val = Value::decode(value_bytes).unwrap();
    let mut out = Vec::new();
    put_varint(&mut out, descriptor.len() as u64);
    out.extend_from_slice(descriptor);
    out.extend_from_slice(&4096u64.to_le_bytes());
    out.extend(val.canonical());
    Args::of(&out)
}

fn emit_helper_header(
    tape_id: &[u8; 16],
    stream_id: u32,
    parent: u32,
    spawn_index: u64,
    entry_body: Vec<u8>,
) -> Vec<u8> {
    let entry = Entry::decode(parent, spawn_index, entry_body).unwrap();
    let mut buf = Vec::new();
    let rest = entry.encode(&mut buf);
    assert!(rest.is_empty());
    stream_block(tape_id, 0, stream_id, 0, &buf)
}

#[test]
fn prune_refuses_root_unknown_opaque_and_unfinished_streams() {
    let tape_id = [0x31u8; 16];
    let desc = [hirsel_core_ids::CODE_IDENTITY_VERSION, b'h'];
    let mut tape = test_header(tape_id);
    let mut op_payload = Vec::new();
    op_payload.extend_from_slice(&0u32.to_le_bytes());
    op_payload.extend_from_slice(&0u64.to_le_bytes());
    put_varint(&mut op_payload, desc.len() as u64);
    op_payload.extend_from_slice(&desc);
    tape.extend(stream_block(&tape_id, OPAQUE, 1, 0, &op_payload));
    tape.extend(emit_helper_header(
        &tape_id,
        2,
        0,
        1,
        helper_entry_body(&desc, &plain_value()),
    ));
    tape.extend(emit_helper_header(
        &tape_id,
        3,
        0,
        2,
        helper_entry_body(&desc, &plain_value()),
    ));
    let mut enc3 = Encoder::default();
    let (f3, _) = enc3
        .frame(&Frame::HelperEnd {
            gap: 0,
            ending: HelperEnding::encode(&HelperOutcome::Deadlock(0), 0, 0),
        })
        .unwrap();
    tape.extend(stream_block(&tape_id, END, 3, 1, &f3));
    let mut enc0 = Encoder::default();
    let (f0, _) = enc0
        .frame(&Frame::End {
            gap: 0,
            ending: Ending::returned(&0u32.to_le_bytes()),
        })
        .unwrap();
    tape.extend(block(&tape_id, END, 1, &f0));

    let mut sink = Vec::new();
    let err = prune_tape(
        reader(&tape),
        |b| -> Result<(), Infallible> {
            sink.extend_from_slice(b);
            Ok(())
        },
        &PruneOptions {
            drop_units: vec!["root".into()],
            keep_last_epochs: None,
        },
    )
    .unwrap_err();
    assert!(matches!(err, PruneError::CannotDropRoot));

    let err = prune_tape(
        reader(&tape),
        |_| -> Result<(), Infallible> { Ok(()) },
        &PruneOptions {
            drop_units: vec!["root.99".into()],
            keep_last_epochs: None,
        },
    )
    .unwrap_err();
    assert!(matches!(err, PruneError::UnknownUnit(u) if u == "root.99"));

    let err = prune_tape(
        reader(&tape),
        |_| -> Result<(), Infallible> { Ok(()) },
        &PruneOptions {
            drop_units: vec!["root.0".into()],
            keep_last_epochs: None,
        },
    )
    .unwrap_err();
    assert!(matches!(err, PruneError::CannotDropOpaque { unit } if unit == "root.0"));

    let err = prune_tape(
        reader(&tape),
        |_| -> Result<(), Infallible> { Ok(()) },
        &PruneOptions {
            drop_units: vec!["root.1".into()],
            keep_last_epochs: None,
        },
    )
    .unwrap_err();
    assert!(matches!(err, PruneError::UnfinishedStream { unit, stream: 2 } if unit == "root.1"));

    let err = prune_tape(
        reader(&tape),
        |_| -> Result<(), Infallible> { Ok(()) },
        &PruneOptions {
            drop_units: vec![],
            keep_last_epochs: Some(1),
        },
    )
    .unwrap_err();
    assert!(matches!(err, PruneError::UnfinishedStream { unit, stream: 2 } if unit == "root.1"));
}

#[test]
fn prune_transitive_blob_gc_posted_and_grandchild_preservation() {
    let tape_id = [0x55u8; 16];
    let desc = [hirsel_core_ids::CODE_IDENTITY_VERSION, b'e'];

    let (dead_d, dead_body) = make_shared_blob(b"dead-only-in-epoch-0", None);
    let (inner_d, inner_body) = make_shared_blob(b"nested-inner-live", None);
    let (outer_d, outer_body) = make_shared_blob(b"outer-live-from-epoch-0", Some((1, 2, inner_d)));
    let (posted_d, posted_body) = make_shared_blob(b"posted-register-v2", None);

    let mut tape = test_header(tape_id);
    let mut blob_seq = 0u64;
    for (d, body) in [
        (dead_d, &dead_body),
        (inner_d, &inner_body),
        (outer_d, &outer_body),
        (posted_d, &posted_body),
    ] {
        for payload in encode_blob_payloads(d, BlobKind::SharedPayload, body) {
            tape.extend(stream_block(&tape_id, 0, BLOB_STREAM, blob_seq, &payload));
            blob_seq += 1;
        }
    }

    let s1_entry_val = shared_value(1, 1, 1, dead_d, &[]);
    let s1_args = unit_spawn_args_for(&desc, &s1_entry_val);
    tape.extend(emit_helper_header(
        &tape_id,
        1,
        0,
        0,
        helper_entry_body(&desc, &s1_entry_val),
    ));
    let gc_entry_val = plain_value();
    let gc_args = unit_spawn_args_for(&desc, &gc_entry_val);
    let mut enc1 = Encoder::default();
    let mut s1_payload = Vec::new();
    let (sp_gc, _) = enc1
        .frame(&Frame::Op {
            task: 0,
            op: op::UNIT_SPAWN,
            object: 0,
            args: gc_args,
            out: Out {
                status: Status::Ok,
                value: 4,
                ..Out::default()
            },
        })
        .unwrap();
    s1_payload.extend(sp_gc);
    let (end1, _) = enc1
        .frame(&Frame::HelperEnd {
            gap: 0,
            ending: HelperEnding::encode(
                &HelperOutcome::Returned(CanonicalValue::decode(&plain_value()).unwrap()),
                0,
                0,
            ),
        })
        .unwrap();
    s1_payload.extend(end1);
    tape.extend(stream_block(&tape_id, END, 1, 1, &s1_payload));

    tape.extend(emit_helper_header(
        &tape_id,
        4,
        1,
        0,
        helper_entry_body(&desc, &gc_entry_val),
    ));
    let mut enc4 = Encoder::default();
    let (end4, _) = enc4
        .frame(&Frame::HelperEnd {
            gap: 0,
            ending: HelperEnding::encode(
                &HelperOutcome::Returned(CanonicalValue::decode(&plain_value()).unwrap()),
                0,
                0,
            ),
        })
        .unwrap();
    tape.extend(stream_block(&tape_id, END, 4, 1, &end4));

    let s2_val = plain_value();
    let s2_args = unit_spawn_args_for(&desc, &s2_val);
    tape.extend(emit_helper_header(
        &tape_id,
        2,
        0,
        1,
        helper_entry_body(&desc, &s2_val),
    ));
    let mut enc2 = Encoder::default();
    let (end2, _) = enc2
        .frame(&Frame::HelperEnd {
            gap: 0,
            ending: HelperEnding::encode(
                &HelperOutcome::Returned(CanonicalValue::decode(&plain_value()).unwrap()),
                0,
                0,
            ),
        })
        .unwrap();
    tape.extend(stream_block(&tape_id, END, 2, 1, &end2));

    let s3_val = shared_value(1, 1, 1, outer_d, &[2]);
    let s3_args = unit_spawn_args_for(&desc, &s3_val);
    tape.extend(emit_helper_header(
        &tape_id,
        3,
        0,
        2,
        helper_entry_body(&desc, &s3_val),
    ));
    let mut enc3 = Encoder::default();
    let mut s3_payload = Vec::new();
    let (pr_frame, _) = enc3
        .frame(&Frame::Take {
            gap: 0,
            point: TakePoint::Operation,
            count: 1,
            body: TakeBody::encode(&Arrival::PostedRead(PostedRead {
                reader_ordinal: 1,
                home_stream: 0,
                home_reg_ord: 1,
                kind: PostedReadKind::Read,
                version: 2,
                blob_digest: Some(posted_d),
                repeat_count: 1,
                nested_ordinals: vec![],
            })),
        })
        .unwrap();
    s3_payload.extend(pr_frame);
    let (end3, _) = enc3
        .frame(&Frame::HelperEnd {
            gap: 0,
            ending: HelperEnding::encode(
                &HelperOutcome::Returned(CanonicalValue::decode(&plain_value()).unwrap()),
                0,
                0,
            ),
        })
        .unwrap();
    s3_payload.extend(end3);
    tape.extend(stream_block(&tape_id, END, 3, 1, &s3_payload));

    let mut enc0 = Encoder::default();
    let mut r_payload = Vec::new();
    for (child, args) in [(1u64, s1_args), (2u64, s2_args), (3u64, s3_args)] {
        let (f, _) = enc0
            .frame(&Frame::Op {
                task: 0,
                op: op::UNIT_SPAWN,
                object: 0,
                args,
                out: Out {
                    status: Status::Ok,
                    value: child,
                    ..Out::default()
                },
            })
            .unwrap();
        r_payload.extend(f);
    }
    let (pub_frame, _) = enc0
        .frame(&Frame::Op {
            task: 0,
            op: op::POST_PUBLISH,
            object: 1,
            args: Args::Literal(vec![]),
            out: Out {
                status: Status::Ok,
                value: 2,
                post_publish: Some(PostPublishMeta {
                    home_stream: 0,
                    home_reg_ord: 1,
                    blob_digest: posted_d,
                }),
                ..Out::default()
            },
        })
        .unwrap();
    r_payload.extend(pub_frame);
    let (end0, _) = enc0
        .frame(&Frame::End {
            gap: 0,
            ending: Ending::returned(&0u32.to_le_bytes()),
        })
        .unwrap();
    r_payload.extend(end0);
    tape.extend(block(&tape_id, END, 1, &r_payload));

    let before = verify(reader(&tape)).unwrap();
    assert!(before.is_consistent(), "{:?}", before.violations);
    assert_eq!(before.sealed, 5);
    assert_eq!(before.blobs, 4);

    let mut pruned = Vec::new();
    let report = prune_tape(
        reader(&tape),
        |b| -> Result<(), Infallible> {
            pruned.extend_from_slice(b);
            Ok(())
        },
        &PruneOptions {
            drop_units: vec![],
            keep_last_epochs: Some(1),
        },
    )
    .unwrap();
    assert_eq!(report.kept_recorded, 3);
    assert_eq!(report.opaque, 0);
    assert_eq!(report.pruned_now, 2);
    assert_eq!(report.pruned_total, 2);
    assert_eq!(report.blobs_before, 4);
    assert_eq!(report.blobs_kept, 3);
    assert_eq!(report.blobs_dropped, 1);
    assert_eq!(report.dropped_units, vec!["root.0", "root.1"]);

    let (idx, _) = Index::open(reader(&pruned)).unwrap();
    assert!(idx.is_complete());
    assert_eq!(
        idx.paths().collect::<Vec<_>>(),
        vec![
            (0, "root".into()),
            (1, "root.0".into()),
            (4, "root.0.0".into()),
            (2, "root.1".into()),
            (3, "root.2".into()),
        ]
    );
    assert!(!idx.blobs().contains_key(&dead_d));
    assert!(idx.blobs().contains_key(&outer_d));
    assert!(idx.blobs().contains_key(&inner_d));
    assert!(idx.blobs().contains_key(&posted_d));

    let after = verify(reader(&pruned)).unwrap();
    assert!(after.is_consistent(), "{:?}", after.violations);
    assert_eq!(after.sealed, 3);
    assert_eq!(after.opaque, 0);
    assert_eq!(after.pruned, 2);
    assert_eq!(after.blobs, 3);
}
