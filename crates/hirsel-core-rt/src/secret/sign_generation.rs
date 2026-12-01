//! `secret.sign_key`. The host provider publishes a designation and public
//! half. Only the Secret table retains the private document, and the replay
//! provider never creates one.
use super::{key::*, *};
use crate::provider::MEDIA_SIGN_KEY;
use hirsel_core_net::{key_wrap::SignAlg, sign_key};
use hirsel_rt_kernel::cause;

pub(crate) struct Generation {
    pub(crate) random: u64,
    pub(crate) alg: SignAlg,
    /// The canonical policy text, which the tape records as the call's uses.
    pub(crate) policy: String,
    pub(in crate::secret) document: Option<Zeroizing<Vec<u8>>>,
}

pub(crate) const PROVIDER: Provider = Provider {
    issue,
    ..MAC_PROVIDER
};

unsafe extern "C" fn issue(_: *mut u8, request: *mut Request, _: u64) -> Step {
    // SAFETY: the entry pins the exclusive request and output through delivery.
    let request = unsafe { &mut *request };
    let call = unsafe { &mut *request.path.cast_mut().cast::<Generation>() };
    let outcome = match sign_key::generate_host(call.alg) {
        Ok(generated) => {
            call.document = Some(generated.document);
            // SAFETY: admission proved the public half fits in the pinned exclusive spare.
            unsafe { append_public(&mut request.buffer, &generated.public) };
            Outcome::default()
        }
        Err(failure) => key_failure(failure),
    };
    Step {
        kind: STEP_DONE,
        outcome,
        deadline_ns: 0,
    }
}

/// # Safety
/// The caller holds public.len() writable bytes starting at len.
pub(crate) unsafe fn append_public(out: &mut Buffer, public: &[u8]) {
    unsafe {
        public
            .as_ptr()
            .copy_to_nonoverlapping(out.data.add(out.len), public.len())
    };
    out.len += public.len();
}

/// # Safety
/// Context is running, Random is live, and public lends its pinned spare.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_sign_key(
    context: *mut Context,
    alg: u64,
    random: u64,
    uses: *const Buffer,
    public: *mut Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded from the checked call.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let Some(alg) = SignAlg::from_case(alg) else {
            hirsel_rt_kernel::run_stop::stop_static(b"SignAlg")
        };
        let (Some(document_len), Some(public_len)) =
            (sign_key::document_len(alg), sign_key::public_len(alg))
        else {
            return key_error(KEY_INVALID);
        };
        let Some(policy) = SecretPolicy::sign_generation(alg, crate::tls::bytes(&*uses)) else {
            return key_error(KEY_INVALID);
        };
        let spare = (*public).capacity - (*public).len;
        if spare < public_len {
            return key_capacity(public_len, spare);
        }
        if !hirsel_rt_kernel::steps::take_work(context, alg.work(), &[0], site) {
            return Outcome::CANCELLED;
        }
        let charge = match admit((*context).current.payer(), &[], document_len as u64) {
            Ok(value) => value,
            Err(error) => return key_capacity(error.value as usize, error.written as usize),
        };
        let provider = &*crate::entry::hirsel_core_capability_provider(context, random);
        if hirsel_rt_kernel::cell::owns(provider) {
            let generated = sign_key::generate_virtual(alg, |draw| {
                let handle = crate::entry::hirsel_core_capability_handle(context, random);
                crate::provide::random::fill_virtual(provider, handle, draw)
            });
            let Ok(generated) = generated else {
                drop(charge);
                use hirsel_rt_kernel::cause::Cause;
                use hirsel_rt_kernel::causes;
                causes::record(&mut *context, Cause::new(cause::BOUNDS, site));
                return Outcome::CANCELLED;
            };
            let bytes = Arc::new(SecretBytes::new(generated.document));
            let result = store_sealed(context, policy, Some(bytes), charge, None);
            append_public(&mut *public, &generated.public);
            return result;
        }

        #[cfg(feature = "record")]
        let random_id = if crate::tape::owns(provider) {
            (crate::entry::hirsel_core_capability_handle(context, random) as u32) as u64
        } else {
            random
        };
        #[cfg(not(feature = "record"))]
        let random_id = random;
        let mut call = Generation {
            random: random_id,
            alg,
            policy: policy.text(),
            document: None,
        };
        let mut request = Request {
            operation: MEDIA_SIGN_KEY,
            mode: 0,
            handle: 0,
            path: (&raw mut call).cast(),
            path_len: std::mem::size_of::<Generation>(),
            buffer: *public,
            site,
        };
        let answer = crate::secret::sink::drive_secret_sink(context, PROVIDER, &mut request);
        if answer.status != 0 || answer.error != IoError::OK {
            return answer;
        }
        let result = store_sealed(
            context,
            policy,
            call.document
                .map(|document| Arc::new(SecretBytes::new(document))),
            charge,
            Some(Origin::here(Made::GeneratedSigningKey(answer.value))),
        );
        (*public).len = request.buffer.len;
        result
    }
}
