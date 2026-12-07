use super::*;

/// Where the index sections of the pack `bytes` start: `ROWS`, `FANO`,
/// `ORIG`, `AUTH` and `TAIL`.
fn sections(bytes: &[u8]) -> [usize; 5] {
    let tail_at = bytes.len() - TAIL;
    let tail = &bytes[tail_at..];
    let rows_at = u64::from_le_bytes(tail[..8].try_into().unwrap()) as usize;
    let rows = u32::from_le_bytes(tail[8..12].try_into().unwrap()) as usize;
    let origins = u32::from_le_bytes(tail[12..16].try_into().unwrap()) as usize;
    let bits = u32::from_le_bytes(tail[16..20].try_into().unwrap());
    let fano_at = rows_at + rows * ROW;
    let orig_at = fano_at + (4 << bits);
    let signed = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) == SIGNED_SECTIONS;
    let auth_at = orig_at + origins * 32 + if signed { rows * 32 } else { 0 };
    [rows_at, fano_at, orig_at, auth_at, tail_at]
}

/// The range of each authenticator in the pack `bytes`, in `AUTH` order.
pub fn authenticators(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
    let [.., auth_at, tail_at] = sections(bytes);
    super::authenticators(&bytes[auth_at..tail_at])
        .unwrap()
        .iter()
        .map(|entry| {
            let start = entry.bytes.as_ptr() as usize - bytes.as_ptr() as usize;
            start..start + entry.bytes.len()
        })
        .collect()
}

/// Each record boundary of the pack `bytes`: the head's end, each
/// payload's start and end, each row's start, each section's start, each
/// authenticator's, the tail's fields and the end.
pub fn boundaries(bytes: &[u8]) -> Vec<usize> {
    let [rows_at, fano_at, orig_at, auth_at, tail_at] = sections(bytes);
    let mut cuts = vec![0, HEAD, fano_at, orig_at, auth_at, tail_at, bytes.len()];
    for entry in authenticators(bytes) {
        cuts.extend([entry.start - AUTH_ENTRY, entry.start, entry.end]);
    }
    for at in (rows_at..fano_at).step_by(ROW) {
        let row = Row::decode(&bytes[at..at + ROW]);
        cuts.extend([
            at,
            row.offset as usize,
            (row.offset + u64::from(row.stored)) as usize,
        ]);
    }
    cuts.extend([TAIL_FIELDS, TAIL_CHECK, TAIL - 8].map(|at| tail_at + at));
    cuts.sort_unstable();
    cuts.dedup();
    cuts
}

/// The range of every row of the pack `bytes`.
fn rows_of(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
    let [rows_at, fano_at, ..] = sections(bytes);
    (rows_at..fano_at)
        .step_by(ROW)
        .map(|at| at..at + ROW)
        .collect()
}

/// Replace the payload at `start` of the pack `bytes` with `forged`, of
/// its length, and recompute everything but the Mac: its row's check,
/// the root and the pack's check. What someone without the store key
/// can forge.
pub fn forge(bytes: &mut Vec<u8>, start: usize, forged: &[u8]) {
    let row = rows_of(bytes)
        .into_iter()
        .find(|row| Row::decode(&bytes[row.clone()]).offset == start as u64)
        .unwrap();
    bytes[start..start + forged.len()].copy_from_slice(forged);
    bytes[row.start + 56..row.end].copy_from_slice(&xxh3(forged).to_le_bytes());
    reseal_keeping_mac(bytes);
}

/// Give the row of the entry `name` of `origin` in the pack `bytes` the
/// check `check` and seal the pack again under `key`: a pack whose index
/// vouches for bytes its payload no longer holds.
pub(crate) fn stale(
    bytes: &mut Vec<u8>,
    key: &Key,
    (kind, name): (u8, [u8; 32]),
    origin: [u8; 32],
    check: u64,
) {
    let [_, _, orig_at, ..] = sections(bytes);
    let row = rows_of(bytes)
        .into_iter()
        .find(|range| {
            let row = Row::decode(&bytes[range.clone()]);
            let at = orig_at + 32 * usize::from(row.origin);
            row.kind == kind && row.name == name && bytes[at..at + 32] == origin
        })
        .unwrap();
    bytes[row.start + 56..row.end].copy_from_slice(&check.to_le_bytes());
    reseal(bytes, |root| Seal::Mac(key).auth(root));
}

