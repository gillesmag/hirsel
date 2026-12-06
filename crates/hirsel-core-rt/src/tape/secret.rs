use super::{Args, Provider, Request, put_varint};

pub(super) fn inline_sink(op: u8) -> Option<Provider> {
    use hirsel_rt_host::provider::{
        MEDIA_AGREEMENT, MEDIA_SIGN_KEY, SCRAM_VERIFY, SECRET_KDF, SECRET_MAC,
    };
    Some(match op {
        SECRET_MAC => hirsel_rt_host::secret::MAC_PROVIDER,
        SECRET_KDF => hirsel_rt_host::secret::kdf::KDF_PROVIDER,
        MEDIA_AGREEMENT => hirsel_rt_host::secret::agreement::AGREEMENT_PROVIDER,
        hirsel_rt_host::provider::MEDIA_CAPTURE => hirsel_rt_host::secret::capture::PROVIDER,
        MEDIA_SIGN_KEY => hirsel_rt_host::secret::sign_generation::PROVIDER,
        hirsel_rt_host::provider::MEDIA_KEY_SHARE => hirsel_rt_host::secret::key_share::PROVIDER,
        SCRAM_VERIFY => hirsel_rt_host::scram::VERIFY_PROVIDER,
        _ => return None,
    })
}

/// # Safety
/// A media capture request pins its descriptor through delivery.
pub(super) unsafe fn designation_delivery(r: &Request) -> bool {
    use hirsel_rt_host::provider::{MEDIA_CAPTURE, MEDIA_KEY_SHARE, MEDIA_SIGN_KEY, SECRET_KDF};
    if r.operation == MEDIA_CAPTURE {
        // SAFETY: the descriptor is pinned and the tag identifies its layout.
        return unsafe { hirsel_rt_host::secret::capture::creates_child(r) };
    }
    matches!(r.operation, SECRET_KDF | MEDIA_SIGN_KEY | MEDIA_KEY_SHARE)
}

/// A key operation's canonical arguments: each Secret's origin and policy,
/// never its bytes, then the operation's public operands and the spare.
pub(super) unsafe fn key_args(r: &Request) -> Args {
    use hirsel_core_net::secret_aead::AeadNonce;
    use hirsel_rt_host::secret::key::KeyOp;
    // SAFETY: the key adapter pins its request for the issue.
    let key = unsafe { &*r.path.cast::<hirsel_rt_host::secret::key::KeyRequest<'_>>() };
    let mut head = vec![r.mode];
    let mut texts = Vec::new();
    let mut secret = |head: &mut Vec<u8>, s: &hirsel_rt_host::secret::Secret| {
        s.origin.put(head);
        texts.push(s.policy.text().into_bytes());
    };
    secret(&mut head, key.key);
    let mut aead_inputs = None;
    let operand: &[u8] = match &key.op {
        KeyOp::Wrap(s) => {
            secret(&mut head, s);
            &[]
        }
        KeyOp::Unwrap { blob, uses, .. } => {
            texts.push(uses.text().into_bytes());
            blob
        }
        KeyOp::Sign {
            alg, random, msg, ..
        } => {
            head.push(alg.case());
            put_varint(&mut head, *random);
            put_varint(&mut head, (r.buffer.capacity - r.buffer.len) as u64);
            msg
        }
        KeyOp::TlsServerVerify {
            alg, random, hash, ..
        } => {
            head.push(alg.case());
            put_varint(&mut head, *random);
            put_varint(&mut head, (r.buffer.capacity - r.buffer.len) as u64);
            hash
        }
        KeyOp::Public(alg) => {
            head.push(alg.case());
            put_varint(&mut head, (r.buffer.capacity - r.buffer.len) as u64);
            &[]
        }
        KeyOp::Aead {
            alg,
            nonce,
            aad,
            bytes,
            ..
        } => {
            head.push(alg.case());
            // A sealed nonce records its designation and seq, never its bytes.
            let public = match *nonce {
                AeadNonce::Public(bytes) => {
                    head.push(0);
                    put_varint(&mut head, bytes.len() as u64);
                    bytes
                }
                AeadNonce::Sealed(s, seq) => {
                    head.push(1);
                    secret(&mut head, s);
                    put_varint(&mut head, seq);
                    &[]
                }
            };
            put_varint(&mut head, aad.len() as u64);
            aead_inputs = Some([public, *aad]);
            bytes
        }
    };
    for text in &texts {
        put_varint(&mut head, text.len() as u64);
    }
    put_varint(&mut head, operand.len() as u64);
    let mut parts: Vec<&[u8]> = vec![&head];
    parts.extend(texts.iter().map(Vec::as_slice));
    parts.extend(aead_inputs.into_iter().flatten());
    parts.push(operand);
    Args::of_parts(&parts)
}

/// A redaction's canonical arguments: the stream's public counts, then the
/// added Secret's origin and policy or the chunk.
pub(super) unsafe fn redact_args(r: &Request) -> Args {
    // SAFETY: the redaction adapter pins its request for the issue.
    let redact = unsafe {
        &*r.path
            .cast::<hirsel_rt_host::secret::redact::RedactRequest<'_>>()
    };
    let mut head = vec![r.mode];
    put_varint(&mut head, redact.secrets);
    put_varint(&mut head, redact.fed);
    let policy = redact.secret.map(|s| {
        s.origin.put(&mut head);
        s.policy.text().into_bytes()
    });
    put_varint(&mut head, redact.chunk.len() as u64);
    Args::of_parts(&[&head, policy.as_deref().unwrap_or_default(), redact.chunk])
}

/// A derivation records designations and public inputs only.
#[expect(clippy::unwrap_used, reason = "a KDF secret records its derivation")]
pub(super) unsafe fn kdf_args(r: &Request) -> Args {
    // SAFETY: the derivation adapter pins its request for issue.
    let kdf = unsafe { &*r.path.cast::<hirsel_rt_host::secret::kdf::KdfRequest<'_>>() };
    let policy = kdf.secret.policy.text();
    let child = kdf.child.text();
    use hirsel_core_net::secret_kdf::Derivation;
    let mut head = Vec::new();
    // Keep the HMAC argument encoding. New mode tags are disjoint
    // from the origin kinds which begin its arguments.
    if r.mode != 0 {
        head.push(r.mode);
    }
    kdf.secret.origin.put(&mut head);
    put_varint(&mut head, policy.len() as u64);
    put_varint(&mut head, child.len() as u64);
    put_varint(&mut head, kdf.salt_or_prefix.len() as u64);
    match kdf.derivation.as_ref().unwrap() {
        Derivation::Tls13 { hash, step } => head.extend([hash.output_len() as u8, *step as u8]),
        Derivation::Hmac | Derivation::Base64 { .. } => {}
        Derivation::Digest { alg, inner } => head.extend([*alg as u8, *inner as u8]),
        Derivation::Hkdf { len } => put_varint(&mut head, *len as u64),
        Derivation::Argon2id { len, cost, .. } => {
            put_varint(&mut head, *len as u64);
            for value in cost {
                put_varint(&mut head, u64::from(*value));
            }
        }
    }
    Args::of_parts(&[
        &head,
        policy.as_bytes(),
        child.as_bytes(),
        kdf.salt_or_prefix,
        kdf.info_or_data,
    ])
}
