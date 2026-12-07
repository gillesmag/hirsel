//! Synchronous Secret key operations.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

use super::*;
use crate::host_file;
use hirsel_core_ids::work_steps::table;
use hirsel_core_net::{
    key_wrap::{SignAlg, SigningRandom},
    secret_aead::{self, AeadAlg, AeadInput, AeadMode, AeadNonce, AeadRefusal},
};

/// Tape modes of SECRET_MAC for the key operations (recording.md).
pub const KEY_WRAP: u8 = 2;
pub const KEY_UNWRAP: u8 = 3;
pub const KEY_SIGN: u8 = 4;
pub const KEY_AEAD_SEAL: u8 = 5;
pub const KEY_AEAD_OPEN: u8 = 6;
pub const KEY_PUBLIC: u8 = 22;
pub const KEY_TLS_SERVER_VERIFY: u8 = 23;

pub fn is_key_mode(mode: u8) -> bool {
    (KEY_WRAP..=KEY_AEAD_OPEN).contains(&mode) || matches!(mode, KEY_PUBLIC | KEY_TLS_SERVER_VERIFY)
}

/// `KeyError` as an outcome's error tag: the case index plus one.
pub(crate) const KEY_DENIED: u8 = 1;
pub(crate) const KEY_INVALID: u8 = 2;
pub(super) const KEY_TAMPERED: u8 = 3;
const KEY_CAPACITY: u8 = 4;

pub enum KeyOp<'a> {
    Wrap(&'a Secret),
    Unwrap {
        kek_designation: u64,
        cache: &'a crate::os_tls::Cache,
        blob: &'a [u8],
        uses: &'a SecretPolicy,
        /// The opened bytes and unwrap-cache identity id, when live; never on replay.
        plain: std::cell::Cell<Option<(Arc<SecretBytes>, u64)>>,
    },
    Sign {
        alg: SignAlg,
        random: u64,
        source: SigningRandom,
        /// ML-DSA-65's `rnd`, drawn from a virtual Random before issue.
        drawn: Option<[u8; 32]>,
        msg: &'a [u8],
    },
    TlsServerVerify {
        alg: SignAlg,
        random: u64,
        source: SigningRandom,
        hash: &'a [u8],
    },
    Aead {
        alg: AeadAlg,
        mode: AeadMode,
        nonce: AeadNonce<'a, &'a Secret>,
        aad: &'a [u8],
        bytes: &'a [u8],
        len: usize,
    },
    Public(SignAlg),
}

pub struct KeyRequest<'a> {
    /// The KEK, or the signing key.
    pub key: &'a Secret,
    pub op: KeyOp<'a>,
}

pub(crate) fn key_error(tag: u8) -> Outcome {
    Outcome {
        error: IoError { tag, code: 0 },
        ..Outcome::default()
    }
}

pub(super) fn key_failure(failure: hirsel_core_net::key_wrap::KeyFailure) -> Outcome {
    use hirsel_core_net::key_wrap::KeyFailure;
    key_error(match failure {
        KeyFailure::Denied => KEY_DENIED,
        KeyFailure::Invalid => KEY_INVALID,
        KeyFailure::Tampered => KEY_TAMPERED,
        KeyFailure::Provider(reason) => hirsel_rt_kernel::run_stop::raise(
            hirsel_rt_kernel::run_stop::Stop::from_bytes(reason.as_bytes()),
        ),
    })
}

pub(crate) fn key_capacity(requested: usize, available: usize) -> Outcome {
    Outcome {
        value: requested as u64,
        written: available as u64,
        ..key_error(KEY_CAPACITY)
    }
}

