use super::*;
use hirsel_core_ids::hex;
use ring::{digest, hmac};
use std::collections::BTreeMap;

#[path = "range_law.rs"]
mod range_law;

const CHUNK: usize = 65_536;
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

// A role-bound writer record authenticated under a host trust key which the
// recipient and packet writer do not get. No production record format implied.
struct Writer(hmac::Key);

impl Writer {
    fn new(secret: &[u8; 48]) -> Self {
        Self(hmac::Key::new(hmac::HMAC_SHA384, secret))
    }

    fn record(commitment: &Commitment) -> Vec<u8> {
        [
            b"vault writer at fixture-deployment/tenant/vault/object\0".as_slice(),
            &commitment.header,
            &commitment.recipient_header,
            &commitment.payload,
            &commitment.generation.to_be_bytes(),
            &commitment.epoch.to_be_bytes(),
        ]
        .concat()
    }

    fn attest(&self, commitment: &Commitment) -> hmac::Tag {
        hmac::sign(&self.0, &Self::record(commitment))
    }

    fn authorize<'a>(
        &self,
        commitment: &'a Commitment,
        tag: hmac::Tag,
    ) -> Result<&'a Commitment, KeyFailure> {
        hmac::verify(&self.0, &Self::record(commitment), tag.as_ref())
            .map_err(|_| KeyFailure::Denied)?;
        Ok(commitment)
    }
}

#[derive(Default)]
struct Attempts(BTreeMap<Digest, u16>);

struct Lease<'a>(&'a mut u16);

impl OpenAttempt for Lease<'_> {
    fn authenticated(self) -> Result<(), KeyFailure> {
        *self.0 -= 1;
        Ok(())
    }
}

impl OpenAttempts for Attempts {
    fn reserve(&mut self, generation: Digest, limit: u16) -> Result<impl OpenAttempt, KeyFailure> {
        let charged = self.0.entry(generation).or_default();
        if *charged >= limit {
            return Err(KeyFailure::Denied);
        }
        *charged += 1;
        Ok(Lease(charged))
    }
}

fn digest(text: &str) -> Digest {
    hex::decode(text).unwrap().try_into().unwrap()
}

fn hash(bytes: &[u8]) -> Digest {
    digest::digest(&digest::SHA384, bytes)
        .as_ref()
        .try_into()
        .unwrap()
}

fn id_order(keys: &[&Recipient]) -> Vec<RecipientId> {
    let mut ids = keys.iter().map(|key| key.id()).collect::<Vec<_>>();
    ids.sort_unstable();
    ids
}

#[test]
fn independent_envelope_fixture_opens_under_writer_authority() {
    let packet = include_bytes!("testdata/hse1-level5.bin");
    let key = Opener::from_seed(&Zeroizing::new(std::array::from_fn(|i| i as u8))).unwrap();
    let policy = SecretPolicy::parse("mac").unwrap();
    let commitment = Commitment {
        header: digest(
            "937cae964c170e93e1439639fe9cc11216c2dba04ff972e27973abbfb8418dc2d148b993c91a993850a40aa88414e160",
        ),
        recipient_header: digest(
            "8a3e00d2a810c462fbd5b4530b8f2b850d37ff9c284375903f734bd58188b82f5a60787ec5a4fa25c71ae2d514379bf9",
        ),
        payload: digest(
            "2a852be282fa1584e8eb4ab59febfbae617862b3d6b319fb67715b7203112b4be6f2a53c230fdc29aadb2fccad3257ac",
        ),
        generation: GENERATION,
        epoch: EPOCH,
    };
    let recipient = digest(
        "4cc7b11a4647925b5ab67d30ff6800ece14bcea7efc24f5bc901abed47ae20454e7107c81ff525f72ee0b697c1bf40d3",
    );
    let writer = Writer::new(&[1; 48]);
    let receipt = writer.attest(&commitment);
    let (value, opened_policy) = open(
        &OpenGrant {
            binding: binding(&policy),
            epoch: EPOCH,
            recipient,
            writer: writer.authorize(&commitment, receipt).unwrap(),
            requested_uses: &policy,
        },
        &key,
        packet,
        &mut Attempts::default(),
    )
    .unwrap()
    .into_custody();
    assert_eq!(value.as_slice(), b"fresh synthetic custody value");
    assert_eq!(opened_policy, policy);
}

