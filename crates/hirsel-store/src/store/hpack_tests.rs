use super::*;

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

pub fn authenticators(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
    let [.., auth_at, tail_at] = sections(bytes);
    super::auth::authenticators(&bytes[auth_at..tail_at])
        .unwrap()
        .iter()
        .map(|entry| {
            let start = entry.bytes.as_ptr() as usize - bytes.as_ptr() as usize;
            start..start + entry.bytes.len()
        })
        .collect()
}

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

fn rows_of(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
    let [rows_at, fano_at, ..] = sections(bytes);
    (rows_at..fano_at)
        .step_by(ROW)
        .map(|at| at..at + ROW)
        .collect()
}

pub fn forge(bytes: &mut Vec<u8>, start: usize, forged: &[u8]) {
    let row = rows_of(bytes)
        .into_iter()
        .find(|row| Row::decode(&bytes[row.clone()]).offset == start as u64)
        .unwrap();
    bytes[start..start + forged.len()].copy_from_slice(forged);
    bytes[row.start + 56..row.end].copy_from_slice(&xxh3(forged).to_le_bytes());
    reseal_keeping_mac(bytes);
}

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

pub fn reseal_keeping_mac(bytes: &mut Vec<u8>) {
    let [.., auth_at, tail_at] = sections(bytes);
    let kept = bytes[auth_at..tail_at].to_vec();
    reseal(bytes, |_| Ok(kept));
}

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
fn local_pack_reopens_with_the_same_untrusted_format_refusal() {
    let key = Key::of(&[17; 32]);
    let mut head = *b"HIRSELPK\0\0\0\0\0\0\0\0\x04\0\0\0\0\0\0\0";
    for (word, refusal) in [
        (0u8, Refusal::UntrustedInvalidFormat { found: 0 }),
        (1, Refusal::UntrustedOlderFormat { found: 1 }),
        (3, Refusal::UntrustedNewerFormat { found: 3 }),
    ] {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        head[8] = word;
        file.write_all(&head).unwrap();
        let path = file.path();
        let checks = verified::tests::index_checks(path);
        for _ in 0..2 {
            assert_eq!(
                Pack::open(file.as_file(), path, &key).unwrap().err(),
                Some(refusal)
            );
        }
        assert_eq!(verified::tests::index_checks(path), checks + 1);
    }
}

#[test]
fn signed_file_reports_untrusted_format_words_from_the_header() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"HIRSELPK\x01\0\0\0\0\0\0\0\x05\0\0\0\0\0\0\0")
        .unwrap();
    let refusal = SignedFile::open(file, &[], 0, &[0; 32]).err().unwrap();
    assert_eq!(refusal.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        refusal.get_ref().unwrap().downcast_ref::<Refusal>(),
        Some(&Refusal::UntrustedOlderFormat { found: 1 })
    );
    assert_eq!(
        refusal.to_string(),
        "untrusted older .hpack format word 1 (expected 2)"
    );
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
            Pack::signed(bytes, &[verifier]).err(),
            Pack::signed_index(index, len, &[verifier]).err(),
        ]
    };
    assert_eq!(readers(canonical.clone()), [None, None]);

    for (case, origins) in [
        ("descending IDs", [LOCAL, [2; 32], [1; 32]]),
        ("duplicate IDs", [LOCAL, [1; 32], [1; 32]]),
        ("missing LOCAL", [[1; 32], [2; 32], [3; 32]]),
    ] {
        let mut bytes = canonical.clone();
        bytes[orig_at..orig_at + 96].copy_from_slice(origins.as_flattened());
        reseal(&mut bytes, |root| Seal::Signed(&cosigns).auth(root));
        assert_eq!(
            readers(bytes),
            [
                Some(Refusal::Integrity),
                Some(Refusal::UnrecognizedSignedIndex)
            ],
            "{case}"
        );
    }
}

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
    let [rows_at, ..] = sections(&bytes);
    let read = |bytes: &[u8], signers: &[Verifier<'_>]| Pack::signed(bytes.to_vec(), signers);
    let read_index = |bytes: &[u8], signers: &[Verifier<'_>]| {
        Pack::signed_index(bytes[rows_at..].to_vec(), bytes.len() as u64, signers)
    };
    assert!(read(&bytes, &both).is_ok(), "the co-signed pack verifies");
    assert!(read_index(&bytes, &both).is_ok());
    assert_eq!(read(&bytes, &both[..1]).err(), Some(Refusal::Integrity));
    assert_eq!(
        read_index(&bytes, &both[..1]).err(),
        Some(Refusal::Integrity)
    );
    for (head_word, refusal) in [
        ([1, 0, 0, 0], Refusal::UntrustedOlderFormat { found: 1 }),
        ([3, 0, 0, 0], Refusal::UntrustedNewerFormat { found: 3 }),
    ] {
        let mut foreign = bytes.clone();
        foreign[8..12].copy_from_slice(&head_word);
        reseal(&mut foreign, |root| Seal::Signed(&cosigns).auth(root));
        assert_eq!(read(&foreign, &both).err(), Some(refusal));
        assert_eq!(
            read_index(&foreign, &both).err(),
            Some(Refusal::UnrecognizedSignedIndex)
        );
    }
    let mut refused = Vec::new();
    for (at, range) in authenticators(&bytes).into_iter().enumerate() {
        let mut flipped = bytes.clone();
        flipped[range.start] ^= 1;
        refused.push((format!("signature {at} flipped"), flipped, &both[..]));
    }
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
        .filter(|(_, bytes, signers)| read(bytes, signers).is_ok())
        .map(|(case, ..)| case)
        .collect();
    assert!(accepted.is_empty(), "accepted: {accepted:?}");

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
        let pack = Pack::signed(bytes.to_vec(), &both).ok()?;
        Some(pack.entry(0)?.as_ref().to_vec())
    };
    assert_eq!(outcome(&verdict), Some(signed.clone()));
    let at = (verdict.windows(signed.len()))
        .position(|window| window == signed)
        .unwrap();
    verdict[at..at + signed.len()].copy_from_slice(&swapped);
    assert_eq!(outcome(&verdict), None, "a swapped outcome is served");
}