/// The key operation inside its frame: the only place key bytes are read.
pub unsafe fn key_issue(request: &mut Request) -> Outcome {
    use hirsel_core_net::key_wrap;
    // SAFETY: the key adapter pins KeyRequest and its carrier through delivery.
    unsafe {
        let args = &*request.path.cast::<KeyRequest<'_>>();
        // Replay delivers this authority decision even to an isolated helper,
        // which receives only the designation and its current policy.
        let ticket = match &args.op {
            KeyOp::Wrap(secret) => secret.policy.uses() == SecretUse::TLS_TICKET,
            KeyOp::Unwrap { uses, .. } => uses.uses() == SecretUse::TLS_TICKET,
            _ => false,
        };
        if ticket && !args.key.granted_wrap_only {
            return key_error(KEY_DENIED);
        }
        // Only a replaying unit holds a Secret without bytes, and its tape
        // answers in place of this sink.
        let Some(key) = args.key.bytes.as_deref() else {
            return key_error(KEY_INVALID);
        };
        let produced = match &args.op {
            KeyOp::Wrap(secret) => {
                let Some(bytes) = secret.bytes.as_deref() else {
                    return key_error(KEY_INVALID);
                };
                key_wrap::wrap_with_salt(
                    key,
                    &secret.policy.text(),
                    bytes,
                    secret.origin.opaque(),
                    key_wrap::salt(),
                )
            }
            KeyOp::Sign {
                alg,
                source,
                drawn,
                msg,
                ..
            } => key_wrap::sign(*alg, key, msg, *source, *drawn),
            KeyOp::TlsServerVerify {
                alg, source, hash, ..
            } => key_wrap::sign_tls_server_verify(*alg, key, hash, *source),
            KeyOp::Public(alg) => hirsel_core_net::sign_key::public_key(*alg, key),
            KeyOp::Aead {
                alg,
                mode,
                nonce,
                aad,
                bytes,
                len,
            } => {
                let nonce = match *nonce {
                    AeadNonce::Public(bytes) => AeadNonce::Public(bytes),
                    AeadNonce::Sealed(secret, seq) => {
                        let Some(bytes) = secret.bytes.as_deref() else {
                            return key_error(KEY_INVALID);
                        };
                        AeadNonce::Sealed(bytes.as_slice(), seq)
                    }
                };
                let input = AeadInput {
                    alg: *alg,
                    mode: *mode,
                    nonce,
                    aad,
                    bytes,
                };
                let buffer = &mut request.buffer;
                let spare = if *len == 0 {
                    &mut []
                } else {
                    // The pre-issue check proved room. The adapter holds an exclusive
                    // borrow of the carrier. Its spare may be uninitialized.
                    std::slice::from_raw_parts_mut(buffer.data.add(buffer.len).cast(), *len)
                };
                return match input.apply(key, spare) {
                    Ok(()) => {
                        buffer.len += len;
                        Outcome {
                            value: *len as u64,
                            ..Outcome::default()
                        }
                    }
                    Err(failure) => key_failure(failure),
                };
            }
            KeyOp::Unwrap {
                kek_designation,
                cache,
                blob,
                uses,
                plain,
            } => {
                #[expect(clippy::unwrap_used, reason = "a SHA-256 digest is 32 bytes")]
                let blob_sha256: [u8; 32] =
                    crate::os_tls::sha256(blob).as_ref().try_into().unwrap();
                let uses_text = uses.text();
                if let Some(hit) = cache.lookup_unwrap(*kek_designation, blob_sha256, &uses_text) {
                    plain.set(Some(hit));
                    return Outcome::default();
                }
                let mut out = Zeroizing::new(Vec::new());
                return match key_wrap::unwrap_into(key, blob, &mut out)
                    .and_then(|bound| key_wrap::within(uses, bound))
                {
                    Ok(()) => {
                        cache.record_kek_unwrap();
                        let entry = cache.insert_unwrap(
                            *kek_designation,
                            blob_sha256,
                            uses_text.into_boxed_str(),
                            Arc::new(SecretBytes::new(out)),
                            super::next_designation(),
                        );
                        plain.set(Some(entry));
                        Outcome::default()
                    }
                    Err(failure) => key_failure(failure),
                };
            }
        };
        let bytes = match produced {
            Ok(bytes) => bytes,
            Err(failure) => return key_failure(failure),
        };
        let spare = request.buffer.capacity - request.buffer.len;
        if bytes.len() > spare {
            return key_capacity(bytes.len(), spare);
        }
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            request.buffer.data.add(request.buffer.len),
            bytes.len(),
        );
        request.buffer.len += bytes.len();
        Outcome {
            value: bytes.len() as u64,
            ..Outcome::default()
        }
    }
}

