use super::*;
use hirsel_core_ids::hex;
use ring::digest;
use std::collections::BTreeMap;
use zeroize::Zeroizing;

#[path = "range_law.rs"]
mod range_law;

const CHUNK: usize = 65_536;
const SEALED: usize = CHUNK + 16;
const EPOCH: u64 = 13;
const GENERATION: u64 = 9;
const ENTRY: usize = 1672;

fn binding(policy: &SecretPolicy) -> ObjectBinding<'_> {
    ObjectBinding {
        deployment: b"fixture-deployment",
        tenant: b"tenant",
        namespace: b"vault",
        object: b"object",
        purpose: Purpose::VaultValue,
        generation: GENERATION,
        use_ceiling: policy,
    }
}

/// The fields of the oracle object (`wire_oracle.py` `chunked`).
fn chunk_binding(policy: &SecretPolicy) -> ObjectBinding<'_> {
    ObjectBinding {
        namespace: b"store",
        object: b"chunks",
        purpose: Purpose::BackupChunkSet,
        ..binding(policy)
    }
}

fn grant<'a>(policy: &'a SecretPolicy, writer: &'a Commitment) -> OpenGrant<'a> {
    OpenGrant {
        binding: chunk_binding(policy),
        epoch: EPOCH,
        writer,
        requested_uses: policy,
    }
}

fn store_restore() -> SecretPolicy {
    SecretPolicy::parse("store_restore").unwrap()
}

/// The key of the FIPS 203 seed `first, first + 1, …`.
fn seeded(first: u8) -> Opener {
    Opener::from_seed(&Zeroizing::new(std::array::from_fn(|i| first + i as u8))).unwrap()
}

/// 2 × 65,536 + 1 bytes, byte i being i mod `modulus`: the oracle's plaintexts A (251) and B (241).
fn counting(modulus: usize) -> Vec<u8> {
    (0..2 * CHUNK + 1).map(|i| (i % modulus) as u8).collect()
}

fn digest(text: &str) -> Digest {
    hex::decode(text).unwrap().try_into().unwrap()
}

fn hash(parts: &[&[u8]]) -> Digest {
    let mut hash = digest::Context::new(&digest::SHA384);
    parts.iter().for_each(|part| hash.update(part));
    hash.finish().as_ref().try_into().unwrap()
}

/// The payload tree over sealed chunks in RFC 6962's shape: its root, and each leaf's
/// proof, leaf side first.
fn tree(header: &Digest, chunks: &[&[u8]]) -> (Digest, Vec<Vec<Digest>>) {
    fn build(leaves: &[Digest]) -> (Digest, Vec<Vec<Digest>>) {
        if let [leaf] = leaves {
            return (*leaf, vec![Vec::new()]);
        }
        let split = 1 << (usize::BITS - 1 - (leaves.len() - 1).leading_zeros());
        let (left, mut proofs) = build(&leaves[..split]);
        let (right, right_proofs) = build(&leaves[split..]);
        proofs.iter_mut().for_each(|proof| proof.push(right));
        proofs.extend(right_proofs.into_iter().map(|mut proof| {
            proof.push(left);
            proof
        }));
        (hash(&[&[1], &left, &right]), proofs)
    }
    let leaves = chunks.iter().enumerate();
    build(
        &leaves
            .map(|(index, chunk)| hash(&[&[0], header, &(index as u64).to_be_bytes(), chunk]))
            .collect::<Vec<_>>(),
    )
}

/// The object of `wire_oracle.py` `chunked`: plaintext A sealed to the keys of seeds 00
/// and 40 with the draws 20 to 9f, and its commitments and proofs from the script's tree.
struct Oracle {
    headers: &'static [u8],
    chunks: Vec<&'static [u8]>,
    values: BTreeMap<&'static str, Vec<u8>>,
}

