//! Private Core builtins. All output storage is admitted by the typed caller.
//! No fd, registry key or Clock designation is encoded into a byte payload.
use super::*;
#[cfg(feature = "sim-world")]
mod sim;
use crate::{
    entry::capability_provider_and_handle,
    host_file::{Files, files},
    net::{Rules, TcpOrigin, TcpRoute},
};
use hirsel_rt_kernel::{
    Context,
    provider::{Buffer, Outcome},
};
use std::sync::MutexGuard;

fn client() -> Result<MutexGuard<'static, Client>, Error> {
    CLIENT.try_lock().map_err(|_| Error::StaleRequest)
}
fn result(r: Result<u64, Error>) -> Outcome {
    Outcome {
        value: r.unwrap_or_else(|e| e as u64),
        ..Outcome::default()
    }
}

fn put(out: &mut Buffer, bytes: &[u8]) -> Result<(), Error> {
    if bytes.is_empty() {
        return Ok(());
    }
    if out.appendable().capacity.saturating_sub(out.len) < bytes.len() {
        return Err(Error::Exhausted);
    }
    // SAFETY: private ABI callers lend exclusive Bytes with this spare capacity.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.data.add(out.len), bytes.len());
    }
    out.len += bytes.len();
    Ok(())
}

unsafe fn bytes<'a>(b: *const Buffer) -> &'a [u8] {
    // SAFETY: the calling frame pins the initialized prefix for the call.
    unsafe {
        if (*b).len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts((*b).data, (*b).len)
        }
    }
}

fn request(out: &mut Buffer, req: Request) -> Result<u64, Error> {
    for v in [
        req.id,
        req.deadline_ms,
        u64::from(req.max_sockets),
        u64::from(req.max_socket_state_bytes),
        req.max_total_state_bytes,
    ] {
        put(out, &v.to_le_bytes())?;
    }
    Ok(0)
}

fn describe(
    out: &mut Buffer,
    origin: Origin,
    local: SocketAddr,
    peer: Option<SocketAddr>,
    size: usize,
) -> Result<u64, Error> {
    put(
        out,
        &[match origin {
            Origin::Accepted(_) => 0,
            Origin::Connected(_) => 1,
            Origin::Listener(_) => 2,
        }],
    )?;
    for a in [local, peer.unwrap_or(local)] {
        match a.ip() {
            std::net::IpAddr::V4(v) => {
                put(out, &[4])?;
                put(out, &v.to_ipv6_mapped().octets())?;
            }
            std::net::IpAddr::V6(v) => {
                put(out, &[6])?;
                put(out, &v.octets())?;
            }
        }
        put(out, &a.port().to_be_bytes())?;
    }
    put(out, &(size as u64).to_le_bytes())?;
    Ok(0)
}

