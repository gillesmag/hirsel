//! Registry verdicts are host inputs even if the agreement uses virtual keys.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::MAC_PROVIDER;
use crate::provider::*;
use hirsel_core_net::{
    agreement_registry::{RegistryVerdict, ShareTicket},
    tls_kdf::Side,
};
use hirsel_rt_kernel::{Context, provider::*};
use zeroize::Zeroizing;

pub(crate) const INVALID: u64 = 0;
pub(crate) const ACCEPTED: u64 = 1;
pub(crate) const ISSUED: u64 = 2;

pub struct Call<'a> {
    pub canonical: &'a [u8],
    live: &'a mut dyn FnMut() -> u64,
}

pub const AGREEMENT_PROVIDER: Provider = Provider {
    issue,
    ..MAC_PROVIDER
};

unsafe extern "C" fn issue(_: *mut u8, request: *mut Request, _: u64) -> Step {
    // SAFETY: decide pins the exclusive Call through the synchronous issue.
    let call = unsafe { &mut *(*request).path.cast_mut().cast::<Call<'_>>() };
    Step {
        kind: STEP_DONE,
        outcome: Outcome {
            value: (call.live)(),
            ..Outcome::default()
        },
        deadline_ns: 0,
    }
}

/// The registry charge stays in `charge` until the issue admits it into an
/// entry. A replay consumes a recorded verdict and applies its charge without
/// invoking agree. The caller holds the ticket through the call, and drops it
/// after, where both modes retire it (recording.md, "Charges released by a
/// run-wide count"); a charge not admitted is the caller's to refund.
///
/// # Safety
/// Context is the running task. The caller pins the public constructor
/// operands encoded by canonical and the share's admission through delivery.
pub unsafe fn decide<C>(
    context: *mut Context,
    canonical: &[u8],
    side: Option<Side>,
    ticket: &ShareTicket<C>,
    charge: &mut Option<C>,
    mut agree: impl FnMut() -> Option<Zeroizing<[u8; 32]>>,
    site: u64,
) -> (Outcome, Option<Zeroizing<[u8; 32]>>) {
    let mut accepted = None;
    let mut decided = false;
    let mut live = || {
        decided = true;
        let Some(shared) = agree() else {
            return INVALID;
        };
        match ticket.admit(side, &shared, charge) {
            RegistryVerdict::Accepted => {
                accepted = Some(shared);
                ACCEPTED
            }
            RegistryVerdict::Issued => ISSUED,
        }
    };
    let mut call = Call {
        canonical,
        live: &mut live,
    };
    let mut request = Request {
        operation: MEDIA_AGREEMENT,
        mode: 0,
        handle: 0,
        path: (&raw mut call).cast(),
        path_len: std::mem::size_of::<Call<'_>>(),
        buffer: Buffer {
            data: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
        },
        site,
    };
    // SAFETY: the program pins this call and no provider may retain it.
    let result = unsafe {
        crate::secret::sink::drive_secret_sink(context, AGREEMENT_PROVIDER, &mut request)
    };
    if result.status == 0 && !decided {
        let verdict = match result.value {
            INVALID => return (result, None),
            ACCEPTED => RegistryVerdict::Accepted,
            ISSUED => RegistryVerdict::Issued,
            _ => crate::media::corrupt(b"AgreementVerdict"),
        };
        ticket.admit_replayed(side, verdict, charge);
    }
    (result, accepted)
}