#[test]
fn custody_binds_authority_and_authenticates_the_whole_object() {
    let local = Opener::from_seed(&Zeroizing::new([2; 64])).unwrap();
    let recovery = Opener::from_seed(&Zeroizing::new([3; 64])).unwrap();
    let stranger = Opener::from_seed(&Zeroizing::new([4; 64])).unwrap();
    let recipients = [local.recipient(), recovery.recipient()];
    let ids = id_order(&recipients);
    let ceiling = SecretPolicy::parse("mac kdf").unwrap();
    let policy = SecretPolicy::parse("mac").unwrap();
    let seal_grant = SealGrant {
        binding: binding(&ceiling),
        epoch: EPOCH,
        recipients: &ids,
    };
    assert!(matches!(
        seal(
            &seal_grant,
            &[local.recipient(), stranger.recipient()],
            b"test"
        ),
        Err(KeyFailure::Denied)
    ));
    assert!(matches!(
        seal(
            &seal_grant,
            &[local.recipient(), local.recipient()],
            b"test"
        ),
        Err(KeyFailure::Denied)
    ));
    let malformed = Recipient::from_public_bytes(&[255; PUBLIC_KEY_LEN]).unwrap();
    assert!(matches!(
        seal(
            &SealGrant {
                recipients: &[malformed.id()],
                ..seal_grant
            },
            &[&malformed],
            b"test"
        ),
        Err(KeyFailure::Invalid)
    ));

    let mut data = vec![0x21; 2 * CHUNK + 1];
    data[CHUNK..2 * CHUNK].fill(0x54);
    let sealed = seal(&seal_grant, &recipients, &data).unwrap();
    let replacement = seal(
        &seal_grant,
        &recipients,
        b"recipient can produce this ciphertext",
    )
    .unwrap();
    let writer = Writer::new(&[7; 48]);
    let stranger_writer = Writer::new(&[8; 48]);
    let trusted = writer
        .authorize(&sealed.commitment, writer.attest(&sealed.commitment))
        .unwrap();
    assert!(matches!(
        writer.authorize(
            &replacement.commitment,
            stranger_writer.attest(&replacement.commitment)
        ),
        Err(KeyFailure::Denied)
    ));
    let local_grant = OpenGrant {
        binding: binding(&ceiling),
        epoch: EPOCH,
        recipient: local.recipient().id(),
        writer: trusted,
        requested_uses: &policy,
    };
    let recovery_grant = OpenGrant {
        recipient: recovery.recipient().id(),
        ..local_grant
    };
    let mut attempts = Attempts::default();
    let opened = open(&local_grant, &local, &sealed.packet, &mut attempts)
        .unwrap()
        .into_custody();
    assert_eq!(opened.0.as_slice(), data);
    assert_eq!(opened.1, policy);
    assert_eq!(
        open(&recovery_grant, &recovery, &sealed.packet, &mut attempts)
            .unwrap()
            .into_custody()
            .0
            .as_slice(),
        data
    );
    assert!(matches!(
        open(&local_grant, &local, &replacement.packet, &mut attempts),
        Err(KeyFailure::Denied)
    ));
    assert!(open(&local_grant, &stranger, &sealed.packet, &mut attempts).is_err());

    for wrong in [
        ObjectBinding {
            purpose: Purpose::BucketGrant,
            ..binding(&ceiling)
        },
        ObjectBinding {
            generation: GENERATION + 1,
            ..binding(&ceiling)
        },
        ObjectBinding {
            object: b"another-object",
            ..binding(&ceiling)
        },
        ObjectBinding {
            tenant: b"another-tenant",
            ..binding(&ceiling)
        },
    ] {
        let wrong_grant = OpenGrant {
            binding: wrong,
            ..local_grant
        };
        assert!(open(&wrong_grant, &local, &sealed.packet, &mut attempts).is_err());
    }
    let wrong_epoch = OpenGrant {
        epoch: EPOCH - 1,
        ..local_grant
    };
    assert!(open(&wrong_epoch, &local, &sealed.packet, &mut attempts).is_err());
    let excessive = SecretPolicy::parse("wrap").unwrap();
    let wrong_uses = OpenGrant {
        requested_uses: &excessive,
        ..local_grant
    };
    assert!(open(&wrong_uses, &local, &sealed.packet, &mut attempts).is_err());

    // Fixed offsets for this fixture's opaque identifiers and use ceiling.
    let header = 5 + 16 + 18 + 6 + 5 + 6 + 1 + 8 + 4 + ceiling.text().len() + 32 + 4 + 8;
    let entries = header + 10;
    let mac = entries + 2 * ENTRY;
    let payload = mac + 48;
    let packet = &sealed.packet;
    for (offset, bad) in [
        (4, 1),
        (4, 255),
        (5, 255),
        (header - 12, 255),
        (header - 8, 255),
        (header + 9, 65),
        (entries + 51, 0),
        (entries + 55 + ENC_LEN, 47),
    ] {
        let mut changed = packet.clone();
        changed[offset] = bad;
        assert!(
            matches!(
                open(&local_grant, &local, &changed, &mut attempts),
                Err(KeyFailure::Tampered)
            ),
            "offset {offset}"
        );
    }
    let mut reordered = packet.clone();
    reordered[entries..mac].rotate_left(ENTRY);
    assert!(matches!(
        open(&local_grant, &local, &reordered, &mut attempts),
        Err(KeyFailure::Tampered)
    ));
    let mut duplicate = packet.clone();
    duplicate.copy_within(entries..entries + 48, entries + ENTRY);
    assert!(matches!(
        open(&local_grant, &local, &duplicate, &mut attempts),
        Err(KeyFailure::Tampered)
    ));
    assert!(
        open(
            &local_grant,
            &local,
            &packet[..packet.len() - 1],
            &mut attempts
        )
        .is_err()
    );
    let mut trailing = packet.clone();
    trailing.push(0);
    assert!(open(&local_grant, &local, &trailing, &mut attempts).is_err());
    assert_eq!(attempts.0[&trusted.header], 0);

    // Authenticated writers can commit broken packets too. Exercise each inner
    // authentication layer under independently authorized exact commitments.
    let selected = if ids[0] == local.recipient().id() {
        entries
    } else {
        entries + ENTRY
    };
    let mut bad_enc = packet.clone();
    bad_enc[selected + 52] ^= 1;
    let mut bad_mac = packet.clone();
    bad_mac[mac] ^= 1;
    let mut reordered_chunks = packet.clone();
    reordered_chunks[payload..payload + 2 * (CHUNK + 16)].rotate_left(CHUNK + 16);
    let mut bad_final_tag = packet.clone();
    *bad_final_tag.last_mut().unwrap() ^= 1;
    for (index, bad_packet) in [bad_enc, bad_mac, reordered_chunks, bad_final_tag]
        .into_iter()
        .enumerate()
    {
        let receipt = Commitment {
            recipient_header: hash(&bad_packet[header..payload]),
            payload: hash(&bad_packet[payload..]),
            ..trusted.clone()
        };
        assert!(matches!(
            open(&local_grant, &local, &bad_packet, &mut attempts),
            Err(KeyFailure::Denied)
        ));
        let receipt = writer.authorize(&receipt, writer.attest(&receipt)).unwrap();
        let signed_bad = OpenGrant {
            writer: receipt,
            ..local_grant
        };
        assert!(matches!(
            open(&signed_bad, &local, &bad_packet, &mut attempts),
            Err(KeyFailure::Tampered)
        ));
        assert_eq!(usize::from(attempts.0[&trusted.header]), index + 1);
    }
    // Exhausted payload generation still refuses an authentic intact object.
    attempts.0.insert(trusted.header, MAX_OPEN_FAILURES);
    assert!(matches!(
        open(&recovery_grant, &recovery, packet, &mut attempts),
        Err(KeyFailure::Denied)
    ));

    let empty = seal(&seal_grant, &recipients, b"").unwrap();
    let empty_writer = writer
        .authorize(&empty.commitment, writer.attest(&empty.commitment))
        .unwrap();
    let empty_grant = OpenGrant {
        writer: empty_writer,
        ..local_grant
    };
    assert!(
        open(&empty_grant, &local, &empty.packet, &mut attempts)
            .unwrap()
            .into_custody()
            .0
            .is_empty()
    );
    assert!(
        open(
            &empty_grant,
            &local,
            &empty.packet[..empty.packet.len() - 16],
            &mut attempts
        )
        .is_err()
    );
    assert_ne!(sealed.commitment.header, empty.commitment.header);
}
