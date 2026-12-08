//! The arithmetic runs in core.mlkem. Only OS entropy and the owned KDF
//! designation cross this boundary.
use super::*;
use key::{KEY_DENIED, KEY_INVALID, key_error};

/// # Safety
/// The caller supplies its live Random and a fresh exclusive private buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_mlkem_draw(
    context: *mut Context,
    random: u64,
    out: *mut Buffer,
    _site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let provider = &*crate::entry::hirsel_core_capability_provider(context, random);
        if !crate::os::is_os_provider(provider) {
            return key_error(KEY_DENIED);
        }
        let out = &mut *out;
        if out.len != 0 || !matches!(out.capacity, 32 | 64) {
            return key_error(KEY_INVALID);
        }
        // Spare buffer capacity need not contain initialized bytes.
        out.data.write_bytes(0, out.capacity);
        let dest = std::slice::from_raw_parts_mut(out.data, out.capacity);
        if let Err(failure) = hirsel_core_net::hse1::fill_host_random(dest) {
            return key::key_failure(failure);
        }
        out.len = out.capacity;
        Outcome {
            value: out.len as u64,
            ..Outcome::default()
        }
    }
}

/// # Safety
/// The caller pins a view of the private kernel's shared-key slot until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_mlkem_shared(
    context: *mut Context,
    input: *const Buffer,
    _site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        if (*input).len != 32 {
            return key_error(KEY_INVALID);
        }
        let charge = match admit((*context).current.payer(), 0, 32) {
            Ok(charge) => charge,
            Err(error) => {
                return Outcome {
                    error: IoError { tag: 4, code: 0 },
                    ..error
                };
            }
        };
        let bytes = Zeroizing::new(crate::tls::bytes(&*input).to_vec());
        let (stream, ordinal) = next_in_unit(false);
        #[expect(clippy::unwrap_used, reason = "kdf is a fixed policy")]
        let policy = SecretPolicy::parse("kdf").unwrap();
        store_sealed(
            context,
            policy,
            Some(Arc::new(SecretBytes::new(bytes))),
            charge,
            Some(Origin {
                stream,
                made: Made::KemShared(ordinal),
            }),
        )
    }
}