/// Run one key operation in its immediate frame. `out` is appended into its
/// spare capacity; unwrap's carrier is empty.
unsafe fn key_op(
    context: *mut Context,
    args: &KeyRequest<'_>,
    mode: u8,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: the entry points pin the Secrets and all carriers.
    unsafe {
        let buffer = if out.is_null() {
            Buffer {
                data: std::ptr::null_mut(),
                len: 0,
                capacity: 0,
            }
        } else {
            *out
        };
        let mut request = Request {
            operation: crate::provider::SECRET_MAC,
            mode,
            handle: 0,
            path: (args as *const KeyRequest<'_>).cast(),
            path_len: std::mem::size_of::<KeyRequest<'_>>(),
            buffer,
            site,
        };
        let outcome = crate::secret::sink::drive_key(context, args, &mut request);
        if !out.is_null() {
            (*out).len = request.buffer.len;
        }
        outcome
    }
}

/// `secret.wrap`: `s` sealed under `kek`, bound to `s`'s canonical policy.
/// # Safety
/// Both Secrets are live and `out` is a pinned exclusive Bytes carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_wrap(
    context: *mut Context,
    kek: u64,
    s: u64,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let kek = resolve(context, kek);
        let secret = resolve(context, s);
        // A program that holds the KEK's bytes could open the blob itself,
        // so it never wraps bytes it does not hold under that KEK.
        if !kek.policy.uses().permits(SecretUse::WRAP)
            || (secret.policy.uses().permits(SecretUse::TLS_TICKET)
                && (!super::ticket::authorized(&secret)
                    || !super::ticket::fleet_kek(&kek.origin, &kek.policy)))
            || secret.policy.import().is_some()
            || (secret.origin.opaque() && !kek.origin.opaque())
        {
            return key_error(KEY_DENIED);
        }
        let len = if secret.policy.uses().permits(SecretUse::TLS_TICKET) {
            32
        } else {
            secret.bytes.as_deref().map_or(0, |bytes| bytes.len()) as u64
        };
        if !hirsel_rt_kernel::steps::take_work(context, table::AEAD, &[len], site) {
            return hirsel_rt_kernel::provider::Outcome::CANCELLED;
        }
        let args = KeyRequest {
            key: &kek,
            op: KeyOp::Wrap(&secret),
        };
        key_op(context, &args, KEY_WRAP, out, site)
    }
}

