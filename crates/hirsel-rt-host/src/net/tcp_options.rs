//! Symmetric TCP options, timestamps, `TcpInfo`, and `SocketCeiling` adapters.
use super::*;
use hirsel_core_net::tcp_options::{
    OPTION_UNSUPPORTED, RECORDING_UNSUPPORTED, RxStampAbi, SocketCeiling, TcpEffectiveOptionsAbi,
    TcpInfoAbi, TcpOptionUpdate, TcpOptionsAbi, TxStampAbi, validate_tcp_option_update,
    validate_tcp_options,
};

/// Extension request for TCP options/info/timestamp calls on served ports.
/// `network` is the leading `#[repr(C)]` prefix so `call_until`, `authorize`, and
/// `NetworkRequest` casts operate identically to `CONNECT`/`LISTEN`/`RECV_BOUNDED`.
#[repr(C)]
pub struct TcpOptionRequest {
    pub network: NetworkRequest,
    pub options: TcpOptionsAbi,
    pub update_kind: u8,
    pub has_stamp_clock: bool,
    pub update_a0: u32,
    pub update_a1: u32,
    pub update_a2: u32,
    pub stamp_clock_id: u64,
    pub effective_out: *mut TcpEffectiveOptionsAbi,
    pub info_out: *mut TcpInfoAbi,
    pub rx_stamp_out: *mut RxStampAbi,
    pub tx_stamp_out: *mut TxStampAbi,
}

#[inline]
fn is_sim_world_net(provider: &Provider) -> bool {
    #[cfg(feature = "sim-world")]
    {
        crate::sim_world::owns_net(provider)
    }
    #[cfg(not(feature = "sim-world"))]
    {
        let _ = provider;
        false
    }
}

/// Resolve `Stamps.clock` capability word to its logical virtual clock ID, or signal withdrawal.
unsafe fn resolve_stamp_clock(
    context: *mut Context,
    has_stamps: bool,
    clock_word: u64,
    site: u64,
) -> Result<(bool, u64), Outcome> {
    if !has_stamps || clock_word == 0 {
        return Ok((false, 0));
    }
    // SAFETY: caller holds a live Clock capability word inside `Stamps`.
    unsafe {
        let clock_provider = *hirsel_core_capability_provider(context, clock_word);
        let clock_handle = hirsel_core_capability_handle(context, clock_word);
        if hirsel_rt_kernel::cell::owns(&clock_provider) {
            match crate::port::clock_id(&clock_provider, clock_handle) {
                Some(cid) => Ok((true, cid)),
                None => Err(crate::provider::withdrawn(context, site)),
            }
        } else {
            Ok((false, 0))
        }
    }
}

#[inline]
pub(crate) fn other_code(code: u32) -> Outcome {
    Outcome {
        error: IoError { tag: 8, code },
        ..Outcome::default()
    }
}

/// True iff the running task belongs to a live recording/replaying tape unit
/// (false for unrecorded runs and `Side::Opaque` units).
#[inline]
pub(crate) fn recording_active(provider: Option<&Provider>) -> bool {
    #[cfg(feature = "record")]
    {
        if crate::recording::active() {
            return true;
        }
        if provider.is_some_and(hirsel_rt_kernel::recording::owns) {
            return true;
        }
    }
    let _ = provider;
    false
}

/// # Safety
/// `rules_id` is zero or a live `Rules` handle for this run.
pub(crate) unsafe fn udp_rules_id(
    rules_id: u64,
    recv_bytes: u32,
    send_bytes: u32,
    busy_poll_us: u32,
    stamps: Option<hirsel_core_net::tcp_options::TimestampConfig>,
) -> Option<u64> {
    if rules_id == 0 {
        return None;
    }
    let rules_ref = unsafe { Rules::from_handle(rules_id) };
    if let Some(ceiling) = rules_ref.ceiling()
        && !ceiling.permits_udp(recv_bytes, send_bytes, busy_poll_us, stamps)
    {
        return None;
    }
    Some(std::ptr::from_ref(rules_ref) as u64)
}

