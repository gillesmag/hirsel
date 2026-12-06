//! A KeyShare carries its registry ticket until drop or the constructor's verdict.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;
use crate::{host_file, provider::MEDIA_KEY_SHARE};
use hirsel_core_net::{
    agreement_registry::ShareTicket,
    key_agreement::{Group, KeyShare},
};
use hirsel_rt_kernel::cause;

pub struct Share {
    pub key: Option<KeyShare>,
    pub ticket: RegistryTicket,
    pub origin: (u8, u64),
    /// None for a share that arrived in a replaying unit other than the one
    /// that paid for it.
    pub charge: Option<crate::media::Payment>,
    pub tape: crate::media::Origin,
    #[cfg(feature = "record")]
    pub group: Group,
}

/// A share's registry ticket. Its drop retires the entries no share is still
/// eligible for, and is a take point: a registry entry's charge is released
/// by a run-wide count (recording.md, "Charges released by a run-wide
/// count"), so the paying unit's stream holds its `refund` take at the drop
/// that retires it there, and a replay releases it at that take.
pub struct RegistryTicket(Option<ShareTicket<crate::media::Payment>>);

impl RegistryTicket {
    pub fn new(ticket: ShareTicket<crate::media::Payment>) -> Self {
        Self(Some(ticket))
    }

    #[expect(clippy::unwrap_used, reason = "only Drop takes the ticket")]
    pub fn get(&self) -> &ShareTicket<crate::media::Payment> {
        self.0.as_ref().unwrap()
    }
}

impl Drop for RegistryTicket {
    fn drop(&mut self) {
        let Some(ticket) = self.0.take() else { return };
        #[cfg(not(feature = "record"))]
        drop(ticket);
        #[cfg(feature = "record")]
        {
            use hirsel_rt_kernel::recording::group::Group;
            let group = hirsel_rt_kernel::tasks::running::current_group();
            Group::reach(group);
            let retired = ticket.retire();
            let context = hirsel_rt_kernel::tasks::current_context();
            match group {
                Some(group) if group.replaying() => {
                    drop(retired);
                    group.replay_counted();
                }
                // A drop outside a running task (a unit's teardown) refunds
                // as any charge's drop does, in both modes.
                Some(group) if !context.is_null() => {
                    // SAFETY: the running task pins its context and its limit.
                    let local = unsafe { (*context).current.payer() };
                    for payment in retired {
                        if let Some(credit) = payment.release_paid(local) {
                            group.take_refund(credit);
                        }
                    }
                }
                _ => drop(retired),
            }
        }
    }
}

pub struct Generation {
    pub random: u64,
    pub group: Group,
    key: Option<KeyShare>,
}

pub const PROVIDER: Provider = Provider {
    issue,
    ..MAC_PROVIDER
};

unsafe extern "C" fn issue(_: *mut u8, request: *mut Request, _: u64) -> Step {
    // SAFETY: the entry pins the exclusive request and output through delivery.
    let request = unsafe { &mut *request };
    let call = unsafe { &mut *request.path.cast_mut().cast::<Generation>() };
    let mut point = [0; 65];
    let point = &mut point[..call.group.public_len()];
    call.key = match KeyShare::host(call.group, point) {
        Ok(key) => Some(key),
        Err(_) => hirsel_rt_kernel::run_stop::raise(hirsel_rt_kernel::run_stop::Stop::from_static(
            b"secret.key_share: OS key generation: ring Unspecified",
        )),
    };
    // SAFETY: admission proved the point fits in the exclusive spare.
    unsafe { append(&mut request.buffer, point) };
    Step {
        kind: STEP_DONE,
        outcome: Outcome::default(),
        deadline_ns: 0,
    }
}

/// # Safety
/// The caller pins an exclusive carrier with enough spare for the exact point.
pub unsafe fn append(public: &mut Buffer, point: &[u8]) {
    unsafe {
        point
            .as_ptr()
            .copy_to_nonoverlapping(public.data.add(public.len), point.len())
    };
    public.len += point.len();
}

/// # Safety
/// Context is running and public lends its pinned spare exclusively.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_key_share(
    context: *mut Context,
    random: u64,
    group: u64,
    public: *mut Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded from the checked call.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let Some(group) = Group::from_case(group) else {
            return crate::provider::bounds(context, site);
        };
        let spare = (*public).capacity - (*public).len;
        if spare < group.public_len() {
            return key::key_capacity(group.public_len(), spare);
        }
        let payer = (*context).current.payer();
        const BYTES: u64 = 64;
        if let Err(refused) = payer.admit(Some(BYTES)) {
            return key::key_capacity(BYTES as usize, refused.available as usize);
        }
        let grants = (*host_file::files(context)).registry.run_grants();
        let charge = crate::media::run_state(grants)
            .charges
            .track(Charge::new(payer, BYTES), crate::media::KEY_OBJECT);
        let provider = &*crate::entry::hirsel_core_capability_provider(context, random);
        #[cfg(feature = "record")]
        let random_id = if hirsel_rt_kernel::recording::owns(provider) {
            (crate::entry::hirsel_core_capability_handle(context, random) as u32) as u64
        } else {
            random
        };
        #[cfg(not(feature = "record"))]
        let random_id = random;
        let mut call = Generation {
            random: random_id,
            group,
            key: None,
        };
        let (origin, buffer) = if hirsel_rt_kernel::cell::owns(provider) {
            let mut point = [0; 65];
            let point = &mut point[..group.public_len()];
            call.key = match KeyShare::from_draws(
                group,
                |draw| {
                    let handle = crate::entry::hirsel_core_capability_handle(context, random);
                    crate::port::fill_virtual(provider, handle, draw)
                },
                point,
            ) {
                Ok(key) => Some(key),
                Err(()) => {
                    drop(charge);
                    use hirsel_rt_kernel::cause::Cause;
                    use hirsel_rt_kernel::causes;
                    causes::record(&mut *context, Cause::new(cause::BOUNDS, site));
                    return Outcome::CANCELLED;
                }
            };
            let mut buffer = *public;
            append(&mut buffer, point);
            (None, buffer)
        } else {
            let mut request = Request {
                operation: MEDIA_KEY_SHARE,
                mode: 0,
                handle: 0,
                path: (&raw mut call).cast(),
                path_len: size_of::<Generation>(),
                buffer: *public,
                site,
            };
            let outcome = crate::secret::sink::drive_secret_sink(context, PROVIDER, &mut request);
            if outcome.status != 0 || outcome.error != IoError::OK {
                return outcome;
            }
            (Some(outcome.value), request.buffer)
        };
        let registry = &crate::media::run_state(grants).agreements;
        let ticket = registry.new_share().unwrap_or_else(|| {
            hirsel_rt_kernel::run_stop::raise(hirsel_rt_kernel::run_stop::Stop::from_static(
                b"key share count overflow",
            ))
        });
        let tape = crate::media::Origin::new(origin.unwrap_or(0), origin.is_some(), &charge);
        // A virtual share is named within its unit, by its charge's admission
        // number: no count in a recording is run-wide.
        let origin = origin.map_or_else(|| (0, tape.admitted()), |ordinal| (1, ordinal));
        (*public).len = buffer.len;
        let value = crate::media::hold(Share {
            key: call.key,
            ticket: RegistryTicket::new(ticket),
            origin,
            charge: Some(charge),
            tape,
            #[cfg(feature = "record")]
            group,
        });
        Outcome {
            value,
            ..Outcome::default()
        }
    }
}