/// `secret.unwrap`: a new Secret limited to `uses`, which must be within the
/// policy the blob binds. Charged as `seal` charges, before the frame.
/// # Safety
/// The KEK is live and both carriers are pinned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_unwrap(
    context: *mut Context,
    kek: u64,
    blob: *const Buffer,
    uses: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let (kek_designation, kek) = resolve_designation(context, kek);
        if !kek.policy.uses().permits(SecretUse::WRAP) {
            return key_error(KEY_DENIED);
        }
        let Some(requested) = policy(uses).filter(|policy| policy.import().is_none()) else {
            return key_error(KEY_INVALID);
        };
        let ticket = requested.uses().permits(SecretUse::TLS_TICKET);
        if ticket && !super::ticket::fleet_kek(&kek.origin, &kek.policy) {
            return key_error(KEY_DENIED);
        }
        let blob = crate::tls::bytes(&*blob);
        if !hirsel_rt_kernel::steps::take_work(context, table::AEAD, &[blob.len() as u64], site) {
            return hirsel_rt_kernel::provider::Outcome::CANCELLED;
        }
        let payload = hirsel_core_net::key_wrap::wrapped_payload(blob);
        let len = payload.as_ref().map_or(0, |p| p.len);
        if requested
            .exact_len()
            .is_some_and(|exact| exact != len as u64)
        {
            return key_error(KEY_INVALID);
        }
        let charge = match admit(
            (*context).current.payer(),
            requested.pattern_bytes(),
            len as u64,
        ) {
            Ok(charge) => charge,
            Err(mut error) => {
                error.error.tag = KEY_CAPACITY;
                return error;
            }
        };
        let run = (*host_file::files(context)).registry.run_grants();
        let cache = crate::os_tls::Cache::run(run);
        let args = KeyRequest {
            key: &kek,
            op: KeyOp::Unwrap {
                kek_designation,
                cache,
                blob,
                uses: &requested,
                plain: std::cell::Cell::new(None),
            },
        };
        let outcome = key_op(context, &args, KEY_UNWRAP, std::ptr::null_mut(), site);
        if outcome.error != IoError::OK || outcome.status != 0 {
            return outcome;
        }
        #[expect(
            clippy::unreachable,
            reason = "args.op was built as KeyOp::Unwrap above"
        )]
        let KeyOp::Unwrap { plain, .. } = args.op else {
            unreachable!()
        };
        let Some(payload) = payload else {
            return key_error(KEY_TAMPERED);
        };
        let opaque = payload.opaque_under(kek.origin.opaque());
        if ticket && !opaque {
            return key_error(KEY_DENIED);
        }
        let plain = plain.into_inner();
        let (stream, ordinal) = super::next_in_unit(true);
        let origin = Origin {
            made: Made::Unwrapped { ordinal, opaque },
            stream,
        };
        let mut secrets = run
            .secrets()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let value = match plain {
            Some((bytes, identity_id)) => secrets.push_unwrapped(
                Secret::new(
                    origin,
                    requested,
                    Some(bytes),
                    Some(ChargeCell::counted(charge)),
                ),
                None,
                identity_id,
            ),
            None => secrets.push(
                Secret::new(origin, requested, None, Some(ChargeCell::counted(charge))),
                None,
            ),
        };
        Outcome {
            value,
            ..Outcome::default()
        }
    }
}

/// MEM-30's fixed weight of one signature with `alg`.
/// `secret.sign`: `msg` signed with `alg`, which the key's uses must name.
/// # Safety
/// The key is live, `msg` is pinned and `out` is a pinned exclusive carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_sign(
    context: *mut Context,
    key: u64,
    alg: u64,
    random: u64,
    msg: *const Buffer,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let key = resolve(context, key);
        let Some(alg) = SignAlg::from_case(alg) else {
            hirsel_rt_kernel::run_stop::stop_static(b"SignAlg")
        };
        if !key.policy.uses().permits(alg.needed()) {
            return key_error(KEY_DENIED);
        }
        let provider = crate::entry::hirsel_core_capability_provider(context, random);
        let source = if hirsel_rt_kernel::cell::owns(&*provider) {
            SigningRandom::Virtual
        } else {
            SigningRandom::Host
        };
        if matches!(alg, SignAlg::P256 | SignAlg::MlDsa65)
            && source == SigningRandom::Virtual
            && key.origin.opaque()
        {
            return key_error(KEY_DENIED);
        }
        let msg_len = (*msg).len as u64;
        if !hirsel_rt_kernel::steps::take_work(context, alg.work(), &[msg_len], site) {
            return hirsel_rt_kernel::provider::Outcome::CANCELLED;
        }
        // ML-DSA-65's `rnd` is one 32-byte draw of a virtual Random (TLS-8).
        let mut drawn = None;
        if alg.hedged() && source == SigningRandom::Virtual {
            let handle = crate::entry::hirsel_core_capability_handle(context, random);
            let mut rnd = [0; 32];
            if crate::port::fill_virtual(&*provider, handle, &mut rnd).is_err() {
                use hirsel_rt_kernel::cause::{BOUNDS, Cause};
                hirsel_rt_kernel::causes::record(&mut *context, Cause::new(BOUNDS, site));
                return hirsel_rt_kernel::provider::Outcome::CANCELLED;
            }
            drawn = Some(rnd);
        }
        #[cfg(feature = "record")]
        let random_id = if hirsel_rt_kernel::recording::owns(&*provider) {
            (crate::entry::hirsel_core_capability_handle(context, random) as u32) as u64
        } else {
            random
        };
        #[cfg(not(feature = "record"))]
        let random_id = random;
        let args = KeyRequest {
            key: &key,
            op: KeyOp::Sign {
                alg,
                random: random_id,
                source,
                drawn,
                msg: crate::tls::bytes(&*msg),
            },
        };
        key_op(context, &args, KEY_SIGN, out, site)
    }
}