/// # Safety
/// Live `net_narrow_begin` builder.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_narrow_ceiling(
    _context: *mut Context,
    builder: u64,
    max_recv_bytes: u32,
    max_send_bytes: u32,
    max_busy_poll_us: u32,
    flags: u8,
    allowed_dscp: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: builder came from hirsel_core_net_narrow_begin and has not ended.
    let builder = unsafe { &mut *(builder as *mut Narrowing) };
    match SocketCeiling::from_abi(
        max_recv_bytes,
        max_send_bytes,
        max_busy_poll_us,
        flags,
        allowed_dscp,
    ) {
        Some(ceiling) => builder.ceilings.push(ceiling),
        None => builder.invalid = true,
    }
    Outcome::default()
}

/// # Safety
/// Live run, typed Net grant, pinned `TcpOptionsAbi` (`[u64; 6]`), optional Clock, and site.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_connect_with(
    context: *mut Context,
    n: u64,
    family: u8,
    hi: u64,
    lo: u64,
    port: u16,
    opts_ptr: *const TcpOptionsAbi,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    // SAFETY: caller pins opts_ptr for the duration of the call.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let abi = opts_ptr.read();
        let Some((opts, stamp_clock)) = abi.decode() else {
            return other_code(libc::EINVAL as u32);
        };
        if !validate_tcp_options(&opts) {
            return other_code(libc::EINVAL as u32);
        }
        let (has_stamp_clock, stamp_clock_id) =
            match resolve_stamp_clock(context, opts.stamps.is_some(), stamp_clock, site) {
                Ok(v) => v,
                Err(withdrawn) => return withdrawn,
            };
        let provider = *hirsel_core_capability_provider(context, n);
        let handle = hirsel_core_capability_handle(context, n);
        if !crate::port::grant_live(&provider, handle) {
            return crate::provider::withdrawn(context, site);
        }
        let ceiling = Rules::from_handle(rule_view(&provider, handle)).ceiling();
        if let Some(ceiling) = ceiling
            && !ceiling.permits_tcp(&opts)
        {
            return DENIED;
        }
        let served = hirsel_rt_kernel::cell::owns(&provider);
        let sim_world = is_sim_world_net(&provider);
        if !served {
            if !sim_world && opts.is_default() {
                return hirsel_core_host_connect(
                    context,
                    n,
                    family,
                    hi,
                    lo,
                    port,
                    until_kind,
                    clock,
                    deadline_ns,
                    site,
                );
            }
            if recording_active(Some(&provider)) {
                return other_code(RECORDING_UNSUPPORTED);
            }
            if !crate::os::is_os_provider(&provider) && !sim_world {
                return other_code(OPTION_UNSUPPORTED);
            }
        }
        open_with_provider(
            context,
            CONNECT_WITH,
            served,
            n,
            family,
            hi,
            lo,
            port,
            abi,
            (has_stamp_clock, stamp_clock_id),
            until_kind,
            clock,
            deadline_ns,
            0,
            ceiling,
            site,
        )
        .outcome()
    }
}

