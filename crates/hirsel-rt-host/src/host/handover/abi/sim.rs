//! Simulated NET-21 uses the same Core storage and descriptor ABI as native.
//! Never enter the process-global native client or allocate a host descriptor.
use super::*;
use hirsel_rt_kernel::sim_hooks::{
    self, SimClockId, SimHandoverItem, SimHandoverOp as Op, SimHandoverReply as Reply,
};

fn call(op: Op) -> Result<Reply, Error> {
    decode(sim_hooks::handover(op))
}
fn decode(r: Result<Reply, u8>) -> Result<Reply, Error> {
    r.map_err(|code| match code {
        3 => Error::AlreadyClaimed,
        4 => Error::UnsupportedSocket,
        6 => Error::StaleRequest,
        7 => Error::Denied,
        8 => Error::Exhausted,
        9 => Error::OptionUnsupported,
        10 => Error::VersionMismatch,
        13 => Error::Aborted,
        _ => Error::BrokerLost,
    })
}

fn limits(id: u64) -> Request {
    Request {
        id,
        deadline_ms: 5000,
        max_sockets: MAX_SOCKETS,
        max_socket_state_bytes: MAX_SOCKET_STATE,
        max_total_state_bytes: MAX_TOTAL_STATE,
    }
}

fn reply(files: &mut Files, out: &mut Buffer, r: Reply) -> Result<u64, Error> {
    let reason = match r {
        Reply::Done => return Ok(0),
        Reply::Request(id) => return request(out, limits(id)),
        Reply::Item(item) => {
            return describe(out, item.origin, item.local, item.peer, item.state.len());
        }
        Reply::Claim(id, n) => {
            put(out, &id.to_le_bytes())?;
            put(out, &(n as u64).to_le_bytes())?;
            return Ok(0);
        }
        Reply::Withdraw(_) => return Err(Error::StaleRequest),
        Reply::Rollback(reason) => reason,
        Reply::Attach(keys, reason) => {
            for (key, socket, edge) in keys {
                files.sim_sockets.insert(key, socket);
                if !edge.is_empty() {
                    let _ = hirsel_rt_kernel::units::poll::push_current_unit_arrival(key, edge);
                }
            }
            let Some(reason) = reason else { return Ok(0) };
            reason
        }
    };
    put(out, &[reason])?;
    if reason == 1 {
        put(out, b"successor admission failed")?;
    }
    Ok(15)
}

pub(super) fn exchange(
    files: &mut Files,
    action: u8,
    id: u64,
    out: &mut Buffer,
    mut check: impl FnMut() -> io::Result<()>,
) -> Result<u64, Error> {
    let r = match action {
        0 => {
            call(Op::Hello)?;
            check()?;
            call(Op::Request)?
        }
        1 => {
            let keys = match call(Op::Preflight(id))? {
                Reply::Withdraw(keys) => keys,
                other => return reply(files, out, other),
            };
            if check().is_err() {
                call(Op::Decline(id))?;
                return reply(files, out, Reply::Rollback(0));
            }
            for &(key, socket) in &keys {
                assert_eq!(files.sim_sockets.remove(&key), Some(socket));
            }
            let decision = call(Op::Offer(id));
            if !matches!(decision, Ok(Reply::Attach(..))) {
                for (key, _) in keys {
                    files.tcp_routes.remove(&key);
                }
            }
            decision?
        }
        2 => call(Op::Fenced(id))?,
        3 => call(Op::Decline(id))?,
        4 => {
            if let Err(e) = check() {
                call(Op::Reject(id))?;
                return Err(e.into());
            }
            call(Op::Prepared(id))?
        }
        5 => call(Op::Reject(id))?,
        _ => return Err(Error::Unsupported),
    };
    reply(files, out, r)
}

pub(super) fn cancel_claim(reason: Error) -> Result<u64, Error> {
    call(Op::CancelClaim)?;
    Err(reason)
}

