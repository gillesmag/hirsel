use crate::{
    host_file,
    provider::drive,
    secret::{MAC_PROVIDER, key::KeyRequest},
};
use hirsel_rt_kernel::{
    Context,
    provider::{Outcome, Provider, Request},
};

#[cfg(feature = "record")]
#[derive(Clone, Copy)]
pub(crate) struct MacTape {
    provider: Provider,
    handle: u64,
}

#[cfg(feature = "record")]
impl MacTape {
    pub(crate) fn new(provider: Provider, handle: u64) -> Self {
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
        use crate::secret::{Made, key::KeyOp};
        use hirsel_core_net::key_wrap::{SignAlg, SigningRandom};
        if let KeyOp::Sign { alg, source, .. } = _key.op
            && matches!(_key.key.origin.made, Made::Sealed(_))
            && !(alg == SignAlg::P256 && source == SigningRandom::Host)
        {
            return unsafe { drive(context, &MAC_PROVIDER, request, None) };
        }
    }
    unsafe { drive_secret_sink(context, MAC_PROVIDER, request) }
}
