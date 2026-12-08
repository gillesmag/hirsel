//! PQ exchanges require a live OS Random. A recorder or virtual provider is
//! refused before allocating a key or appending any bytes to the caller.
#[cfg(feature = "record")]
use super::Resource;
use super::{
    Payment,
    schedule::{Schedule, admit, owned, refusal, track},
    take,
};
use crate::secret::key::{KEY_DENIED, KEY_INVALID, key_capacity, key_error};
use hirsel_core_net::{
    packet_epoch::{IssueError, SCHEDULE_CHARGE, traffic_profile},
    pq_exchange::{self as pq, ClientOffer, ExchangeError, HandshakeIkm},
    tls_kdf::Side,
};
use hirsel_rt_kernel::{
    Context,
    provider::{Buffer, Outcome},
};

struct Held<T>(T, Payment);

#[cfg(feature = "record")]
impl Resource for Held<ClientOffer> {
    const TAG: u8 = 13;
}
#[cfg(feature = "record")]
impl Resource for Held<HandshakeIkm> {
    const TAG: u8 = 14;
}

fn exchange_error(error: ExchangeError) -> Outcome {
    match error {
        ExchangeError::Invalid => key_error(KEY_INVALID),
        ExchangeError::Capacity { need, available } => key_capacity(need, available),
        ExchangeError::Provider => {
            hirsel_rt_kernel::run_stop::stop_static(b"PQ exchange provider failed")
        }
    }
}

unsafe fn begin(
    context: *mut Context,
    group: u64,
    random: u64,
    peer: Option<&[u8]>,
    out: &mut Buffer,
    _site: u64,
) -> Outcome {
    unsafe { hirsel_rt_kernel::process::deny_describe_capability(context) };
    #[cfg(feature = "record")]
    if hirsel_rt_kernel::tasks::running::current_group().is_some() {
        return key_error(KEY_DENIED);
    }
    let provider = unsafe { &*crate::entry::hirsel_core_capability_provider(context, random) };
    if !crate::os::is_os_provider(provider) {
        return key_error(KEY_DENIED);
    }
    let Some(group) = pq::group_from_case(group) else {
        return key_error(KEY_INVALID);
    };
    if peer.is_some_and(|p| p.len() != pq::share_len(group, Side::Client)) {
        return key_error(KEY_INVALID);
    }
    let (side, requested) = if peer.is_some() {
        (Side::Server, pq::IKM_CHARGE)
    } else {
        (Side::Client, pq::offer_charge(group))
    };
    let need = pq::share_len(group, side);
    let spare = out.capacity - out.len;
    if spare < need {
        return key_capacity(need, spare);
    }
    let context = unsafe { &*context };
    let charge = match admit(context, requested) {
        Ok(c) => c,
        Err(available) => return key_capacity(requested as usize, available as usize),
    };
    // Only the provider's public result crosses back to the guest. The
    // uninitialized spare buffer is written once after a successful exchange.
    let result = unsafe {
        hirsel_rt_kernel::tasks::on_host_stack(
            false,
            #[cfg(feature = "prof")]
            _site,
            || {
                let mut share = [0; 1568];
                let handle = match peer {
                    None => owned(Held(
                        pq::offer_client(group, &mut share)?,
                        track(context, charge),
                    )),
                    Some(peer) => owned(Held(
                        pq::answer_server(group, peer, &mut share)?,
                        track(context, charge),
                    )),
                };
                crate::secret::key_share::append(out, &share[..need]);
                Ok(handle)
            },
        )
    };
    result.unwrap_or_else(exchange_error)
}

/// # Safety
/// The caller lends a Random and an exclusive output carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_offer_client(
    context: *mut Context,
    group: u64,
    random: u64,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe { begin(context, group, random, None, &mut *out, site) }
}

/// # Safety
/// The caller lends a Random, the peer bytes and a disjoint exclusive output.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_answer_server(
    context: *mut Context,
    group: u64,
    peer: *const Buffer,
    random: u64,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        begin(
            context,
            group,
            random,
            Some(crate::tls::bytes(&*peer)),
            &mut *out,
            site,
        )
    }
}

/// # Safety
/// The caller transfers the live offer and pins the public reply.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_finish_client(
    context: *mut Context,
    offer: u64,
    peer: *const Buffer,
    _site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let Held(state, _offer_payment) = take::<Held<ClientOffer>>(offer);
        let charge = match admit(&*context, pq::IKM_CHARGE) {
            Ok(c) => c,
            Err(available) => return key_capacity(pq::IKM_CHARGE as usize, available as usize),
        };
        let peer = crate::tls::bytes(&*peer);
        match hirsel_rt_kernel::tasks::on_host_stack(
            false,
            #[cfg(feature = "prof")]
            _site,
            || state.finish_client(peer),
        ) {
            Ok(ikm) => owned(Held(ikm, track(&*context, charge))),
            Err(error) => exchange_error(error),
        }
    }
}

/// # Safety
/// The caller transfers the IKM and pins the public hello transcript hash.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_schedule_tls13_pq(
    context: *mut Context,
    profile: u64,
    suite: u64,
    side: u64,
    input: u64,
    hello_hash: *const Buffer,
    _site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let Held(ikm, _ikm_payment) = take::<Held<HandshakeIkm>>(input);
        let Some((format, algorithm)) = traffic_profile(profile, suite) else {
            return refusal(IssueError::Invalid);
        };
        let role = if side == 0 {
            Side::Client
        } else {
            Side::Server
        };
        let charge = match admit(&*context, SCHEDULE_CHARGE) {
            Ok(c) => c,
            Err(available) => {
                return refusal(IssueError::Capacity {
                    requested: SCHEDULE_CHARGE,
                    available,
                });
            }
        };
        let hash = crate::tls::bytes(&*hello_hash);
        match hirsel_rt_kernel::tasks::on_host_stack(
            false,
            #[cfg(feature = "prof")]
            _site,
            || ikm.into_schedule(format, algorithm, role, hash),
        ) {
            Ok(state) => owned(Schedule::new(
                state,
                0,
                true,
                track(&*context, charge),
                [profile as u8, suite as u8],
                side as u8,
            )),
            Err(error) => refusal(error),
        }
    }
}