fn check(
    ctx: *mut Context,
    site: u64,
    kind: u8,
    clock: u64,
    deadline: u64,
) -> impl FnMut() -> io::Result<()> {
    // SAFETY: this callback is scoped to the operation that lends the clock.
    let timer = unsafe { wait::Timer::new(ctx, kind, clock, deadline) };
    move || {
        // SAFETY: called synchronously on the current task before the decision boundary.
        if unsafe { hirsel_rt_kernel::tasks::check_abort(ctx, site) } {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if timer.expired() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

/// # Safety
/// Core pins the context, Handover grant and exclusive reply carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_handover_exchange(
    ctx: *mut Context,
    _h: u64,
    action: u8,
    id: u64,
    reply: *mut Buffer,
    kind: u8,
    clock: u64,
    deadline: u64,
    site: u64,
) -> Outcome {
    // SAFETY: the private exchange builtin pins these operands for the entire call.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(ctx);
        let out = &mut *reply;
        #[cfg(feature = "sim-world")]
        if hirsel_rt_kernel::sim_hooks::is_active() {
            return result(sim::exchange(
                &mut *files(ctx),
                action,
                id,
                out,
                check(ctx, site, kind, clock, deadline),
            ));
        }
        if action == 0 {
            return result(
                wait::run(ctx, site, kind, clock, deadline).and_then(|req| request(out, req)),
            );
        }
        let check = check(ctx, site, kind, clock, deadline);
        result((|| {
            let mut c = client()?;
            match action {
                1 => {
                    let items = c.escrow.take().ok_or(Error::StaleRequest)?.outgoing;
                    match c.commit(id, items, check)? {
                        Decision::Committed => Ok(0),
                        Decision::Rollback(reason, detail) => {
                            put(out, &[reason])?;
                            if detail.len() <= out.appendable().capacity.saturating_sub(out.len) {
                                put(out, detail.as_bytes())?;
                            }
                            Ok(15)
                        }
                    }
                }
                2 => {
                    c.fenced(id)?;
                    Ok(0)
                }
                3 => {
                    let reason = std::str::from_utf8(bytes(out))
                        .map_err(|_| Error::Unsupported)?
                        .to_owned();
                    c.decline(id, reason)?;
                    Ok(0)
                }
                4 => {
                    let escrow = c.escrow.take().ok_or(Error::StaleRequest)?;
                    if escrow.pending_id != Some(id) || escrow.incoming.iter().any(Option::is_some)
                    {
                        return Err(Error::StaleRequest);
                    }
                    c.prepared(id, check)?;
                    Ok(0)
                }
                5 => {
                    c.reject(id, Error::Exhausted);
                    Ok(0)
                }
                _ => Err(Error::Unsupported),
            }
        })())
    }
}

/// # Safety
/// Core lends a typed Net, optional Clock, deadline and reserved header buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_handover_claim(
    ctx: *mut Context,
    _h: u64,
    n: u64,
    has_clock: u8,
    clock: u64,
    _unused: u64,
    kind: u8,
    timer: u64,
    deadline: u64,
    reply: *mut Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: grant operands and their rules remain pinned by this run.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(ctx);
        #[cfg(feature = "sim-world")]
        if hirsel_rt_kernel::sim_hooks::is_active() {
            if let Err(e) = check(ctx, site, kind, timer, deadline)() {
                return result(sim::cancel_claim(e.into()));
            }
            return result(sim::claim(
                ctx,
                n,
                (has_clock != 0).then_some(clock),
                &mut *reply,
            ));
        }
        result((|| {
            let mut c = client()?;
            if !c.incoming || LAUNCH_RECORDING.load(Ordering::Acquire) {
                if std::mem::replace(&mut c.claimed, true) {
                    return Err(Error::AlreadyClaimed);
                }
                return Ok(14);
            }
            let (provider, handle) = capability_provider_and_handle(ctx, n);
            if hirsel_rt_kernel::cell::owns(&*provider)
                || !crate::port::grant_live(&*provider, handle)
                || handle == 0
            {
                return Err(Error::Denied);
            }
            let live = if has_clock != 0 {
                let (p, h) = capability_provider_and_handle(ctx, clock);
                crate::port::grant_live(&*p, h)
            } else {
                false
            };
            let rules = Rules::from_handle(handle);
            let Some((id, items)) = c.claim(
                rules.as_slice(),
                rules.ceiling(),
                live,
                check(ctx, site, kind, timer, deadline),
            )?
            else {
                return Ok(14);
            };
            if (*files(ctx)).sockets.reserve(items.len()).is_err() {
                drop(items);
                c.reject(id, Error::Exhausted);
                return Err(Error::Exhausted);
            }
            put(&mut *reply, &id.to_le_bytes())?;
            put(&mut *reply, &(items.len() as u64).to_le_bytes())?;
            c.escrow = Some(Box::new(HandoverEscrow {
                incoming: items.into_iter().map(Some).collect(),
                pending_id: Some(id),
                ..Default::default()
            }));
            Ok(0)
        })())
    }
}

