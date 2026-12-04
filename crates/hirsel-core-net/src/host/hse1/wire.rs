use super::{
    Commitment, DEK_LEN, Digest, ENC_LEN, MAX_RECIPIENTS, ObjectBinding, RecipientId, SUITE,
    WRAP_LEN,
};
use crate::{
    SecretPolicy,
    host_envelope::PrivateBytes,
    key_wrap::KeyFailure,
    packet_cipher::{PacketCipher, TAG_LEN},
    secret_aead::AeadAlg,
    secret_kdf::Wiped,
    tls_kdf::{self, TlsHash},
};
use ring::{digest, hmac};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub(super) const CHUNK: usize = 65_536;
const MAX_PAYLOAD: usize = CHUNK * 1024;
const MAX_POLICY: usize = 4096;
const MAX_HEADER: usize = 8192;
const MAX_ID: usize = 255;
const HEADER_TAIL: usize = 32 + 4 + 8;
const RECIPIENT_LEN: usize = 48 + 4 + ENC_LEN + 4 + WRAP_LEN;
const WRAP_LABEL: &[u8; 21] = b"hirsel sealed wrap v1";

pub(super) fn sha384(parts: &[&[u8]]) -> Digest {
    let mut hash = digest::Context::new(&digest::SHA384);
    for part in parts {
        hash.update(part);
    }
    hash.finish().as_ref().try_into().expect("SHA-384 width")
}

pub(super) fn header_digest(header: &[u8]) -> Digest {
    sha384(&[b"hirsel sealed header v1", header])
}

pub(super) fn commitment(
    header: Digest,
    authenticated_header: &[u8],
    payload: &[u8],
    generation: u64,
    epoch: u64,
) -> Commitment {
    Commitment {
        header,
        recipient_header: sha384(&[authenticated_header]),
        payload: sha384(&[payload]),
        generation,
        epoch,
    }
}

