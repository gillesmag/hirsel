use super::{MAC_PROVIDER, key::KeyRequest};
use crate::{host_file, provider::drive};
use hirsel_rt_kernel::{
    Context,
    provider::{Outcome, Provider, Request},
};

#[cfg(feature = "record")]
#[derive(Clone, Copy)]
pub struct MacTape {
    provider: Provider,
    handle: u64,
}

#[cfg(feature = "record")]
impl MacTape {
    pub fn new(provider: Provider, handle: u64) -> Self {
        Self { provider, handle }
    }

    /// The caller pins the request. Its handle names a specific captured object.
    pub(crate) unsafe fn drive_object(
        self,
        context: *mut Context,
        request: &mut Request,
    ) -> Outcome {
        unsafe { drive(context, &self.provider, request, None) }
    }
}

#[inline]
pub(crate) unsafe fn drive_secret_sink(
    context: *mut Context,
    live: Provider,
    request: &mut Request,
) -> Outcome {
    #[cfg(feature = "record")]
    if let Some(tape) = unsafe { (*host_file::files(context)).secret_mac_tape } {
        request.handle = tape.handle;
        return unsafe { tape.drive_object(context, request) };
    }
    unsafe { drive(context, &live, request, None) }
}

/// A signature made entirely from sealed bytes and guest randomness is recomputed.
/// Other key operations use the installed sink for their public result.
#[inline]
pub(crate) unsafe fn drive_key(
    context: *mut Context,
    _key: &KeyRequest<'_>,
    request: &mut Request,
) -> Outcome {
    #[cfg(feature = "record")]
    {
        use super::{Made, key::KeyOp};
        use hirsel_core_net::key_wrap::{SignAlg, SigningRandom};
        // A sealed key has bytes on replay, so its public half and its signatures are
        // computed again; a host P-256 nonce or ML-DSA-65 `rnd` is not.
        let recomputed = match _key.op {
            KeyOp::Sign { alg, source, .. } | KeyOp::TlsServerVerify { alg, source, .. } => {
                !(matches!(alg, SignAlg::P256 | SignAlg::MlDsa65) && source == SigningRandom::Host)
            }
            KeyOp::Public(_) => true,
            _ => false,
        };
        if recomputed && matches!(_key.key.origin.made, Made::Sealed(_)) {
            return unsafe { drive(context, &MAC_PROVIDER, request, None) };
        }
    }
    unsafe { drive_secret_sink(context, MAC_PROVIDER, request) }
}