fn oracle() -> Oracle {
    let values: BTreeMap<_, _> = include_str!("testdata/hse1-chunks.txt")
        .lines()
        .map(|line| {
            let (name, value) = line.split_once(' ').unwrap();
            (name, hex::decode(value).unwrap())
        })
        .collect();
    let split = u32::from_be_bytes(values["headers"].as_slice().try_into().unwrap());
    let (headers, payload) = include_bytes!("testdata/hse1-chunks.bin").split_at(split as usize);
    Oracle {
        headers,
        chunks: payload.chunks(SEALED).collect(),
        values,
    }
}

impl Oracle {
    fn digest(&self, name: &str) -> Digest {
        self.values[name].as_slice().try_into().unwrap()
    }

    fn proof(&self, name: &str) -> Vec<Digest> {
        let digests = self.values[name].chunks_exact(48);
        digests.map(|digest| digest.try_into().unwrap()).collect()
    }

    fn commitment(&self) -> Commitment {
        Commitment {
            header: self.digest("header"),
            recipient_header: self.digest("recipients"),
            root: self.digest("root"),
        }
    }
}

fn open_all(
    grant: &OpenGrant<'_>,
    key: &Opener,
    headers: &[u8],
    chunks: &[&[u8]],
    proofs: &[Vec<Digest>],
) -> Result<Vec<u8>, KeyFailure> {
    let mut opening = Opening::begin(grant, key, headers)?;
    let (mut plain, mut out) = (Vec::new(), vec![0; CHUNK]);
    for (index, (chunk, proof)) in chunks.iter().zip(proofs).enumerate() {
        let len = opening.chunk(index as u64, proof, chunk, &mut out)?;
        plain.extend_from_slice(&out[..len]);
    }
    Ok(plain)
}

#[test]
fn independent_envelope_fixture_opens_as_one_chunk() {
    let packet = include_bytes!("testdata/hse1-level5.bin");
    let policy = SecretPolicy::parse("mac").unwrap();
    // A one-chunk object's root is its one leaf (wire_oracle.py `fixture`).
    let writer = Commitment {
        header: digest(
            "937cae964c170e93e1439639fe9cc11216c2dba04ff972e27973abbfb8418dc2d148b993c91a993850a40aa88414e160",
        ),
        recipient_header: digest(
            "8a3e00d2a810c462fbd5b4530b8f2b850d37ff9c284375903f734bd58188b82f5a60787ec5a4fa25c71ae2d514379bf9",
        ),
        root: digest(
            "81f0fb6c33975d27b7067e101bc4328d610ca7bb148a26ffc13e07b42426295e1cdb39e87c89396c35a149dacf67eea4",
        ),
    };
    let value = b"fresh synthetic custody value";
    let (headers, chunk) = packet.split_at(packet.len() - value.len() - 16);
    let grant = OpenGrant {
        binding: binding(&policy),
        epoch: EPOCH,
        writer: &writer,
        requested_uses: &policy,
    };
    let mut opening = Opening::begin(&grant, &seeded(0), headers).unwrap();
    let mut out = [0; 29];
    assert_eq!(opening.chunk(0, &[], chunk, &mut out), Ok(value.len()));
    assert_eq!(&out, value);
}