/// `secret.sign_tls_server_verify`: sign RFC 8446 §4.4.3 server CertificateVerify
/// content for a 32- or 48-byte TLS 1.3 transcript `hash` under a `tls_serve` key.
/// # Safety
/// The key is live, `hash` is pinned and `out` is a pinned exclusive carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_sign_tls_server_verify(
    context: *mut Context,
    key: u64,
    alg: u64,
    random: u64,
    hash: *const Buffer,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let key = resolve(context, key);
        let Some(alg) = SignAlg::from_case(alg) else {
            hirsel_rt_kernel::run_stop::stop_static(b"SignAlg")
        };
        if !key.policy.uses().permits(SecretUse::TLS_SERVE) {
            return key_error(KEY_DENIED);
        }
        let provider = crate::entry::hirsel_core_capability_provider(context, random);
        let source = if hirsel_rt_kernel::cell::owns(&*provider) {
            SigningRandom::Virtual
        } else {
            SigningRandom::Host
        };
        if alg == SignAlg::P256 && source == SigningRandom::Virtual && key.origin.opaque() {
            return key_error(KEY_DENIED);
        }
        let hash_bytes = crate::tls::bytes(&*hash);
        if !matches!(alg, SignAlg::Ed25519 | SignAlg::P256) || !matches!(hash_bytes.len(), 32 | 48)
        {
            return key_error(KEY_INVALID);
        }
        let content_len = hirsel_core_net::key_wrap::TLS_SERVER_VERIFY_PREFIX.len() as u64
            + hash_bytes.len() as u64;
        if !hirsel_rt_kernel::steps::take_work(context, alg.work(), &[content_len], site) {
            return hirsel_rt_kernel::provider::Outcome::CANCELLED;
        }
        #[cfg(feature = "record")]
        let random_id = if hirsel_rt_kernel::recording::owns(&*provider) {
            (crate::entry::hirsel_core_capability_handle(context, random) as u32) as u64
        } else {
            random
        };
        #[cfg(not(feature = "record"))]
        let random_id = random;
        let args = KeyRequest {
            key: &key,
            op: KeyOp::TlsServerVerify {
                alg,
                random: random_id,
                source,
                hash: hash_bytes,
            },
        };
        key_op(context, &args, KEY_TLS_SERVER_VERIFY, out, site)
    }
}

/// `secret.public_key`: the public half of a signing key, which reveals
/// nothing of the private key, so it needs only `sign(<alg>)`.
/// # Safety
/// The key is live and `out` is a pinned exclusive carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_public_key(
    context: *mut Context,
    key: u64,
    alg: u64,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let key = resolve(context, key);
        let Some(alg) = SignAlg::from_case(alg) else {
            hirsel_rt_kernel::run_stop::stop_static(b"SignAlg")
        };
        if !key.policy.uses().permits(alg.needed()) {
            return key_error(KEY_DENIED);
        }
        // RS256 reads the modulus and exponent and takes only the call step.
        if alg != SignAlg::Rs256
            && !hirsel_rt_kernel::steps::take_work(context, alg.work(), &[0], site)
        {
            return hirsel_rt_kernel::provider::Outcome::CANCELLED;
        }
        let args = KeyRequest {
            key: &key,
            op: KeyOp::Public(alg),
        };
        key_op(context, &args, KEY_PUBLIC, out, site)
    }
}

/// The nonce operand as the entry adapters receive it: `kind` 0 is `Public(carrier)`,
/// 1 is `Sealed(secret, seq)`.
pub struct NonceArg {
    pub kind: u8,
    pub carrier: *const Buffer,
    pub secret: u64,
    pub seq: u64,
}

