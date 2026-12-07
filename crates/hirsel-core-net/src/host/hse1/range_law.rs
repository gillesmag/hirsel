//! Laws E2 to E4 of `docs/spec/core-crypto.md` "HSE1 laws", on the oracle object of
//! `wire_oracle.py` `chunked`, whose commitments and proofs come from the script's tree.

use super::{super::*, CHUNK, ENTRY, counting, grant, oracle, seeded, store_restore};

/// E2. Bug: the opener trusts a chunk's tag without the tree. B was sealed with A's
/// draws and fields, so it shares D and the data key, and its chunk 1 carries a valid tag
/// for A's key at index 1. A's tree lacks it.
#[test]
fn a_valid_tag_is_not_enough() {
    let o = oracle();
    let policy = store_restore();
    let writer = o.commitment();
    let mut opening = Opening::begin(&grant(&policy, &writer), &seeded(0), o.headers).unwrap();
    let proof = o.proof("proof1");
    let mut out = vec![0; CHUNK];
    let b1 = include_bytes!("testdata/hse1-chunks-b1.bin");
    assert_eq!(
        opening.chunk(1, &proof, b1, &mut out),
        Err(KeyFailure::Denied)
    );
    assert_eq!(opening.chunk(1, &proof, o.chunks[1], &mut out), Ok(CHUNK));
    assert_eq!(out, counting(251)[CHUNK..2 * CHUNK]);
}

/// E3. Bug: a failed tag check leaves the opening usable, so one charge covers a failed
/// open per chunk. A writer that commits the root of a changed chunk 1 is the only way
/// such bytes reach the cipher.
#[test]
fn one_failed_open_per_opening() {
    let o = oracle();
    let policy = store_restore();
    let key = seeded(0);
    let mut flipped = o.chunks[1].to_vec();
    flipped[0] ^= 1;
    let writer = Commitment {
        root: o.digest("flipped_root"),
        ..o.commitment()
    };
    let proof0 = o.proof("flipped_proof0");
    let mut out = vec![0xa5; CHUNK];
    let mut control = Opening::begin(&grant(&policy, &writer), &key, o.headers).unwrap();
    assert_eq!(control.chunk(0, &proof0, o.chunks[0], &mut out), Ok(CHUNK));

    out.fill(0xa5);
    let mut opening = Opening::begin(&grant(&policy, &writer), &key, o.headers).unwrap();
    let refused = opening.chunk(1, &o.proof("proof1"), &flipped, &mut out);
    assert_eq!(refused, Err(KeyFailure::Tampered));
    assert!(out.iter().all(|byte| *byte == 0xa5));
    let refused = opening.chunk(0, &proof0, o.chunks[0], &mut out);
    assert_eq!(refused, Err(KeyFailure::Tampered));

    // Headers that match their commitment and, under the seed-0 key's id, wrap the data
    // key to the seed-64 key. The MAC is good, so the other recipient opens them.
    let wrong = include_bytes!("testdata/hse1-wrong-wrap.bin");
    let wrong_writer = Commitment {
        recipient_header: o.digest("wrong_recipients"),
        ..o.commitment()
    };
    let wrong_grant = grant(&policy, &wrong_writer);
    let refused = Opening::begin(&wrong_grant, &key, wrong).err();
    assert_eq!(refused, Some(KeyFailure::Tampered));
    assert!(Opening::begin(&wrong_grant, &seeded(64), wrong).is_ok());

    // One changed byte of the nonce, the first recipient id or the MAC is Denied.
    let header = o.headers.len() - (10 + 2 * ENTRY + 48);
    for offset in [header - 44, header + 10, o.headers.len() - 1] {
        let mut changed = o.headers.to_vec();
        changed[offset] ^= 1;
        let refused = Opening::begin(&grant(&policy, &o.commitment()), &key, &changed).err();
        assert_eq!(refused, Some(KeyFailure::Denied), "offset {offset}");
    }
}

/// E4. Bug: the opener derives a chunk's nonce from the order of calls.
#[test]
fn chunks_open_in_any_order() {
    let o = oracle();
    let policy = store_restore();
    let writer = o.commitment();
    let mut opening = Opening::begin(&grant(&policy, &writer), &seeded(0), o.headers).unwrap();
    let mut plain = vec![0; 2 * CHUNK + 1];
    for index in [2, 0, 1] {
        let at = index * CHUNK;
        let proof = o.proof(&format!("proof{index}"));
        let len = opening.chunk(index as u64, &proof, o.chunks[index], &mut plain[at..]);
        assert_eq!(len, Ok((plain.len() - at).min(CHUNK)));
    }
    assert_eq!(plain, counting(251));
}