/// Recompute the root and the check of the pack `bytes`, keeping its
/// authenticators.
pub fn reseal_keeping_mac(bytes: &mut Vec<u8>) {
    let [.., auth_at, tail_at] = sections(bytes);
    let kept = bytes[auth_at..tail_at].to_vec();
    reseal(bytes, |_| Ok(kept));
}

/// Seal the pack `bytes` again with the `AUTH` section `auth` gives over
/// its recomputed root.
fn reseal(bytes: &mut Vec<u8>, auth: impl FnOnce(&[u8; 32]) -> io::Result<Vec<u8>>) {
    let [rows_at, .., auth_at, tail_at] = sections(bytes);
    let mut tail = bytes[tail_at..].to_vec();
    let head = bytes[..HEAD].to_vec();
    let index = bytes[rows_at..auth_at].to_vec();
    let auth = seal_tail(&head, &index, &mut tail, auth).unwrap();
    bytes.truncate(auth_at);
    bytes.extend_from_slice(&auth);
    bytes.extend_from_slice(&tail);
}

#[test]
fn depot_readers_refuse_noncanonical_origin_ids() {
    use hirsel_core_net::key_wrap;

    let key = key_wrap::ed25519_generate();
    let public = key_wrap::ed25519_public(&key).unwrap();
    let verifier = Verifier::Ed25519(&public);
    let sign = |message: &[u8]| {
        key_wrap::sign(
            key_wrap::SignAlg::Ed25519,
            &key,
            message,
            key_wrap::SigningRandom::Host,
            None,
        )
        .map_err(|error| io::Error::other(format!("{error:?}")))
    };
    let cosigns = [Cosign {
        key: verifier,
        sign: &sign,
    }];
    let origins = [LOCAL, [1; 32], [2; 32]];
    let puts = origins
        .into_iter()
        .map(|origin| Put {
            kind: 4,
            name: [3; 32],
            origin,
            revision: None,
            bytes: b"payload".as_slice(),
        })
        .collect();
    let mut canonical = Vec::new();
    write_sealed(&mut canonical, Seal::Signed(&cosigns), puts).unwrap();
    let [rows_at, _, orig_at, ..] = sections(&canonical);
    let readers = |bytes: Vec<u8>| {
        let index = bytes[rows_at..].to_vec();
        let len = bytes.len() as u64;
        [
            Pack::signed(bytes, &[verifier]).is_some(),
            Pack::signed_index(index, len, &[verifier]).is_some(),
        ]
    };
    assert_eq!(readers(canonical.clone()), [true, true]);

    for (case, origins) in [
        ("descending IDs", [LOCAL, [2; 32], [1; 32]]),
        ("duplicate IDs", [LOCAL, [1; 32], [1; 32]]),
        ("missing LOCAL", [[1; 32], [2; 32], [3; 32]]),
    ] {
        let mut bytes = canonical.clone();
        bytes[orig_at..orig_at + 96].copy_from_slice(origins.as_flattened());
        reseal(&mut bytes, |root| Seal::Signed(&cosigns).auth(root));
        assert_eq!(readers(bytes), [false, false], "accepted {case}");
    }
}