/// # Safety
/// Live run, typed Net grant, pinned `TcpOptionsAbi` (`[u64; 6]`), and site.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_listen_with(
    context: *mut Context,
    n: u64,
    family: u8,
    hi: u64,
    lo: u64,
    port: u16,
    backlog: u16,
    opts_ptr: *const TcpOptionsAbi,
    site: u64,
) -> AddressOutcome {
    // SAFETY: caller pins opts_ptr for the duration of the call.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let fail = |o| AddressOutcome::new(o, Address::default());
        let abi = opts_ptr.read();
        let Some((opts, stamp_clock)) = abi.decode() else {
            return fail(other_code(libc::EINVAL as u32));
        };
        if !validate_tcp_options(&opts) {
            return fail(other_code(libc::EINVAL as u32));
        }
        let (has_stamp_clock, stamp_clock_id) =
            match resolve_stamp_clock(context, opts.stamps.is_some(), stamp_clock, site) {
                Ok(v) => v,
                Err(withdrawn) => return fail(withdrawn),
            };
        let provider = *hirsel_core_capability_provider(context, n);
        let handle = hirsel_core_capability_handle(context, n);
        if !crate::port::grant_live(&provider, handle) {
            return fail(crate::provider::withdrawn(context, site));
        }
        let ceiling = Rules::from_handle(rule_view(&provider, handle)).ceiling();
        if let Some(ceiling) = ceiling
            && !ceiling.permits_tcp(&opts)
        {
            return fail(DENIED);
        }
        let served = hirsel_rt_kernel::cell::owns(&provider);
        let sim_world = is_sim_world_net(&provider);
        if !served {
            if !sim_world && opts.is_default() {
                return hirsel_core_host_listen(context, n, family, hi, lo, port, backlog, site);
            }
            if recording_active(Some(&provider)) {
                return fail(other_code(RECORDING_UNSUPPORTED));
            }
            if !crate::os::is_os_provider(&provider) && !sim_world {
                return fail(other_code(OPTION_UNSUPPORTED));
            }
        }
        open_with_provider(
            context,
            LISTEN_WITH,
            served,
            n,
            family,
            hi,
            lo,
            port,
            abi,
            (has_stamp_clock, stamp_clock_id),
            0,
            0,
            0,
            backlog,
            ceiling,
            site,
        )
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn open_with_provider(
    context: *mut Context,
    op: u8,
    served: bool,
    n: u64,
    family: u8,
    hi: u64,
    lo: u64,
    port: u16,
    abi: TcpOptionsAbi,
    stamp_clock: (bool, u64),
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    backlog: u16,
    ceiling: Option<SocketCeiling>,
    site: u64,
) -> AddressOutcome {
    unsafe {
        let address = Address {
            family,
            hi,
            lo,
            port,
        };
        let files = host_file::files(context);
        let mut req = TcpOptionRequest {
            network: NetworkRequest {
                send_tail: ptr::null(),
                address,
                sockets: &raw mut (*files).sockets,
                until: deadline(context, until_kind, clock, deadline_ns),
                backlog,
                connecting: None,
                denial: None,
                public: false,
                direction: 0,
                os: &crate::os_net::OPERATIONS,
                tls: &raw mut (*files).tls_sessions,
                tls_send_pending: false,
                max_receive: 0,
            },
            options: abi,
            update_kind: 0,
            has_stamp_clock: stamp_clock.0,
            update_a0: 0,
            update_a1: 0,
            update_a2: 0,
            stamp_clock_id: stamp_clock.1,
            effective_out: ptr::null_mut(),
            info_out: ptr::null_mut(),
            rx_stamp_out: ptr::null_mut(),
            tx_stamp_out: ptr::null_mut(),
        };
        let mut request = Request {
            operation: op,
            mode: 0,
            handle: hirsel_core_capability_handle(context, n),
            path: (&raw mut req).cast(),
            path_len: size_of::<TcpOptionRequest>(),
            buffer: empty_buffer(),
            site,
        };
        let provider = hirsel_core_capability_provider(context, n);
        let mut issue = |cand_port| {
            request.mode =
                u8::from(served && op == LISTEN_WITH && address.port == 0 && cand_port != 0);
            req.network.address.port = cand_port;
            hirsel_core_host(context, provider, &mut request)
        };
        let outcome = if served && op == LISTEN_WITH && port == 0 {
            let handle = hirsel_core_capability_handle(context, n);
            let mut outcome = DENIED;
            let mut attempted = false;
            for candidate in listen_ports(handle, address).candidates(hi ^ lo) {
                attempted = true;
                outcome = issue(candidate);
                if outcome.status != 0 || outcome.error.tag != 4 {
                    break;
                }
            }
            if attempted { outcome } else { issue(0) }
        } else {
            issue(port)
        };
        addr::count_own_address(
            &*files,
            &*provider,
            &req.network,
            &outcome,
            served,
            request.handle,
        );
        if outcome.status == 0 && outcome.error == IoError::OK {
            let origin = if op == CONNECT_WITH {
                TcpOrigin::Connected(address)
            } else {
                TcpOrigin::Listener(req.network.address.port)
            };
            (*files).tcp_routes.insert(
                outcome.value,
                TcpRoute {
                    provider: *provider,
                    origin,
                    ceiling,
                },
            );
        }
        AddressOutcome::new(outcome, req.network.address)
    }
}

unsafe fn non_served_recording_provider(context: *mut Context, key: u64) -> Option<Provider> {
    unsafe {
        let files = host_file::files(context);
        if let Some(route) = (*files).tcp_routes.get(&(key & !3)) {
            return Some(route.provider);
        }
        #[cfg(feature = "record")]
        if let Some(tape) = (*files).net_tape {
            return Some(tape.provider);
        }
        (!(*context).run.is_null()).then(|| *(*(*context).run).provider)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn served_socket_op(
    context: *mut Context,
    provider: Provider,
    op: u8,
    key: u64,
    buffer: Buffer,
    max_receive: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    update: (u8, u32, u32, u32),
    effective_out: *mut TcpEffectiveOptionsAbi,
    info_out: *mut TcpInfoAbi,
    rx_stamp_out: *mut RxStampAbi,
    site: u64,
) -> (Outcome, usize) {
    unsafe {
        let files = host_file::files(context);
        let mut req = TcpOptionRequest {
            network: NetworkRequest {
                send_tail: ptr::null(),
                address: Address::default(),
                sockets: &raw mut (*files).sockets,
                until: deadline(context, until_kind, clock, deadline_ns),
                backlog: 0,
                connecting: None,
                denial: None,
                public: false,
                direction: (key & 3) as u8,
                os: &crate::os_net::OPERATIONS,
                tls: &raw mut (*files).tls_sessions,
                tls_send_pending: false,
                max_receive,
            },
            options: TcpOptionsAbi::default(),
            update_kind: update.0,
            has_stamp_clock: false,
            update_a0: update.1,
            update_a1: update.2,
            update_a2: update.3,
            stamp_clock_id: 0,
            effective_out,
            info_out,
            rx_stamp_out,
            tx_stamp_out: ptr::null_mut(),
        };
        let mut request = Request {
            operation: op,
            mode: 0,
            handle: key,
            path: (&raw mut req).cast(),
            path_len: size_of::<TcpOptionRequest>(),
            buffer,
            site,
        };
        let outcome = hirsel_core_host(context, &provider, &mut request);
        (outcome, request.buffer.len)
    }
}

/// # Safety
/// Live socket key from this run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_tcp_set_option(
    context: *mut Context,
    key: u64,
    kind: u8,
    a0: u32,
    a1: u32,
    a2: u32,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let Some(update) = TcpOptionUpdate::decode_abi(kind, a0, a1, a2) else {
            return other_code(libc::EINVAL as u32);
        };
        if !validate_tcp_option_update(update) {
            return other_code(libc::EINVAL as u32);
        }
        let files = host_file::files(context);
        if let Some(route) = (*files).tcp_routes.get(&(key & !3))
            && let Some(ceiling) = route.ceiling
            && !ceiling.permits_tcp_update(update)
        {
            return DENIED;
        }
        if let Some(provider) = served_socket(context, key) {
            if !crate::port::socket_live(&provider, key) {
                return crate::provider::withdrawn(context, site);
            }
            return served_socket_op(
                context,
                provider,
                TCP_SET_OPTION,
                key,
                empty_buffer(),
                0,
                0,
                0,
                0,
                (kind, a0, a1, a2),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                site,
            )
            .0;
        }
        let candidate = non_served_recording_provider(context, key);
        if recording_active(candidate.as_ref()) {
            return other_code(RECORDING_UNSUPPORTED);
        }
        let Some(provider) =
            candidate.filter(|p| crate::os::is_os_provider(p) || is_sim_world_net(p))
        else {
            return other_code(OPTION_UNSUPPORTED);
        };
        served_socket_op(
            context,
            provider,
            TCP_SET_OPTION,
            key,
            empty_buffer(),
            0,
            0,
            0,
            0,
            (kind, a0, a1, a2),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            site,
        )
        .0
    }
}

/// # Safety
/// Live read half key from this run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_tcp_quick_ack(
    context: *mut Context,
    key: u64,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let files = host_file::files(context);
        if let Some(route) = (*files).tcp_routes.get(&(key & !3))
            && let Some(ceiling) = route.ceiling
            && !ceiling.permits_tcp_update(TcpOptionUpdate::QuickAck)
        {
            return DENIED;
        }
        if let Some(provider) = served_socket(context, key) {
            if !crate::port::socket_live(&provider, key) {
                return crate::provider::withdrawn(context, site);
            }
            return served_socket_op(
                context,
                provider,
                TCP_QUICK_ACK,
                key,
                empty_buffer(),
                0,
                0,
                0,
                0,
                (0, 0, 0, 0),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                site,
            )
            .0;
        }
        let candidate = non_served_recording_provider(context, key);
        if recording_active(candidate.as_ref()) {
            return other_code(RECORDING_UNSUPPORTED);
        }
        let Some(provider) =
            candidate.filter(|p| crate::os::is_os_provider(p) || is_sim_world_net(p))
        else {
            return other_code(OPTION_UNSUPPORTED);
        };
        served_socket_op(
            context,
            provider,
            TCP_QUICK_ACK,
            key,
            empty_buffer(),
            0,
            0,
            0,
            0,
            (0, 0, 0, 0),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            site,
        )
        .0
    }
}

