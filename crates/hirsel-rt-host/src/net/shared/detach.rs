//! Detaching live plain TCP halves from `SharedReceive` (`NET-20`).
//!
//! `shared_detach_reader` cancels any in-flight receive (including Linux `io_uring`
//! multishot `RecvMulti`), waits for its terminal completion, appends all untaken
//! buffered/in-flight bytes in exact stream order into `residual`, and returns the
//! live `ReadHalf` (preserving its `TcpOptions`, `TcpKernelCharge`, and stamp state)
//! — or closes the half and returns the terminal `NetError` when the member has
//! already reached EOF or error.
//!
//! `shared_detach_writer` detaches a lent plain TCP `WriteHalf` without closing it.
use super::*;
use hirsel_core_net::tcp_options::{OPTION_UNSUPPORTED, RECORDING_UNSUPPORTED};
use hirsel_rt_reactor::SharedDetached;

/// Pinned request extension for `SHARED_DETACH_READER` when awaiting `io_uring`
/// multishot receive cancellation through `OsProvider`.
#[repr(C)]
struct DetachRequest {
    network: NetworkRequest,
    set: *mut Set,
    name: u64,
    source: u64,
    residual: Vec<u8>,
    detached: Option<SharedDetached>,
    last_closed: bool,
    started: bool,
}

static DETACH_OPERATIONS: crate::os_net::Operations = crate::os_net::Operations {
    bind_resolver: None,
    step: detach_step,
    abort: detach_abort,
    adopt_listener: crate::os_net::no_listener,
};

unsafe fn detach_step(request: *mut Request, token: u64, first: bool) -> Step {
    // SAFETY: `hirsel_core_host_shared_detach_reader` pins `DetachRequest`, `Set`,
    // and the run's socket registry until delivery or abort.
    unsafe {
        let req = &mut *request;
        let detach = &mut *req.path.cast_mut().cast::<DetachRequest>();
        let sockets = &mut *detach.network.sockets;
        let key = detach.source;
        if !first {
            sockets.disarm(key, false);
        }
        let ready = if first {
            detach.started = true;
            sockets.shared_detach_reader_begin(key)
        } else {
            sockets.shared_detach_reader_ready(key)
        };
        if !ready {
            if let Err(e) = sockets.arm(key, false, token) {
                return Step {
                    outcome: crate::os_net::error(e.raw_os_error().unwrap_or(libc::EIO)),
                    ..Step::default()
                };
            }
            #[expect(clippy::unwrap_used, reason = "arm created or found the run's poller")]
            hirsel_rt_kernel::tasks::attach_net(detach.network.sockets, sockets.poller().unwrap());
            if !sockets.shared_detach_reader_ready(key) {
                return Step {
                    kind: STEP_PENDING,
                    ..Step::default()
                };
            }
            sockets.disarm(key, false);
        }
        let (outcome, last_closed) = sockets.shared_detach_reader_finish(key, &mut detach.residual);
        detach.detached = Some(outcome);
        detach.last_closed = last_closed;
        Step {
            kind: STEP_DONE,
            outcome: Outcome::default(),
            deadline_ns: 0,
        }
    }
}

unsafe fn detach_abort(request: *mut Request, _token: u64, reason: u8) -> Outcome {
    // SAFETY: `DetachRequest` and `Set` stay pinned through abort.
    unsafe {
        let req = &*request;
        let detach = &mut *req.path.cast_mut().cast::<DetachRequest>();
        let sockets = &mut *detach.network.sockets;
        sockets.disarm(detach.source, false);
        if let Some(member) = (*detach.set).members.remove(&detach.name) {
            release((*detach.set).files, member.carrier);
        }
        crate::os_net::signal(if reason == ABORT_CANCEL { 7 } else { 6 })
    }
}

