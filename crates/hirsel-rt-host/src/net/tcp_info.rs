use super::*;
use hirsel_core_net::tcp_options::{OPTION_UNSUPPORTED, RECORDING_UNSUPPORTED, TcpInfoAbi};
use hirsel_rt_reactor::TcpInfoError;

/// True iff this call must fail closed under tape recording/replay.
///
/// Inside a scheduled unit task (`current_group().is_some()`), `crate::recording::active()`
/// checks `live.recording() || live.replaying()` so `Side::Opaque` units remain unblocked.
/// Outside a unit task (e.g. direct `Tape` runtime fixtures), fall back to `files.net_tape`
/// and the socket route's provider.
#[inline]
pub(super) unsafe fn recording_active_for(files: *mut host_file::Files, key: Option<u64>) -> bool {
    #[cfg(feature = "record")]
    {
        if hirsel_rt_kernel::tasks::current_group().is_some() {
            return crate::recording::active();
        }
        // SAFETY: `files` is the live run's pinned host file registry.
        if unsafe { (*files).net_tape.is_some() } {
            return true;
        }
        if let Some(key) = key
            // SAFETY: `files` is pinned through this call.
            && unsafe { (*files).tcp_routes.get(&(key & !3)) }
                .is_some_and(|route| hirsel_rt_kernel::recording::owns(&route.provider))
        {
            return true;
        }
    }
    let _ = (files, key);
    false
}

unsafe fn native_tcp_info(files: *mut host_file::Files, key: u64, out: *mut TcpInfoAbi) -> Outcome {
    // SAFETY: `files` is pinned for this call and `out` is a writable 104-byte `TcpInfoAbi` slot.
    unsafe {
        #[cfg(feature = "sim-world")]
        if let Some(&sim_id) = (*files).sim_sockets.get(&(key & !3)) {
            return match hirsel_rt_kernel::sim_hooks::net_tcp_info(sim_id) {
                Ok(info) => {
                    out.write(TcpInfoAbi::encode(&info));
                    Outcome::default()
                }
                Err(error) => Outcome {
                    error,
                    ..Outcome::default()
                },
            };
        }
        if (*files).exec_pipes.contains_key(&key)
            || (*files).datagrams.contains_key(&key)
            || crate::udp_net::is_socket(key)
            || crate::exec_runtime::is_proc(key)
            || shared::is_shared(key)
        {
            return other_code(OPTION_UNSUPPORTED);
        }
        match (*files).sockets.tcp_info(key) {
            Ok(info) => {
                out.write(TcpInfoAbi::encode(&info));
                Outcome::default()
            }
            Err(TcpInfoError::Unsupported) => other_code(OPTION_UNSUPPORTED),
            Err(TcpInfoError::Os(errno)) => crate::os_net::error(errno),
        }
    }
}

/// # Safety
/// Live run context, socket or directional half key, and writable 104-byte `TcpInfoAbi` out slot.
pub(super) unsafe fn query_socket_info(
    context: *mut Context,
    op: u8,
    key: u64,
    out: *mut TcpInfoAbi,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded caller contract.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let files = host_file::files(context);
        if let Some(provider) = served_socket(context, key) {
            if (*files).exec_pipes.contains_key(&key)
                || (*files).unix_served.contains_key(&(key & !3))
                || crate::port::exec_port(&provider)
            {
                return other_code(OPTION_UNSUPPORTED);
            }
            if !crate::port::socket_live(&provider, key) {
                return crate::provider::withdrawn(context, site);
            }
            return tcp_options::served_info_op(context, provider, op, key, out, site);
        }
        if recording_active_for(files, Some(key)) {
            return other_code(RECORDING_UNSUPPORTED);
        }
        native_tcp_info(files, key, out)
    }
}

/// Lookup checks read members first, then lent writers by `name`; returns `Other(ENOENT)`
/// if absent, `Other(OPTION_UNSUPPORTED)` for non-TCP streams, and fails closed with
/// `Other(RECORDING_UNSUPPORTED)` under active recording/replay before any `getsockopt`.
///
/// # Safety
/// Live run context, live `SharedReceive` carrier, and writable 104-byte `TcpInfoAbi` out slot.
pub(super) unsafe fn query_shared_info(
    context: *mut Context,
    shared: u64,
    name: u64,
    out: *mut TcpInfoAbi,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded caller contract.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let (files, target) = shared::info_target(shared, name);
        match target {
            Some(shared::SharedInfoTarget::Served {
                provider,
                carrier,
                op,
            }) => {
                if (*files).exec_pipes.contains_key(&carrier)
                    || (*files).unix_served.contains_key(&(carrier & !3))
                    || crate::port::exec_port(&provider)
                {
                    return other_code(OPTION_UNSUPPORTED);
                }
                if !crate::port::socket_live(&provider, carrier) {
                    return crate::provider::withdrawn(context, site);
                }
                tcp_options::served_info_op(context, provider, op, carrier, out, site)
            }
            Some(shared::SharedInfoTarget::Native { carrier }) => {
                if recording_active_for(files, Some(carrier)) {
                    return other_code(RECORDING_UNSUPPORTED);
                }
                native_tcp_info(files, carrier, out)
            }
            None => {
                if recording_active_for(files, None) {
                    return other_code(RECORDING_UNSUPPORTED);
                }
                crate::os_net::error(libc::ENOENT)
            }
        }
    }
}