pub(super) fn write_vec(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

pub(super) fn header_prefix(binding: &ObjectBinding<'_>) -> Result<Vec<u8>, KeyFailure> {
    let mut out = b"HSE1".to_vec();
    out.push(SUITE);
    for value in [
        binding.deployment,
        binding.tenant,
        binding.namespace,
        binding.object,
    ] {
        if value.len() > MAX_ID {
            return Err(KeyFailure::Invalid);
        }
        write_vec(&mut out, value);
    }
    out.push(binding.purpose as u8);
    out.extend_from_slice(&binding.generation.to_be_bytes());
    let text = binding.use_ceiling.text();
    if text.len() > MAX_POLICY || out.len() + 4 + text.len() + HEADER_TAIL > MAX_HEADER {
        return Err(KeyFailure::Invalid);
    }
    let decoded = if text.is_empty() {
        Some(SecretPolicy::default())
    } else {
        SecretPolicy::parse(&text)
    };
    if decoded.as_ref() != Some(binding.use_ceiling) {
        return Err(KeyFailure::Invalid);
    }
    write_vec(&mut out, text.as_bytes());
    Ok(out)
}

pub(super) fn finish_header(out: &mut Vec<u8>, nonce: &[u8; 32], plan: ChunkPlan) {
    out.extend_from_slice(nonce);
    out.extend_from_slice(&(CHUNK as u32).to_be_bytes());
    out.extend_from_slice(&(plan.plain as u64).to_be_bytes());
}

pub(super) fn recipient_bytes(count: usize) -> usize {
    8 + 2 + count * RECIPIENT_LEN + 48
}

pub(super) fn wrap_binding(
    header: &Digest,
    kid: &RecipientId,
    epoch: u64,
) -> ([u8; 70], [u8; 104]) {
    let mut info = [0; 70];
    info[..21].copy_from_slice(WRAP_LABEL);
    info[21] = SUITE;
    info[22..].copy_from_slice(header);
    let mut aad = [0; 104];
    aad[..48].copy_from_slice(header);
    aad[48..96].copy_from_slice(kid);
    aad[96..].copy_from_slice(&epoch.to_be_bytes());
    (info, aad)
}

fn subkey<const N: usize>(dek: &[u8; DEK_LEN], header: &Digest, info: &[u8]) -> Zeroizing<[u8; N]> {
    let mut key = Zeroizing::new([0; N]);
    tls_kdf::hkdf(TlsHash::Sha384, header, dek, &[info], key.as_mut())
        .expect("fixed HSE1 HKDF output fits");
    key
}

pub(super) fn header_tag(dek: &[u8; DEK_LEN], header: &Digest, recipients: &[u8]) -> Digest {
    let key = subkey::<48>(dek, header, b"hirsel recipient header v1");
    let key = Wiped::new(hmac::Key::new(hmac::HMAC_SHA384, key.as_ref()));
    let mut mac = Wiped::new(hmac::Context::with_key(key.get()));
    mac.get_mut().update(header);
    mac.get_mut().update(recipients);
    mac.read()
        .sign()
        .as_ref()
        .try_into()
        .expect("HMAC-SHA384 width")
}

pub(super) fn valid_header_tag(
    dek: &[u8; DEK_LEN],
    header: &Digest,
    recipients: &[u8],
    tag: &Digest,
) -> bool {
    header_tag(dek, header, recipients).ct_eq(tag).into()
}

#[derive(Clone, Copy)]
pub(super) struct ChunkPlan {
    plain: usize,
    pub(super) count: usize,
}

impl ChunkPlan {
    pub(super) fn new(plain: usize) -> Option<Self> {
        (plain <= MAX_PAYLOAD).then(|| Self {
            plain,
            count: plain.div_ceil(CHUNK).max(1),
        })
    }

    pub(super) fn wire_len(self) -> usize {
        self.plain + self.count * TAG_LEN
    }

    pub(super) fn chunk_len(self, index: usize) -> Option<usize> {
        (index < self.count).then(|| (self.plain - index * CHUNK).min(CHUNK))
    }

    fn chunk(self, header: &Digest, index: usize, len: usize) -> ([u8; 12], [u8; 61]) {
        let number = (index as u64).to_be_bytes();
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&number);
        let mut aad = [0; 61];
        aad[..48].copy_from_slice(header);
        aad[48..56].copy_from_slice(&number);
        aad[56..60].copy_from_slice(&(len as u32).to_be_bytes());
        aad[60] = u8::from(index + 1 == self.count);
        (nonce, aad)
    }

    fn chunks(self, header: &Digest) -> impl Iterator<Item = (usize, [u8; 12], [u8; 61])> {
        (0..self.count).map(move |index| {
            let len = self.chunk_len(index).expect("index in payload");
            let (nonce, aad) = self.chunk(header, index, len);
            (len, nonce, aad)
        })
    }

    pub(super) fn decrypt_chunk(
        self,
        dek: &[u8; DEK_LEN],
        header: &Digest,
        index: usize,
        body: &[u8],
        tag: &[u8; TAG_LEN],
    ) -> Result<PrivateBytes, KeyFailure> {
        let mut work = PrivateBytes::new(Vec::new());
        work.try_reserve_exact(body.len())
            .map_err(|_| KeyFailure::Provider("HSE1 range memory"))?;
        work.extend_from_slice(body);
        let (nonce, aad) = self.chunk(header, index, body.len());
        Self::key(dek, header)
            .get()
            .open(nonce, &aad, &mut work, tag)
            .map_err(|_| KeyFailure::Tampered)?;
        Ok(work)
    }

    fn key(dek: &[u8; DEK_LEN], header: &Digest) -> Wiped<PacketCipher> {
        let key = subkey::<32>(dek, header, b"hirsel payload aes v1");
        Wiped::new(
            PacketCipher::new(AeadAlg::Aes256Gcm, key.as_ref()).expect("fixed AES key width"),
        )
    }

    pub(super) fn encrypt(
        self,
        dek: &[u8; DEK_LEN],
        header: &Digest,
        mut plain: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), KeyFailure> {
        let key = Self::key(dek, header);
        let mut work = PrivateBytes::new(Vec::new());
        work.try_reserve_exact(self.plain.min(CHUNK))
            .map_err(|_| KeyFailure::Provider("HSE1 seal memory"))?;
        for (len, nonce, aad) in self.chunks(header) {
            let (chunk, rest) = plain.split_at(len);
            work.clear();
            work.extend_from_slice(chunk);
            let tag = key
                .get()
                .seal(nonce, &aad, &mut work)
                .map_err(|_| KeyFailure::Provider("HSE1 payload seal"))?;
            out.extend_from_slice(&work);
            out.extend_from_slice(&tag);
            plain = rest;
        }
        Ok(())
    }

    pub(super) fn decrypt(
        self,
        dek: &[u8; DEK_LEN],
        header: &Digest,
        mut payload: &[u8],
    ) -> Result<PrivateBytes, KeyFailure> {
        let key = Self::key(dek, header);
        let mut plain = PrivateBytes::new(Vec::new());
        plain
            .try_reserve_exact(self.plain)
            .map_err(|_| KeyFailure::Provider("HSE1 open memory"))?;
        for (len, nonce, aad) in self.chunks(header) {
            let (chunk, rest) = payload.split_at(len + TAG_LEN);
            let (body, tag) = chunk.split_at(len);
            let offset = plain.len();
            plain.extend_from_slice(body);
            key.get()
                .open(
                    nonce,
                    &aad,
                    &mut plain[offset..],
                    tag.try_into().expect("tag width"),
                )
                .map_err(|_| KeyFailure::Tampered)?;
            payload = rest;
        }
        Ok(plain)
    }
}