/// Append `bytes` to a caller-owned `mut Bytes` carrier, growing or allocating
/// through Hirsel's task-heap admission boundary when spare capacity is smaller.
///
/// # Safety
/// `context` is the running task's context and `dst` is an exclusively lent `Bytes` carrier.
pub(super) unsafe fn append_residual(
    context: *mut Context,
    dst: *mut Buffer,
    bytes: &[u8],
    site: u64,
) -> Result<(), Outcome> {
    if bytes.is_empty() {
        return Ok(());
    }
    // SAFETY: `dst` is exclusively borrowed by this call.
    unsafe {
        let cur = (*dst).appendable();
        let need = cur.len.checked_add(bytes.len());
        if let Some(need) = need
            && need <= cur.capacity
        {
            ptr::copy_nonoverlapping(bytes.as_ptr(), cur.data.add(cur.len), bytes.len());
            (*dst).len = need;
            return Ok(());
        }
        let ctx = &*context;
        let new_charge = need.and_then(|n| hirsel_core_layout::charge::seq(n as u64, 1));
        if cur.capacity == 0 {
            match hirsel_rt_kernel::block::allocate(
                ctx,
                ctx.current.payer(),
                new_charge,
                need.unwrap_or(usize::MAX),
                8,
                hirsel_rt_kernel::block::PLAIN,
            ) {
                Ok(data) => {
                    if cur.len != 0 && !cur.data.is_null() {
                        ptr::copy_nonoverlapping(cur.data, data.as_ptr(), cur.len);
                    }
                    ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        data.as_ptr().add(cur.len),
                        bytes.len(),
                    );
                    *dst = Buffer {
                        data: data.as_ptr(),
                        len: cur.len + bytes.len(),
                        capacity: cur.len + bytes.len(),
                    };
                    Ok(())
                }
                Err(capacity) => {
                    hirsel_rt_kernel::causes::record_capacity(&mut *context, capacity, site);
                    Err(Outcome::CANCELLED)
                }
            }
        } else {
            let old_charge = hirsel_core_layout::charge::seq(cur.capacity as u64, 1).unwrap_or(0);
            let target = need.unwrap_or(usize::MAX);
            match hirsel_rt_kernel::growth::grow_cold(
                ctx,
                dst.cast(),
                target,
                8,
                1,
                new_charge.unwrap_or(0),
                target as u64,
                cur.len,
                old_charge,
                new_charge.is_none(),
                hirsel_rt_kernel::block::PLAIN,
            ) {
                Ok(_) => {
                    ptr::copy_nonoverlapping(bytes.as_ptr(), (*dst).data.add(cur.len), bytes.len());
                    (*dst).len = cur.len + bytes.len();
                    Ok(())
                }
                Err(capacity) => {
                    hirsel_rt_kernel::causes::record_capacity(&mut *context, capacity, site);
                    Err(Outcome::CANCELLED)
                }
            }
        }
    }
}

unsafe fn check_wait_entry(context: *mut Context, site: u64) -> Option<Outcome> {
    // SAFETY: running task's context.
    unsafe {
        hirsel_rt_kernel::tasks::before_provider_entry();
        if hirsel_rt_kernel::tasks::check_cancel(context, site) != 0 {
            return Some(Outcome::CANCELLED);
        }
    }
    None
}

unsafe fn is_plain_tcp_route(files: *mut host_file::Files, base: u64) -> Option<TcpRoute> {
    // SAFETY: the run pins its files.
    unsafe {
        if (*files).tls_sessions.contains_key(&base) || (*files).tls_writes.contains_key(&base) {
            return None;
        }
        (*files).tcp_routes.get(&base).copied().filter(|route| {
            matches!(
                route.origin,
                TcpOrigin::Connected(_) | TcpOrigin::Accepted(_)
            )
        })
    }
}