unsafe fn secret_aead(
    context: *mut Context,
    key: u64,
    alg: u64,
    mode: AeadMode,
    nonce: NonceArg,
    inputs: [*const Buffer; 2],
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: the entry adapters pin both Secrets and all carriers.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let key = resolve(context, key);
        let Some(alg) = AeadAlg::from_case(alg) else {
            hirsel_rt_kernel::run_stop::stop_static(b"AeadAlg")
        };
        let sealed = (nonce.kind != 0).then(|| resolve(context, nonce.secret));
        let nonce = match &sealed {
            None => AeadNonce::Public(crate::tls::bytes(&*nonce.carrier)),
            Some(secret) => AeadNonce::Sealed(secret, nonce.seq),
        };
        let [aad, bytes] = inputs;
        let spare = (*out).capacity - (*out).len;
        let facts = match nonce {
            AeadNonce::Public(bytes) => AeadNonce::Public(bytes),
            AeadNonce::Sealed(s, seq) => AeadNonce::Sealed((&s.policy, s.origin.opaque()), seq),
        };
        let len = match secret_aead::output_len(
            key.policy.uses(),
            key.origin.opaque(),
            alg,
            mode,
            facts,
            (*bytes).len,
            spare,
        ) {
            Ok(len) => len,
            Err(AeadRefusal::Denied) => return key_error(KEY_DENIED),
            Err(AeadRefusal::Invalid) => return key_error(KEY_INVALID),
            Err(AeadRefusal::Capacity {
                requested,
                available,
            }) => return key_capacity(requested, available),
        };
        let units = [(*aad).len as u64, (*bytes).len as u64];
        if !hirsel_rt_kernel::steps::take_work(context, table::AEAD, &units, site) {
            return hirsel_rt_kernel::provider::Outcome::CANCELLED;
        }
        let args = KeyRequest {
            key: &key,
            op: KeyOp::Aead {
                alg,
                mode,
                nonce,
                aad: crate::tls::bytes(&*aad),
                bytes: crate::tls::bytes(&*bytes),
                len,
            },
        };
        let mode = match mode {
            AeadMode::Seal => KEY_AEAD_SEAL,
            AeadMode::Open => KEY_AEAD_OPEN,
        };
        key_op(context, &args, mode, out, site)
    }
}

/// # Safety
/// `context` and `key` are live, as is `nonce_secret` when `nonce_kind` is 1; when it
/// is 0, `nonce` is a carrier. The input carriers and their initialized bytes are
/// pinned through delivery. `out` and its backing buffer are pinned,
/// exclusive, and disjoint from the inputs, with their full capacity writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_aead_seal(
    context: *mut Context,
    key: u64,
    alg: u64,
    nonce_kind: u8,
    nonce: *const Buffer,
    nonce_secret: u64,
    seq: u64,
    aad: *const Buffer,
    plain: *const Buffer,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    let nonce = NonceArg {
        kind: nonce_kind,
        carrier: nonce,
        secret: nonce_secret,
        seq,
    };
    // SAFETY: the caller supplies the live, pinned carriers.
    unsafe {
        secret_aead(
            context,
            key,
            alg,
            AeadMode::Seal,
            nonce,
            [aad, plain],
            out,
            site,
        )
    }
}

/// # Safety
/// `context` and `key` are live, as is `nonce_secret` when `nonce_kind` is 1; when it
/// is 0, `nonce` is a carrier. The input carriers and their initialized bytes are
/// pinned through delivery. `out` and its backing buffer are pinned,
/// exclusive, and disjoint from the inputs, with their full capacity writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_aead_open(
    context: *mut Context,
    key: u64,
    alg: u64,
    nonce_kind: u8,
    nonce: *const Buffer,
    nonce_secret: u64,
    seq: u64,
    aad: *const Buffer,
    sealed: *const Buffer,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    let nonce = NonceArg {
        kind: nonce_kind,
        carrier: nonce,
        secret: nonce_secret,
        seq,
    };
    // SAFETY: the caller supplies the live, pinned carriers.
    unsafe {
        secret_aead(
            context,
            key,
            alg,
            AeadMode::Open,
            nonce,
            [aad, sealed],
            out,
            site,
        )
    }
}