pub(super) unsafe fn claim(
    ctx: *mut Context,
    n: u64,
    clock: Option<u64>,
    out: &mut Buffer,
) -> Result<u64, Error> {
    // SAFETY: the claim builtin keeps the Net and optional Clock alive until return.
    unsafe {
        let (p, h) = capability_provider_and_handle(ctx, n);
        if !crate::sim_world::owns_net(&*p) || !crate::port::grant_live(&*p, h) {
            return cancel_claim(Error::Denied);
        }
        let rules = Rules::from_handle(h);
        let clock = clock.and_then(|word| {
            let (p, h) = capability_provider_and_handle(ctx, word);
            crate::port::clock_id(&*p, h).map(SimClockId)
        });
        let op = Op::Claim {
            rules: rules
                .as_slice()
                .iter()
                .filter_map(GrantRule::as_address)
                .collect(),
            ceiling: rules.ceiling(),
            clock,
        };
        match sim_hooks::handover(op) {
            Err(14) => Ok(14),
            r => reply(&mut *files(ctx), out, decode(r)?),
        }
    }
}

pub(super) fn inspect(
    files: &Files,
    key: u64,
    listener: bool,
    id: u64,
    state: &[u8],
    out: &mut Buffer,
) -> Result<u64, Error> {
    let unsupported = Error::UnsupportedSocket;
    let socket = *files.sim_sockets.get(&key).ok_or(unsupported)?;
    let meta = sim_hooks::net_socket_meta(socket).ok_or(unsupported)?;
    if meta.options.stamps.is_some_and(|s| s.mask.any_tx()) {
        return Err(unsupported);
    }
    let local = SocketAddr::from(sim_hooks::net_local_addr(socket).map_err(|_| unsupported)?);
    let peer = sim_hooks::net_peer_addr(socket).ok().map(SocketAddr::from);
    let origin = match files.tcp_routes.get(&key).ok_or(unsupported)?.origin {
        TcpOrigin::Accepted(p) if !listener => Origin::Accepted(p),
        TcpOrigin::Connected(_) if !listener => Origin::Connected(peer.ok_or(unsupported)?),
        TcpOrigin::Listener(_) if listener => Origin::Listener(local.port()),
        _ => return Err(unsupported),
    };
    if id == 0 {
        return describe(out, origin, local, peer, state.len());
    }
    call(Op::Stage(
        id,
        SimHandoverItem {
            socket,
            key,
            origin,
            local,
            peer,
            state: state.to_vec(),
        },
    ))?;
    Ok(0)
}

pub(super) fn meta(action: u8, index: u64, out: &mut Buffer) -> Result<u64, Error> {
    match call(if action == 0 {
        Op::Begin(index)
    } else {
        Op::Meta(index as usize)
    })? {
        Reply::Request(id) => request(out, limits(id)),
        Reply::Item(item) => describe(out, item.origin, item.local, item.peer, item.state.len()),
        _ => Err(Error::StaleRequest),
    }
}

pub(super) unsafe fn adopt(
    ctx: *mut Context,
    n: u64,
    index: u64,
    listener: bool,
    out: &mut Buffer,
) -> Outcome {
    // SAFETY: the claim loop pins this Unit's Files and its validated Net.
    unsafe {
        let (p, h) = capability_provider_and_handle(ctx, n);
        let files = &mut *files(ctx);
        let key = crate::sim_world::alloc_sim_net_key(files);
        let Ok(Reply::Item(item)) = call(Op::Adopt(index as usize, key)) else {
            hirsel_rt_kernel::run_stop::stop_static(b"HandoverClaim")
        };
        if matches!(item.origin, Origin::Listener(_)) != listener || put(out, &item.state).is_err()
        {
            hirsel_rt_kernel::run_stop::stop_static(b"HandoverClaim")
        }
        files.tcp_routes.insert(
            key,
            TcpRoute {
                provider: *p,
                origin: verify::origin(item.origin),
                ceiling: Rules::from_handle(h).ceiling(),
            },
        );
        Outcome {
            value: key,
            ..Outcome::default()
        }
    }
}