/// # Safety
/// Live socket key and writable 48-byte `TcpEffectiveOptionsAbi` out slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_tcp_options(
    context: *mut Context,
    key: u64,
    out: *mut TcpEffectiveOptionsAbi,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        if let Some(provider) = served_socket(context, key) {
            if !crate::port::socket_live(&provider, key) {
                return crate::provider::withdrawn(context, site);
            }
            return served_socket_op(
                context,
                provider,
                TCP_OPTIONS,
                key,
                empty_buffer(),
                0,
                0,
                0,
                0,
                (0, 0, 0, 0),
                out,
                ptr::null_mut(),
                ptr::null_mut(),
                site,
            )
            .0;
        }
        let candidate = non_served_recording_provider(context, key);
        if recording_active(candidate.as_ref()) {
            return other_code(RECORDING_UNSUPPORTED);
        }
        let Some(provider) =
            candidate.filter(|p| crate::os::is_os_provider(p) || is_sim_world_net(p))
        else {
            return other_code(OPTION_UNSUPPORTED);
        };
        served_socket_op(
            context,
            provider,
            TCP_OPTIONS,
            key,
            empty_buffer(),
            0,
            0,
            0,
            0,
            (0, 0, 0, 0),
            out,
            ptr::null_mut(),
            ptr::null_mut(),
            site,
        )
        .0
    }
}