pub(super) struct Parsed<'a> {
    pub plan: ChunkPlan,
    pub enc: &'a [u8; ENC_LEN],
    pub wrapped: &'a [u8; WRAP_LEN],
    pub recipients: &'a [u8],
    pub tag: &'a Digest,
    pub authenticated_header: &'a [u8],
    pub header: Digest,
}

impl<'a> Parsed<'a> {
    pub(super) fn read(
        packet: &'a [u8],
        binding: &ObjectBinding<'_>,
        epoch: u64,
        recipient: &RecipientId,
    ) -> Option<(Self, &'a [u8])> {
        // Match the canonical trusted prefix directly. Only nonce and length
        // come from the packet. Its identifiers and policy need no allocation.
        let prefix = header_prefix(binding).ok()?;
        let rest = packet.strip_prefix(prefix.as_slice())?;
        let (_, rest) = rest.split_first_chunk::<32>()?;
        let (chunk_size, rest) = rest.split_first_chunk::<4>()?;
        if *chunk_size != (CHUNK as u32).to_be_bytes() {
            return None;
        }
        let (plain, rest) = rest.split_first_chunk::<8>()?;
        let plan = ChunkPlan::new(usize::try_from(u64::from_be_bytes(*plain)).ok()?)?;
        let (seen_epoch, entries) = rest.split_first_chunk::<8>()?;
        if *seen_epoch != epoch.to_be_bytes() {
            return None;
        }
        let (count, mut entries) = entries.split_first_chunk::<2>()?;
        let count = usize::from(u16::from_be_bytes(*count));
        if !(1..=MAX_RECIPIENTS).contains(&count) || rest.len() < recipient_bytes(count) {
            return None;
        }
        let mut selected = None;
        let mut previous = None;
        for _ in 0..count {
            let (kid, after_id) = entries.split_first_chunk::<48>()?;
            if previous.is_some_and(|last| last >= kid) {
                return None;
            }
            let (enc, after_enc) = read_fixed_vec::<ENC_LEN>(after_id)?;
            let (wrapped, remaining) = read_fixed_vec::<WRAP_LEN>(after_enc)?;
            if kid == recipient {
                selected = Some((enc, wrapped));
            }
            previous = Some(kid);
            entries = remaining;
        }
        let (enc, wrapped) = selected?;
        let (tag, payload) = entries.split_first_chunk::<48>()?;
        let header = header_digest(&packet[..prefix.len() + HEADER_TAIL]);
        let recipients = &rest[..rest.len() - entries.len()];
        let authenticated_header = &rest[..rest.len() - payload.len()];
        Some((
            Self {
                plan,
                enc,
                wrapped,
                recipients,
                tag,
                authenticated_header,
                header,
            },
            payload,
        ))
    }
}

fn read_fixed_vec<const N: usize>(bytes: &[u8]) -> Option<(&[u8; N], &[u8])> {
    let rest = bytes.strip_prefix(&(N as u32).to_be_bytes())?;
    rest.split_first_chunk::<N>()
}
