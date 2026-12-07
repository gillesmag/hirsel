use super::*;
use hirsel_core_ids::hex;
use ring::digest;
use std::collections::BTreeMap;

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
    let refused =
        |recipients: &[&Recipient], grant: &SealGrant<'_>| seal(grant, recipients, b"test").err();
    let stray = [local.recipient(), stranger.recipient()];
    assert_eq!(refused(&stray, &seal_grant), Some(KeyFailure::Denied));
    let twice = [local.recipient(), local.recipient()];
    assert_eq!(refused(&twice, &seal_grant), Some(KeyFailure::Denied));
    let malformed = Recipient::from_public_bytes(&[255; PUBLIC_KEY_LEN]).unwrap();
    let malformed_grant = SealGrant {
        recipients: &[malformed.id()],
        ..seal_grant
    };
    assert_eq!(
        refused(&[&malformed], &malformed_grant),
        Some(KeyFailure::Invalid)
    );

    let mut data = vec![0x21; 2 * CHUNK + 1];
    data[CHUNK..2 * CHUNK].fill(0x54);
    let sealed = seal(&seal_grant, &recipients, &data).unwrap();
    let (headers, payload) = sealed
        .packet
        .split_at(sealed.packet.len() - data.len() - 3 * 16);
    let chunks = payload.chunks(SEALED).collect::<Vec<_>>();
    let (root, proofs) = tree(&sealed.commitment.header, &chunks);
    assert_eq!(sealed.commitment.root, root);
    let open_grant = OpenGrant {
        binding: binding(&ceiling),
        epoch: EPOCH,
        writer: &sealed.commitment,
        requested_uses: &policy,
    };
    for key in [&local, &recovery] {
        assert_eq!(
            open_all(&open_grant, key, headers, &chunks, &proofs),
            Ok(data.clone())
        );
    }
    let opened = open_all(&open_grant, &stranger, headers, &chunks, &proofs);
    assert_eq!(opened, Err(KeyFailure::Denied));

    // A recipient can seal another object under the same fields. The writer's commitment
    // refuses its headers before the key is used.
    let replacement = seal(&seal_grant, &recipients, b"recipient can make this").unwrap();
    let replacement_headers = &replacement.packet[..replacement.packet.len() - 23 - 16];
    let refused = Opening::begin(&open_grant, &local, replacement_headers).err();
    assert_eq!(refused, Some(KeyFailure::Denied));

    // A writer can commit a bad MAC. The unwrap succeeds and the MAC refuses.
    let header = headers.len() - (10 + 2 * ENTRY + 48);
    let mut bad_mac = headers.to_vec();
    *bad_mac.last_mut().unwrap() ^= 1;
    let bad_writer = Commitment {
        recipient_header: hash(&[&bad_mac[header..]]),
        ..sealed.commitment
    };
    let bad_grant = OpenGrant {
        writer: &bad_writer,
        ..open_grant
    };
    assert_eq!(
        Opening::begin(&bad_grant, &local, &bad_mac).err(),
        Some(KeyFailure::Tampered)
    );

    // An empty object is one chunk holding only its tag.
    let empty = seal(&seal_grant, &recipients, b"").unwrap();
    let (empty_headers, tag) = empty.packet.split_at(empty.packet.len() - 16);
    let empty_grant = OpenGrant {
        writer: &empty.commitment,
        ..open_grant
    };
    let mut opening = Opening::begin(&empty_grant, &local, empty_headers).unwrap();
    assert_eq!(opening.chunk(0, &[], tag, &mut []), Ok(0));
    assert_eq!(
        empty.commitment.root,
        tree(&empty.commitment.header, &[tag]).0
    );
}