/// Detach a plain TCP `ReadHalf` from `SharedReceive` without closing it.
///
/// Cancels any active receive (including Linux `io_uring` multishot `RecvMulti`),
/// awaits its terminal completion, appends all untaken buffered/in-flight bytes
/// in exact stream order into `residual`, and returns the live `ReadHalf` (or
/// releases it and returns the terminal `NetError` if already at EOF/error).
///
/// # Safety
/// Live task context, live exclusively-borrowed `SharedReceive`, and live
/// exclusively-borrowed `Bytes` carrier for `residual`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_detach_reader(
    context: *mut Context,
    shared: u64,
    name: u64,
    residual: *mut Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: caller upholds live context, set, and `residual` carrier.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let set = set_of(shared);
        let files = set.files;
        let Some(member) = set.members.get(&name) else {
            if crate::net::tcp_info::recording_active_for(files, None) {
                return other_code(RECORDING_UNSUPPORTED);
            }
            if let Some(cancelled) = check_wait_entry(context, site) {
                return cancelled;
            }
            return crate::os_net::error(libc::ENOENT);
        };
        let carrier = member.carrier;
        let base = carrier & !3;
        if let Some(reader) = member.served.as_ref() {
            if (*files).unix_served.contains_key(&base)
                || (*files).exec_pipes.contains_key(&carrier)
                || (*files).tls_writes.contains_key(&base)
                || tls_stream(context, carrier)
                || crate::port::exec_port(&reader.provider())
            {
                if let Some(cancelled) = check_wait_entry(context, site) {
                    return cancelled;
                }
                return other_code(OPTION_UNSUPPORTED);
            }
            if let Some(cancelled) = check_wait_entry(context, site) {
                return cancelled;
            }
            return set.detach_served_reader(context, name, residual, site);
        }
        if crate::net::tcp_info::recording_active_for(files, Some(carrier)) {
            return other_code(RECORDING_UNSUPPORTED);
        }
        #[cfg(feature = "sim-world")]
        if let Some(&sim_id) = (*files).sim_sockets.get(&base) {
            if (*files).tls_sessions.contains_key(&base) || (*files).tls_writes.contains_key(&base)
            {
                if let Some(cancelled) = check_wait_entry(context, site) {
                    return cancelled;
                }
                return other_code(OPTION_UNSUPPORTED);
            }
            if let Some(cancelled) = check_wait_entry(context, site) {
                return cancelled;
            }
            let Some(member) = set.members.remove(&name) else {
                return crate::os_net::error(libc::ENOENT);
            };
            set.sim.remove_member(sim_id, name);
            if let Some(errno) = member.done {
                hirsel_rt_kernel::sim_hooks::net_release(sim_id, (carrier & 3) as u8);
                return if errno != 0 {
                    failed(errno as i32)
                } else {
                    RESET
                };
            }
            return Outcome {
                value: carrier,
                ..Outcome::default()
            };
        }
        let Some(route) = is_plain_tcp_route(files, base) else {
            if let Some(cancelled) = check_wait_entry(context, site) {
                return cancelled;
            }
            return other_code(OPTION_UNSUPPORTED);
        };
        let Some(src) = source(files, carrier) else {
            return other_code(RECORDING_UNSUPPORTED);
        };
        let mut detach = DetachRequest {
            network: NetworkRequest {
                send_tail: ptr::null(),
                address: Address::default(),
                sockets: &raw mut (*files).sockets,
                until: None,
                backlog: 0,
                connecting: None,
                denial: None,
                public: false,
                direction: 1,
                os: &DETACH_OPERATIONS,
                tls: &raw mut (*files).tls_sessions,
                tls_send_pending: false,
                max_receive: 0,
            },
            set: ptr::from_mut(set),
            name,
            source: src,
            residual: Vec::new(),
            detached: None,
            last_closed: false,
            started: false,
        };
        let mut request = Request {
            operation: SHARED_DETACH_READER,
            mode: 0,
            handle: src,
            path: (&raw mut detach).cast(),
            path_len: size_of::<DetachRequest>(),
            buffer: empty_buffer(),
            site,
        };
        let driven = crate::provider::drive(context, &route.provider, &mut request, None);
        if driven.status != 0 {
            return driven;
        }
        if driven.error != IoError::OK {
            if detach.started
                && let Some(member) = set.members.remove(&name)
            {
                release(files, member.carrier);
            }
            return driven;
        }
        let member = set.members.remove(&name);
        if detach.last_closed {
            (*files).tcp_routes.remove(&base);
            (*files).tls_sessions.remove(&(src & !3));
        }
        if let Err(cap) = append_residual(context, residual, &detach.residual, site) {
            if detach.detached == Some(SharedDetached::Live) && (*files).sockets.release(src) {
                (*files).tcp_routes.remove(&base);
                (*files).tls_sessions.remove(&(src & !3));
            }
            return cap;
        }
        if let Some(errno) = member.and_then(|m| m.done) {
            if detach.detached == Some(SharedDetached::Live) && (*files).sockets.release(src) {
                (*files).tcp_routes.remove(&base);
                (*files).tls_sessions.remove(&(src & !3));
            }
            return if errno != 0 {
                failed(errno as i32)
            } else {
                RESET
            };
        }
        match detach.detached {
            Some(SharedDetached::Live) => Outcome {
                value: carrier,
                ..Outcome::default()
            },
            Some(SharedDetached::Failed(errno)) => failed(errno),
            Some(SharedDetached::Ended) | None => RESET,
        }
    }
}

/// Detach a lent plain TCP `WriteHalf` from `SharedReceive` without closing it.
///
/// # Safety
/// Live task context and live exclusively-borrowed `SharedReceive`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_detach_writer(
    context: *mut Context,
    shared: u64,
    name: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: caller upholds live context and set.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let set = set_of(shared);
        let files = set.files;
        let Some(writer) = set.writers.get(&name) else {
            if crate::net::tcp_info::recording_active_for(files, None) {
                return other_code(RECORDING_UNSUPPORTED);
            }
            return crate::os_net::error(libc::ENOENT);
        };
        let carrier = writer.carrier;
        let base = carrier & !3;
        if let Some(sender) = writer.served.as_ref() {
            if (*files).unix_served.contains_key(&base)
                || (*files).exec_pipes.contains_key(&carrier)
                || (*files).tls_writes.contains_key(&base)
                || tls_stream(context, carrier)
                || crate::port::exec_port(&sender.provider())
            {
                return other_code(OPTION_UNSUPPORTED);
            }
            return set.detach_served_writer(name);
        }
        if crate::net::tcp_info::recording_active_for(files, Some(carrier)) {
            return other_code(RECORDING_UNSUPPORTED);
        }
        #[cfg(feature = "sim-world")]
        if let Some(&sim_id) = (*files).sim_sockets.get(&base) {
            if (*files).tls_sessions.contains_key(&base) || (*files).tls_writes.contains_key(&base)
            {
                return other_code(OPTION_UNSUPPORTED);
            }
            set.writers.remove(&name);
            set.sim.remove_writer(sim_id, name);
            return Outcome {
                value: carrier,
                ..Outcome::default()
            };
        }
        if is_plain_tcp_route(files, base).is_none() {
            return other_code(OPTION_UNSUPPORTED);
        }
        let Some(src) = source(files, carrier) else {
            return other_code(RECORDING_UNSUPPORTED);
        };
        set.writers.remove(&name);
        (*files).sockets.shared_detach_writer(src);
        Outcome {
            value: carrier,
            ..Outcome::default()
        }
    }
}