fn inspect(
    files: &mut Files,
    key: u64,
    listener: bool,
    id: u64,
    state: &[u8],
    out: &mut Buffer,
) -> Result<u64, Error> {
    if LAUNCH_RECORDING.load(Ordering::Acquire) {
        return Err(Error::RecordingUnsupported);
    }
    let route = files.tcp_routes.get(&key).ok_or(Error::UnsupportedSocket)?;
    if files.tls_sessions.contains_key(&key)
        || files.tls_writes.contains_key(&key)
        || files.tls_hellos.contains_key(&key)
        || hirsel_rt_kernel::cell::owns(&route.provider)
        || files.exec_pipes.contains_key(&key)
        || files.unix_served.contains_key(&key)
    {
        return Err(Error::UnsupportedSocket);
    }
    #[cfg(feature = "sim-world")]
    if files.sim_sockets.contains_key(&key) {
        return sim::inspect(files, key, listener, id, state, out);
    }
    let (fd, options, abandoned) = files
        .sockets
        .handover(key, id != 0)
        .map_err(|_| Error::UnsupportedSocket)?;
    let (local, peer) = verify::identity(fd.as_fd(), listener)?;
    let origin = match route.origin {
        TcpOrigin::Accepted(port) if !listener => Origin::Accepted(port),
        TcpOrigin::Connected(_) if !listener => {
            Origin::Connected(peer.ok_or(Error::UnsupportedSocket)?)
        }
        TcpOrigin::Listener(_) if listener => Origin::Listener(local.port()),
        _ => return Err(Error::UnsupportedSocket),
    };
    if id == 0 {
        return describe(out, origin, local, peer, state.len());
    }
    let mut c = client()?;
    if c.active.is_none_or(|r| r.id != id) {
        return Err(Error::StaleRequest);
    }
    let escrow = c.escrow.as_mut().ok_or(Error::StaleRequest)?;
    escrow.outgoing.push(Staged {
        fd,
        meta: HandoverSocketMeta {
            origin,
            options,
            abandoned,
        },
        state: state.to_vec(),
    });
    Ok(0)
}

/// # Safety
/// The caller lends a whole socket or listener and both byte carriers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_handover_inspect(
    ctx: *mut Context,
    key: u64,
    listener: u8,
    id: u64,
    state: *const Buffer,
    out: *mut Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: the running Unit exclusively owns this socket table.
    unsafe {
        result(inspect(
            &mut *files(ctx),
            key,
            listener != 0,
            id,
            bytes(state),
            &mut *out,
        ))
    }
}

/// # Safety
/// Core lends its Handover grant and a reserved metadata buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_handover_meta(
    _ctx: *mut Context,
    _h: u64,
    action: u8,
    index: u64,
    out: *mut Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: exclusive output buffer pinned through return.
    let out = unsafe { &mut *out };
    #[cfg(feature = "sim-world")]
    if hirsel_rt_kernel::sim_hooks::is_active() {
        return result(sim::meta(action, index, out));
    }
    result((|| {
        let mut c = client()?;
        if action == 0 {
            return request(out, c.begin(index)?);
        }
        let item = c
            .escrow
            .as_ref()
            .and_then(|e| e.incoming.get(index as usize))
            .and_then(Option::as_ref)
            .ok_or(Error::StaleRequest)?;
        describe(
            out,
            item.meta.origin,
            item.local,
            item.peer,
            item.state.len(),
        )
    })())
}

/// # Safety
/// Private Core claim loop, exactly once per validated index with reserved Bytes.
/// The resulting dormant handle cannot escape the loop before Activate.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_handover_adopt(
    ctx: *mut Context,
    _h: u64,
    n: u64,
    listener: u8,
    index: u64,
    out: *mut Buffer,
    _site: u64,
) -> Outcome {
    let invalid = || hirsel_rt_kernel::run_stop::stop_static(b"HandoverClaim");
    // SAFETY: the private claim loop holds all operands through return.
    unsafe {
        #[cfg(feature = "sim-world")]
        if hirsel_rt_kernel::sim_hooks::is_active() {
            return sim::adopt(ctx, n, index, listener != 0, &mut *out);
        }
        let item = client()
            .ok()
            .and_then(|mut c| c.escrow.as_mut()?.incoming.get_mut(index as usize)?.take())
            .unwrap_or_else(invalid);
        let (p, handle) = capability_provider_and_handle(ctx, n);
        let files = &mut *files(ctx);
        if matches!(item.meta.origin, Origin::Listener(_)) != (listener != 0)
            || put(&mut *out, &item.state).is_err()
        {
            invalid();
        }
        let key = files
            .sockets
            .insert(item.fd)
            .unwrap_or_else(|| hirsel_rt_kernel::run_stop::stop_static(b"HandoverSlots"));
        files.sockets.set_tcp_state(key, item.tcp);
        if listener != 0 {
            files.sockets.mark_own_listener(key);
        }
        if item.meta.abandoned {
            files.sockets.abandon_send(key);
        }
        files.tcp_routes.insert(
            key,
            TcpRoute {
                provider: *p,
                origin: verify::origin(item.meta.origin),
                ceiling: Rules::from_handle(handle).ceiling(),
            },
        );
        Outcome {
            value: key,
            ..Outcome::default()
        }
    }
}
