use super::{super::*, Attempts, CHUNK, EPOCH, GENERATION, binding, hash};

#[test]
fn range_custody_requires_the_writer_proof_and_a_generation_attempt() {
    let key = Opener::from_seed(&Zeroizing::new([2; 64])).unwrap();
    let ceiling = SecretPolicy::parse("mac kdf").unwrap();
    let policy = SecretPolicy::parse("mac").unwrap();
    let object = ObjectBinding {
        purpose: Purpose::BackupChunkSet,
        ..binding(&ceiling)
    };
    let mut plain = vec![0x31; 2 * CHUNK + 29];
    plain[CHUNK..2 * CHUNK].fill(0x5c);
    plain[2 * CHUNK..].fill(0x28);
    let sealed = seal(
        &SealGrant {
            binding: object,
            epoch: EPOCH,
            recipients: &[key.recipient().id()],
        },
        &[key.recipient()],
        &plain,
    )
    .unwrap();
    let (headers, ciphertext) = sealed
        .packet
        .split_at(sealed.packet.len() - plain.len() - 48);
    let chunks: Vec<_> = ciphertext.chunks(CHUNK + 16).collect();
    let leaf = |index: u64, chunk: &[u8]| {
        hash(
            &[
                &[0][..],
                &sealed.commitment.header,
                &index.to_be_bytes(),
                chunk,
            ]
            .concat(),
        )
    };
    let node = |left: &Digest, right: &Digest| hash(&[&[1][..], left, right].concat());
    let leftmost = leaf(0, chunks[0]);
    let middle = leaf(1, chunks[1]);
    let right = leaf(2, chunks[2]);
    let left = node(&leftmost, &middle);
    let commitment = RangeCommitment {
        header: sealed.commitment.header,
        recipient_header: sealed.commitment.recipient_header,
        payload_root: node(&left, &right),
    };
    let binding = RangeBinding {
        store_id: (4, 17),
        attachment: b"snapshot attachment",
        sequence: 32,
        object,
        epoch: EPOCH,
        offset: CHUNK as u64,
        length: CHUNK as u32,
    };
    let writer_digest = commitment.descriptor_digest(&binding).unwrap();
    let expected = ExpectedRange::authenticate(binding, commitment, &writer_digest).unwrap();
    for wrong in [
        RangeBinding {
            store_id: (4, 18),
            ..binding
        },
        RangeBinding {
            attachment: b"another attachment",
            ..binding
        },
        RangeBinding {
            sequence: 33,
            ..binding
        },
        RangeBinding {
            object: ObjectBinding {
                object: b"another object",
                ..object
            },
            ..binding
        },
        RangeBinding {
            object: ObjectBinding {
                generation: GENERATION + 1,
                ..object
            },
            ..binding
        },
        RangeBinding {
            epoch: EPOCH + 1,
            ..binding
        },
        RangeBinding {
            offset: 0,
            ..binding
        },
        RangeBinding {
            length: CHUNK as u32 - 1,
            ..binding
        },
    ] {
        assert!(matches!(
            ExpectedRange::authenticate(wrong, commitment, &writer_digest),
            Err(KeyFailure::Denied)
        ));
    }

    let mut attempts = Attempts::default();
    let proof = [leftmost, right];
    let (value, opened_policy) = open_range(
        &expected,
        &key,
        &policy,
        headers,
        chunks[1],
        &proof,
        &mut attempts,
    )
    .unwrap()
    .into_custody();
    assert_eq!(value.as_slice(), &plain[CHUNK..2 * CHUNK]);
    assert_eq!(value.capacity(), CHUNK);
    assert_eq!(opened_policy, policy);
    let final_range = RangeBinding {
        offset: 2 * CHUNK as u64,
        length: 29,
        ..binding
    };
    let final_digest = commitment.descriptor_digest(&final_range).unwrap();
    let final_range = ExpectedRange::authenticate(final_range, commitment, &final_digest).unwrap();
    assert_eq!(
        open_range(
            &final_range,
            &key,
            &policy,
            headers,
            chunks[2],
            &[left],
            &mut attempts
        )
        .unwrap()
        .into_custody()
        .0
        .as_slice(),
        &plain[2 * CHUNK..]
    );

    let extra = [leftmost, right, right];
    let substituted = [middle, right];
    let mut malformed_header = headers.to_vec();
    *malformed_header.last_mut().unwrap() ^= 1;
    for (headers, chunk, proof) in [
        (&headers[..headers.len() - 1], chunks[1], proof.as_slice()),
        (malformed_header.as_slice(), chunks[1], proof.as_slice()),
        (headers, chunks[0], proof.as_slice()),
        (headers, &chunks[1][..CHUNK + 15], proof.as_slice()),
        (headers, chunks[1], &proof[..1]),
        (headers, chunks[1], extra.as_slice()),
        (headers, chunks[1], substituted.as_slice()),
    ] {
        assert!(
            open_range(
                &expected,
                &key,
                &policy,
                headers,
                chunk,
                proof,
                &mut attempts
            )
            .is_err()
        );
    }
    assert_eq!(attempts.0[&commitment.header], 0);

    // A trusted writer can commit bad ciphertext. Its inclusion proof passes,
    // so the generation is charged even though payload authentication fails.
    let mut bad = chunks[1].to_vec();
    *bad.last_mut().unwrap() ^= 1;
    let bad_commitment = RangeCommitment {
        payload_root: node(&node(&leftmost, &leaf(1, &bad)), &right),
        ..commitment
    };
    let bad_digest = bad_commitment.descriptor_digest(&binding).unwrap();
    let bad_range = ExpectedRange::authenticate(binding, bad_commitment, &bad_digest).unwrap();
    assert!(matches!(
        open_range(
            &bad_range,
            &key,
            &policy,
            headers,
            &bad,
            &proof,
            &mut attempts
        ),
        Err(KeyFailure::Tampered)
    ));
    assert_eq!(attempts.0[&commitment.header], 1);
    attempts.0.insert(commitment.header, MAX_OPEN_FAILURES);
    assert!(matches!(
        open_range(
            &final_range,
            &key,
            &policy,
            headers,
            chunks[2],
            &[left],
            &mut attempts
        ),
        Err(KeyFailure::Denied)
    ));
    assert!(matches!(
        open_range(
            &bad_range,
            &key,
            &policy,
            headers,
            &bad,
            &proof,
            &mut attempts
        ),
        Err(KeyFailure::Denied)
    ));
}