pub(super) unsafe fn served_info_op(
    context: *mut Context,
    provider: Provider,
    op: u8,
    key: u64,
    out: *mut TcpInfoAbi,
    site: u64,
) -> Outcome {
    unsafe {
        served_socket_op(
            context,
            provider,
            op,
            key,
            empty_buffer(),
            0,
            0,
            0,
            0,
            (0, 0, 0, 0),
            ptr::null_mut(),
            out,
            ptr::null_mut(),
            site,
        )
        .0
    }
}

unsafe fn query_info(
    context: *mut Context,
    op: u8,
    key: u64,
    out: *mut TcpInfoAbi,
    site: u64,
) -> Outcome {
    unsafe { super::tcp_info::query_socket_info(context, op, key, out, site) }
}

/// # Safety
/// Live socket key and writable 104-byte `TcpInfoAbi` out slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_info(
    context: *mut Context,
    key: u64,
    out: *mut TcpInfoAbi,
    site: u64,
) -> Outcome {
    unsafe { query_info(context, TCP_INFO, key, out, site) }
}

/// # Safety
/// Live read half key and writable 104-byte `TcpInfoAbi` out slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_read_info(
    context: *mut Context,
    key: u64,
    out: *mut TcpInfoAbi,
    site: u64,
) -> Outcome {
    unsafe { query_info(context, READ_INFO, key, out, site) }
}

/// # Safety
/// Live write half key and writable 104-byte `TcpInfoAbi` out slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_write_info(
    context: *mut Context,
    key: u64,
    out: *mut TcpInfoAbi,
    site: u64,
) -> Outcome {
    unsafe { query_info(context, WRITE_INFO, key, out, site) }
}

