#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;
use hirsel_core_net::{argon2id::Error as Argon2Error, secret_kdf::Derivation};

pub(crate) const HKDF_MODE: u8 = 0x80;
pub const ARGON2ID_MODE: u8 = 0x81;
pub const TLS13_MODE: u8 = 0x84;
const DIGEST_MODE: u8 = 0x82;
pub const BASE64_MODE: u8 = 0x83;

pub struct KdfRequest<'a> {
    pub secret: &'a Secret,
    pub salt_or_prefix: &'a [u8],
    pub info_or_data: &'a [u8],
    pub derivation: Option<Derivation>,
    #[cfg(feature = "record")]
    pub child: &'a SecretPolicy,
    output: Option<Arc<SecretBytes>>,
}

pub const KDF_PROVIDER: Provider = Provider {
    issue: kdf_issue,
    ..MAC_PROVIDER
};

unsafe extern "C" fn kdf_issue(_: *mut u8, request: *mut Request, _: u64) -> Step {
    // SAFETY: the adapter pins the exclusive request through delivery.
    let args = unsafe { &mut *(*request).path.cast_mut().cast::<KdfRequest<'_>>() };
    // Only a replaying unit holds a Secret without bytes, and its tape
    // answers in place of this sink.
    let (Some(key), Some(derivation)) = (args.secret.bytes.as_deref(), args.derivation.take())
    else {
        return Step {
            kind: STEP_DONE,
            outcome: INVALID,
            deadline_ns: 0,
        };
    };
    let derived = derivation.derive(key, args.salt_or_prefix, args.info_or_data);
    let outcome = match derived {
        Ok(bytes) => {
            args.output = Some(Arc::new(SecretBytes::new(bytes)));
            Outcome::default()
        }
        Err(Argon2Error::Params) => INVALID,
        Err(Argon2Error::HostMemory) => hirsel_rt_kernel::run_stop::stop_static(b"HostMemory"),
    };
    Step {
        kind: STEP_DONE,
        outcome,
        deadline_ns: 0,
    }
}

/// # Safety
/// The Secret is live and all three input carriers stay pinned through delivery.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_derive_hmac_sha256(
    context: *mut Context,
    s: u64,
    prefix: *const Buffer,
    data: *const Buffer,
    uses: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        derive(
            context,
            s,
            Some(Derivation::Hmac),
            crate::tls::bytes(&*prefix),
            crate::tls::bytes(&*data),
            uses,
            site,
        )
    }
}

/// # Safety
/// The Secret is live and all three input carriers stay pinned through delivery.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_derive_digest(
    context: *mut Context,
    s: u64,
    alg: u32,
    prefix: *const Buffer,
    inner: u32,
    suffix: *const Buffer,
    uses: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        let prefix = crate::tls::bytes(&*prefix);
        let suffix = crate::tls::bytes(&*suffix);
        let derivation = Derivation::digest(alg, inner, prefix.is_empty() && suffix.is_empty());
        derive(context, s, derivation, prefix, suffix, uses, site)
    }
}

/// # Safety
/// The Secret is live and all three input carriers stay pinned through delivery.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_derive_hkdf_sha256(
    context: *mut Context,
    s: u64,
    salt: *const Buffer,
    info: *const Buffer,
    len: u64,
    uses: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        derive(
            context,
            s,
            Derivation::hkdf(len),
            crate::tls::bytes(&*salt),
            crate::tls::bytes(&*info),
            uses,
            site,
        )
    }
}

/// # Safety
/// The Secret is live and all three input carriers stay pinned through delivery.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_derive_base64(
    context: *mut Context,
    s: u64,
    prefix: *const Buffer,
    suffix: *const Buffer,
    uses: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        let prefix = crate::tls::bytes(&*prefix);
        let suffix = crate::tls::bytes(&*suffix);
        let derivation = Derivation::base64(prefix.len() as u64, suffix.len() as u64);
        derive(context, s, derivation, prefix, suffix, uses, site)
    }
}

/// # Safety
/// The Secret is live and both input carriers stay pinned through delivery.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_derive_argon2id(
    context: *mut Context,
    s: u64,
    salt: *const Buffer,
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    len: u64,
    uses: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        let salt = crate::tls::bytes(&*salt);
        let derivation = Derivation::argon2id([memory_kib, passes, lanes], len, salt.len() as u64);
        derive(context, s, derivation, salt, &[], uses, site)
    }
}

/// # Safety
/// The checked caller lends a live Secret and pins both byte carriers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_tls_derive(
    context: *mut Context,
    parent: u64,
    hash_len: u64,
    step: u64,
    transcript: *const Buffer,
    uses: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        let transcript = crate::tls::bytes(&*transcript);
        derive(
            context,
            parent,
            Derivation::tls13(hash_len, step, transcript),
            &[],
            transcript,
            uses,
            site,
        )
    }
}

unsafe fn derive(
    context: *mut Context,
    s: u64,
    derivation: Option<Derivation>,
    salt_or_prefix: &[u8],
    info_or_data: &[u8],
    uses: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let secret = resolve(context, s);
        let Some(derivation) = derivation else {
            return INVALID;
        };
        let uses = crate::tls::bytes(&*uses);
        let Some(child) = std::str::from_utf8(uses)
            .ok()
            .and_then(|uses| derivation.child(&secret.policy, uses))
        else {
            return INVALID;
        };
        let (len, steps, working) = derivation.charges();
        if steps != 0 && !hirsel_rt_kernel::steps::take_many(context, steps, site) {
            return hirsel_rt_kernel::provider::Outcome::CANCELLED;
        }
        let Some(child_size) = SecretGrant::logical_size(child.pattern_bytes(), len) else {
            return INVALID;
        };
        let payer = (*context).current.payer();
        let mut charge = match admit_size(payer, child_size.checked_add(working)) {
            Ok(charge) => charge,
            Err(error) => return error,
        };
        let mode = match derivation {
            Derivation::Hmac => 0,
            Derivation::Tls13 { .. } => TLS13_MODE,
            Derivation::Hkdf { .. } => HKDF_MODE,
            Derivation::Argon2id { .. } => ARGON2ID_MODE,
            Derivation::Digest { .. } => DIGEST_MODE,
            Derivation::Base64 { .. } => BASE64_MODE,
        };
        let mut args = KdfRequest {
            secret: &secret,
            salt_or_prefix,
            info_or_data,
            derivation: Some(derivation),
            #[cfg(feature = "record")]
            child: &child,
            output: None,
        };
        let mut request = Request {
            operation: crate::provider::SECRET_KDF,
            mode,
            handle: 0,
            path: (&raw mut args).cast(),
            path_len: std::mem::size_of_val(&args),
            buffer: crate::net::empty_buffer(),
            site,
        };
        let outcome = crate::secret::sink::drive_secret_sink(context, KDF_PROVIDER, &mut request);
        if working != 0 {
            payer.refund(working);
            charge.set_bytes(child_size);
        }
        if outcome.error.tag != 0 {
            return outcome;
        }
        if outcome.status != 0 {
            return INVALID;
        }
        #[cfg(feature = "record")]
        let ordinal = outcome.value;
        #[cfg(not(feature = "record"))]
        let ordinal = 0;
        // A key derived from a grant is as unknown to the program as the
        // grant, so `wrap` and served streams treat it alike.
        let origin = Origin::here(Made::Derived {
            ordinal,
            opaque: secret.origin.opaque(),
        });
        // A replay leaves bytes absent. The sinks that can read this key
        // are themselves replay deliveries.
        let bytes = args.output;
        store_sealed(context, child, bytes, charge, Some(origin))
    }
}