/// A depot pack co-signed by two Ed25519 keys verifies for a reader that
/// requires exactly those two keys, and is refused when either signature
/// has a flipped bit, when the reader requires only one of the keys, when
/// its head names format 1 (signed again over the new root), and when it
/// also carries an ML-DSA-87 entry, a tag no reader checks before G-23.
/// Oracle: plan §2.1 (every signature verifies; FORMAT 1 and the reserved
/// tag are refused).
#[test]
fn a_cosigned_pack_verifies_and_a_bad_signature_format_tag_or_outcome_refuses_it() {
    use hirsel_core_net::key_wrap;
    type Sign = Box<dyn Fn(&[u8]) -> io::Result<Vec<u8>>>;
    let keys: Vec<Vec<u8>> = (0..2).map(|_| key_wrap::ed25519_generate()).collect();
    let publics: Vec<[u8; 32]> = (keys.iter())
        .map(|key| key_wrap::ed25519_public(key).unwrap())
        .collect();
    let signs: Vec<Sign> = (keys.iter().cloned())
        .map(|key| -> Sign {
            Box::new(move |message: &[u8]| {
                let (alg, random) = (key_wrap::SignAlg::Ed25519, key_wrap::SigningRandom::Host);
                key_wrap::sign(alg, &key, message, random, None)
                    .map_err(|error| io::Error::other(format!("{error:?}")))
            })
        })
        .collect();
    let both = [
        Verifier::Ed25519(&publics[0]),
        Verifier::Ed25519(&publics[1]),
    ];
    let cosigns: Vec<Cosign<'_>> = (both.iter().zip(&signs))
        .map(|(&key, sign)| Cosign { key, sign: &**sign })
        .collect();
    let mut bytes = Vec::new();
    let put = Put {
        kind: 4,
        name: [1; 32],
        origin: LOCAL,
        revision: None,
        bytes: b"payload".as_slice(),
    };
    write_sealed(&mut bytes, Seal::Signed(&cosigns), vec![put]).unwrap();
    let verifies =
        |bytes: &[u8], signers: &[Verifier<'_>]| Pack::signed(bytes.to_vec(), signers).is_some();
    assert!(verifies(&bytes, &both), "the co-signed pack verifies");
    let mut refused = Vec::new();
    for (at, range) in authenticators(&bytes).into_iter().enumerate() {
        let mut flipped = bytes.clone();
        flipped[range.start] ^= 1;
        refused.push((format!("signature {at} flipped"), flipped, &both[..]));
    }
    refused.push(("one key required".into(), bytes.clone(), &both[..1]));
    let mut format_1 = bytes.clone();
    format_1[8..12].copy_from_slice(&1u32.to_le_bytes());
    reseal(&mut format_1, |root| Seal::Signed(&cosigns).auth(root));
    refused.push(("format 1".into(), format_1, &both[..]));
    let mut reserved = bytes.clone();
    reseal(&mut reserved, |root| {
        let message = signed_message(root);
        let mut entries = (cosigns.iter())
            .map(|c| Ok((c.key.algorithm(), c.key.key_id(), (c.sign)(&message)?)))
            .collect::<io::Result<Vec<_>>>()?;
        entries.push((ML_DSA_87, [9; 32], vec![7; 4627]));
        auth_section(entries)
    });
    refused.push(("an ML-DSA-87 entry".into(), reserved, &both[..]));
    let accepted: Vec<_> = (refused.iter())
        .filter(|(_, bytes, signers)| verifies(bytes, signers))
        .map(|(case, ..)| case)
        .collect();
    assert!(accepted.is_empty(), "accepted: {accepted:?}");

    // A verdict's outcome travels inside the signed pack: a depot that
    // swaps one outcome's bytes for another's, length kept, is caught by
    // the signed entry hash.
    let signed = b"outcome: pass".to_vec();
    let swapped = b"outcome: fail".to_vec();
    assert_eq!(signed.len(), swapped.len());
    let mut verdict = Vec::new();
    let put = Put {
        kind: crate::store::kind::RECORD,
        name: [3; 32],
        origin: LOCAL,
        revision: None,
        bytes: signed.as_slice(),
    };
    write_sealed(&mut verdict, Seal::Signed(&cosigns), vec![put]).unwrap();
    let outcome = |bytes: &[u8]| {
        let pack = Pack::signed(bytes.to_vec(), &both)?;
        Some(pack.entry(0)?.as_ref().to_vec())
    };
    assert_eq!(outcome(&verdict), Some(signed.clone()));
    let at = (verdict.windows(signed.len()))
        .position(|window| window == signed)
        .unwrap();
    verdict[at..at + signed.len()].copy_from_slice(&swapped);
    assert_eq!(outcome(&verdict), None, "a swapped outcome is served");
}