/// # Safety
/// Live read half, writable Bytes carrier, optional Clock, and writable 16-byte `RxStampAbi` out slot.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_recv_stamped(
    context: *mut Context,
    key: u64,
    operand: *mut Buffer,
    max_receive: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    stamp_out: *mut RxStampAbi,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        stamp_out.write(RxStampAbi::encode(None));
        if let Some(provider) = served_socket(context, key) {
            if !crate::port::socket_live(&provider, key) {
                return crate::provider::withdrawn(context, site);
            }
            let mut buffer = *operand;
            let max = usize::try_from(max_receive).unwrap_or(usize::MAX);
            buffer.capacity = buffer.capacity.min(buffer.len.saturating_add(max));
            let (outcome, new_len) = served_socket_op(
                context,
                provider,
                RECV_STAMPED,
                key,
                buffer,
                max_receive,
                until_kind,
                clock,
                deadline_ns,
                (0, 0, 0, 0),
                ptr::null_mut(),
                ptr::null_mut(),
                stamp_out,
                site,
            );
            (*operand).len = new_len;
            return outcome;
        }
        let files = host_file::files(context);
        if super::tcp_info::recording_active_for(files, Some(key)) {
            return other_code(RECORDING_UNSUPPORTED);
        }
        #[cfg(feature = "sim-world")]
        if (*files).sim_sockets.contains_key(&(key & !3)) {
            let mut buffer = *operand;
            let max = usize::try_from(max_receive).unwrap_or(usize::MAX);
            buffer.capacity = buffer.capacity.min(buffer.len.saturating_add(max));
            let (outcome, new_len) = served_socket_op(
                context,
                crate::sim_world::net_provider(),
                RECV_STAMPED,
                key,
                buffer,
                max_receive,
                until_kind,
                clock,
                deadline_ns,
                (0, 0, 0, 0),
                ptr::null_mut(),
                ptr::null_mut(),
                stamp_out,
                site,
            );
            (*operand).len = new_len;
            return outcome;
        }
        if (*files).exec_pipes.contains_key(&key)
            || (*files).datagrams.contains_key(&key)
            || crate::udp_net::is_socket(key)
            || crate::exec_runtime::is_proc(key)
            || shared::is_shared(key)
            || (*files).tls_sessions.contains_key(&(key & !3))
        {
            return other_code(libc::EINVAL as u32);
        }
        let has_rx_stamps = (*files)
            .sockets
            .tcp_options(key)
            .and_then(|opts| opts.stamps)
            .is_some_and(|stamps| stamps.mask.rx);
        if !has_rx_stamps {
            return other_code(libc::EINVAL as u32);
        }
        let provider = socket_provider(context, key);
        if !crate::os::is_os_provider(&provider) {
            return other_code(OPTION_UNSUPPORTED);
        }
        let mut buffer = *operand;
        let max = usize::try_from(max_receive).unwrap_or(usize::MAX);
        buffer.capacity = buffer.capacity.min(buffer.len.saturating_add(max));
        let (outcome, new_len) = served_socket_op(
            context,
            provider,
            RECV_STAMPED,
            key,
            buffer,
            max_receive,
            until_kind,
            clock,
            deadline_ns,
            (0, 0, 0, 0),
            ptr::null_mut(),
            ptr::null_mut(),
            stamp_out,
            site,
        );
        (*operand).len = new_len;
        outcome
    }
}

/// # Safety
/// Live shared receive, member name, and writable 104-byte `TcpInfoAbi` out slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_info(
    context: *mut Context,
    shared: u64,
    name: u64,
    out: *mut TcpInfoAbi,
    site: u64,
) -> Outcome {
    unsafe { super::tcp_info::query_shared_info(context, shared, name, out, site) }
}

/// `net.narrow`'s list in progress (NET-6): the parent Net, the rules read so
/// far, and whether one was invalid. The emitted loop begins, adds each rule and
/// ends with no other operation between, so a builder never outlives its call.
pub(crate) struct Narrowing {
    net: u64,
    rules: Vec<GrantRule>,
    ceilings: Vec<hirsel_core_net::tcp_options::SocketCeiling>,
    invalid: bool,
}

/// # Safety
/// Live run and typed Net grant.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_narrow_begin(
    _context: *mut Context,
    net: u64,
    _site: u64,
) -> Outcome {
    let builder = Box::new(Narrowing {
        net,
        rules: Vec::new(),
        ceilings: Vec::new(),
        invalid: false,
    });
    Outcome {
        value: Box::into_raw(builder) as u64,
        ..Outcome::default()
    }
}

/// Adds one rule of the list; `None` is a rule that is not valid.
///
/// # Safety
/// `builder` came from `hirsel_core_net_narrow_begin` and has not ended.
pub(crate) unsafe fn narrow_add(builder: u64, rule: Option<GrantRule>) -> Outcome {
    // SAFETY: forwarded caller contract.
    let builder = unsafe { &mut *(builder as *mut Narrowing) };
    match rule {
        Some(rule) => builder.rules.push(rule),
        None => builder.invalid = true,
    }
    Outcome::default()
}

/// # Safety
/// Live run; `builder` came from `hirsel_core_net_narrow_begin` and has not ended.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_narrow_end(
    context: *mut Context,
    builder: u64,
    site: u64,
) -> Outcome {
    // SAFETY: the emitted loop ends each builder exactly once.
    let builder = unsafe { Box::from_raw(builder as *mut Narrowing) };
    if builder.invalid {
        return DENIED;
    }
    unsafe {
        narrow(
            context,
            builder.net,
            &builder.rules,
            &builder.ceilings,
            site,
        )
    }
}