#[test]
fn opening_refuses_from_public_bytes_before_the_key() {
    let o = oracle();
    let policy = store_restore();
    let writer = o.commitment();
    let (key, stranger) = (seeded(0), seeded(128));
    let base = grant(&policy, &writer);
    let wrap = SecretPolicy::parse("wrap").unwrap();
    let long = [7; 256];
    let moved_header = Commitment {
        header: writer.root,
        ..writer
    };
    let moved_recipients = Commitment {
        recipient_header: writer.root,
        ..writer
    };
    let with = |binding| OpenGrant { binding, ..base };
    let trailing = [o.headers, &[0]].concat();
    let cases = [
        (
            OpenGrant {
                requested_uses: &wrap,
                ..base
            },
            &key,
            o.headers,
            KeyFailure::Denied,
        ),
        (
            with(ObjectBinding {
                object: &long,
                ..base.binding
            }),
            &key,
            o.headers,
            KeyFailure::Invalid,
        ),
        (
            with(ObjectBinding {
                purpose: Purpose::Checkpoint,
                ..base.binding
            }),
            &key,
            o.headers,
            KeyFailure::Denied,
        ),
        (
            with(ObjectBinding {
                generation: GENERATION + 1,
                ..base.binding
            }),
            &key,
            o.headers,
            KeyFailure::Denied,
        ),
        (
            with(ObjectBinding {
                tenant: b"another-tenant",
                ..base.binding
            }),
            &key,
            o.headers,
            KeyFailure::Denied,
        ),
        (
            OpenGrant {
                epoch: EPOCH + 1,
                ..base
            },
            &key,
            o.headers,
            KeyFailure::Denied,
        ),
        (
            OpenGrant {
                writer: &moved_header,
                ..base
            },
            &key,
            o.headers,
            KeyFailure::Denied,
        ),
        (
            OpenGrant {
                writer: &moved_recipients,
                ..base
            },
            &key,
            o.headers,
            KeyFailure::Denied,
        ),
        (base, &stranger, o.headers, KeyFailure::Denied),
        (
            base,
            &key,
            &o.headers[..o.headers.len() - 1],
            KeyFailure::Denied,
        ),
        (base, &key, trailing.as_slice(), KeyFailure::Denied),
    ];
    for (case, (grant, key, headers, expected)) in cases.into_iter().enumerate() {
        let refused = Opening::begin(&grant, key, headers).err();
        assert_eq!(refused, Some(expected), "begin case {case}");
    }

    // The second recipient opens the object. No refusal below uses its key, so none ends
    // the opening.
    let mut opening = Opening::begin(&base, &seeded(64), o.headers).unwrap();
    let proof = o.proof("proof1");
    let extra = [proof.as_slice(), &proof[..1]].concat();
    let swapped = [proof[1], proof[0]];
    let mut out = vec![0; CHUNK];
    for (case, (index, proof, chunk, room, expected)) in [
        (3, proof.as_slice(), o.chunks[1], CHUNK, KeyFailure::Invalid),
        (
            u64::MAX,
            proof.as_slice(),
            o.chunks[1],
            CHUNK,
            KeyFailure::Invalid,
        ),
        (
            1,
            proof.as_slice(),
            o.chunks[1],
            CHUNK - 1,
            KeyFailure::Invalid,
        ),
        (
            1,
            proof.as_slice(),
            &o.chunks[1][..SEALED - 1],
            CHUNK,
            KeyFailure::Denied,
        ),
        (1, proof.as_slice(), o.chunks[2], CHUNK, KeyFailure::Denied),
        (0, proof.as_slice(), o.chunks[0], CHUNK, KeyFailure::Denied),
        (1, &proof[..1], o.chunks[1], CHUNK, KeyFailure::Denied),
        (1, extra.as_slice(), o.chunks[1], CHUNK, KeyFailure::Denied),
        (
            1,
            swapped.as_slice(),
            o.chunks[1],
            CHUNK,
            KeyFailure::Denied,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let refused = opening.chunk(index, proof, chunk, &mut out[..room]);
        assert_eq!(refused, Err(expected), "chunk case {case}");
    }
    assert_eq!(opening.chunk(1, &proof, o.chunks[1], &mut out), Ok(CHUNK));
    assert_eq!(out, counting(251)[CHUNK..2 * CHUNK]);
}

/// An object sealed chunk by chunk under draws that start at `first`, with the test's own
/// commitment and proofs.
struct Object {
    headers: Vec<u8>,
    chunks: Vec<Vec<u8>>,
    writer: Commitment,
    proofs: Vec<Vec<Digest>>,
}

fn seal_all(
    grant: &SealGrant<'_>,
    recipients: &[&Recipient],
    plain: &[u8],
    first: u8,
) -> Result<Object, KeyFailure> {
    let mut draw = first;
    let mut encaps = || {
        draw = draw.wrapping_add(1);
        [draw; 32]
    };
    let draws = Draws {
        nonce: [first; 32],
        dek: Zeroizing::new([!first; 32]),
        encaps: &mut encaps,
    };
    let mut headers = Vec::new();
    let mut sealer = Sealer::begin(grant, recipients, plain.len() as u64, draws, &mut headers)?;
    let mut chunks = Vec::new();
    for part in plain
        .chunks(CHUNK)
        .chain(plain.is_empty().then_some(&[][..]))
    {
        let (mut chunk, mut tag) = (part.to_vec(), [0; 16]);
        sealer.chunk(&mut chunk, &mut tag)?;
        chunk.extend_from_slice(&tag);
        chunks.push(chunk);
    }
    let h = headers.len() - (10 + recipients.len() * ENTRY + 48);
    let header = hash(&[b"hirsel sealed header v1", &headers[..h]]);
    let (root, proofs) = tree(
        &header,
        &chunks.iter().map(Vec::as_slice).collect::<Vec<_>>(),
    );
    let writer = Commitment {
        header,
        recipient_header: hash(&[&headers[h..]]),
        root,
    };
    Ok(Object {
        headers,
        chunks,
        writer,
        proofs,
    })
}

/// E1. Bug: the chunked seal numbers or flags a chunk differently from the wire (an index
/// off by one, the final flag on another chunk, a full-size last chunk) or draws the
/// encapsulation randomness out of id order. The oracle sealed the same plaintext to the
/// same two keys with the same draws.
#[test]
fn chunked_seal_is_the_wire() {
    let o = oracle();
    let policy = store_restore();
    let keys = [seeded(64), seeded(0)];
    let mut ids = keys.each_ref().map(|key| key.recipient().id());
    ids.sort_unstable();
    let grant = SealGrant {
        binding: chunk_binding(&policy),
        epoch: EPOCH,
        recipients: &ids,
    };
    let tape = (32..160).collect::<Vec<u8>>();
    let mut encaps = tape[64..]
        .chunks_exact(32)
        .map(|draw| draw.try_into().unwrap());
    let mut next = || encaps.next().unwrap();
    let draws = Draws {
        nonce: tape[..32].try_into().unwrap(),
        dek: Zeroizing::new(tape[32..64].try_into().unwrap()),
        encaps: &mut next,
    };
    let plain = counting(251);
    let recipients = keys.each_ref().map(|key| key.recipient());
    let mut headers = Vec::new();
    let mut sealer =
        Sealer::begin(&grant, &recipients, plain.len() as u64, draws, &mut headers).unwrap();
    assert_eq!(headers, o.headers);
    let mut tag = [0; 16];
    let mut short = plain[..CHUNK - 1].to_vec();
    assert_eq!(sealer.chunk(&mut short, &mut tag), Err(KeyFailure::Invalid));
    assert_eq!((short.as_slice(), tag), (&plain[..CHUNK - 1], [0; 16]));
    for (index, part) in plain.chunks(CHUNK).enumerate() {
        let mut chunk = part.to_vec();
        assert_eq!(sealer.chunk(&mut chunk, &mut tag), Ok(()));
        chunk.extend_from_slice(&tag);
        assert_eq!(chunk, o.chunks[index], "chunk {index}");
    }
    assert_eq!(sealer.chunk(&mut [], &mut tag), Err(KeyFailure::Invalid));
}

#[test]
fn custody_binds_authority_and_authenticates_the_whole_object() {
    let local = Opener::from_seed(&Zeroizing::new([2; 64])).unwrap();
    let recovery = Opener::from_seed(&Zeroizing::new([3; 64])).unwrap();
    let stranger = Opener::from_seed(&Zeroizing::new([4; 64])).unwrap();
    let recipients = [local.recipient(), recovery.recipient()];
    let mut ids = recipients.map(|key| key.id());
    ids.sort_unstable();
    let ceiling = SecretPolicy::parse("mac kdf").unwrap();
    let policy = SecretPolicy::parse("mac").unwrap();
    let seal_grant = SealGrant {
        binding: binding(&ceiling),
        epoch: EPOCH,
        recipients: &ids,
    };

    // A refusal appends nothing.
    let refused = |grant: &SealGrant<'_>, recipients: &[&Recipient], len: u64| {
        let mut encaps = || [0; 32];
        let draws = Draws {
            nonce: [0; 32],
            dek: Zeroizing::new([0; 32]),
            encaps: &mut encaps,
        };
        let mut headers = b"kept".to_vec();
        let refused = Sealer::begin(grant, recipients, len, draws, &mut headers).err();
        assert_eq!(headers, b"kept");
        refused
    };
    let long = [7; 256];
    let long_grant = SealGrant {
        binding: ObjectBinding {
            object: &long,
            ..seal_grant.binding
        },
        ..seal_grant
    };
    let malformed = Recipient::from_public_bytes(&[255; PUBLIC_KEY_LEN]).unwrap();
    let malformed_grant = SealGrant {
        recipients: &[malformed.id()],
        ..seal_grant
    };
    let limit = 64 * 1024 * 1024;
    for (case, (grant, recipients, len, expected)) in [
        (
            &seal_grant,
            &[local.recipient(), stranger.recipient()][..],
            4,
            KeyFailure::Denied,
        ),
        (
            &seal_grant,
            &[local.recipient(), local.recipient()],
            4,
            KeyFailure::Invalid,
        ),
        (&seal_grant, &[], 4, KeyFailure::Invalid),
        (&seal_grant, &recipients, limit + 1, KeyFailure::Invalid),
        (&long_grant, &recipients, 4, KeyFailure::Invalid),
        (&malformed_grant, &[&malformed], 4, KeyFailure::Invalid),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            refused(grant, recipients, len),
            Some(expected),
            "seal case {case}"
        );
    }

    let mut data = vec![0x21; 2 * CHUNK + 1];
    data[CHUNK..2 * CHUNK].fill(0x54);
    let object = seal_all(&seal_grant, &recipients, &data, 1).unwrap();
    let chunks = object.chunks.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let open_grant = OpenGrant {
        binding: binding(&ceiling),
        epoch: EPOCH,
        writer: &object.writer,
        requested_uses: &policy,
    };
    for key in [&local, &recovery] {
        let opened = open_all(&open_grant, key, &object.headers, &chunks, &object.proofs);
        assert_eq!(opened, Ok(data.clone()));
    }
    let opened = open_all(
        &open_grant,
        &stranger,
        &object.headers,
        &chunks,
        &object.proofs,
    );
    assert_eq!(opened, Err(KeyFailure::Denied));

    // A recipient can seal another object under the same fields. The writer's commitment
    // refuses its headers before the key is used.
    let replacement = seal_all(&seal_grant, &recipients, b"recipient can make this", 2).unwrap();
    let refused = Opening::begin(&open_grant, &local, &replacement.headers).err();
    assert_eq!(refused, Some(KeyFailure::Denied));

    // A writer can commit a bad MAC. The unwrap succeeds and the MAC refuses.
    let header = object.headers.len() - (10 + 2 * ENTRY + 48);
    let mut bad_mac = object.headers.clone();
    *bad_mac.last_mut().unwrap() ^= 1;
    let bad_writer = Commitment {
        recipient_header: hash(&[&bad_mac[header..]]),
        ..object.writer
    };
    let bad_grant = OpenGrant {
        writer: &bad_writer,
        ..open_grant
    };
    let refused = Opening::begin(&bad_grant, &local, &bad_mac).err();
    assert_eq!(refused, Some(KeyFailure::Tampered));

    // An empty object is one chunk holding only its tag.
    let empty = seal_all(&seal_grant, &recipients, b"", 3).unwrap();
    assert_eq!(empty.chunks, [Vec::from(&empty.chunks[0][..16])]);
    let empty_grant = OpenGrant {
        writer: &empty.writer,
        ..open_grant
    };
    let mut opening = Opening::begin(&empty_grant, &local, &empty.headers).unwrap();
    assert_eq!(opening.chunk(0, &[], &empty.chunks[0], &mut []), Ok(0));
}
