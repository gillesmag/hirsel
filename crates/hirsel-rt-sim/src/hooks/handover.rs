//! Run each protocol transition on the caller's simulated Unit turn. Park only
//! after releasing ACTIVE, so the chooser can run peers and advance virtual time.
use super::*;
use crate::{
    SimOsProfile, SimTcpEndpoint, SimWorld,
    handover::{Fault, Phase},
};
use hirsel_rt_kernel::sim_hooks::{
    HandoverStep as Step, SimHandoverOp as Op, SimHandoverReply as Reply,
};

type Response = Result<Reply, u8>;
const STALE: u8 = 6;

fn world<T>(f: impl FnOnce(&mut SimWorld) -> T) -> T {
    with_active(|state| f(&mut state.coordinator.world))
}

fn crossing(step: Step) {
    let (id, waiters) = world(|w| (w.handover.id, std::mem::take(&mut w.handover.waiting)));
    for waiter in waiters {
        wake_sim_unit_key(waiter);
    }
    hook_on_crossing(CrossingPoint::after(
        CrossingKind::HandoverStep(step),
        Some(SimObjectId(id)),
    ));
}

fn wait(
    unit: SimUnitId,
    ready: impl Fn(&crate::handover::SimHandoverBroker) -> bool,
) -> Result<Phase, u8> {
    loop {
        if let Some(phase) = world(|w| {
            let b = &mut w.handover;
            if ready(b)
                || matches!(
                    b.phase,
                    Phase::Abort(_) | Phase::Lost | Phase::Idle | Phase::Active
                )
            {
                Some(b.phase)
            } else {
                b.waiting.insert(unit);
                None
            }
        }) {
            return Ok(phase);
        }
        if !kernel_sim::in_sim_turn() {
            return Err(STALE);
        }
        hirsel_rt_kernel::sim_hooks::park_handover(None);
    }
}

fn lost() {
    let ids = world(|w| {
        let b = &mut w.handover;
        if let Some(new) = b.new.take() {
            b.scopes.remove(&new);
            b.hello.remove(&new);
        }
        b.phase = Phase::Lost;
        b.items.iter().map(|i| i.socket).collect::<Vec<_>>()
    });
    for id in ids {
        hook_net_release(id, 0);
    }
    crossing(Step::AbortSent);
}

fn abort(reason: u8) {
    world(|w| {
        let b = &mut w.handover;
        if let Some(new) = b.new.take() {
            b.scopes.remove(&new);
            b.hello.remove(&new);
        }
        b.claim_cancelled = false;
        b.phase = if b.old_reaped {
            Phase::Reopen
        } else {
            Phase::Abort(reason)
        };
    });
    if let Some(id) = world(|w| (w.handover.phase == Phase::Reopen).then_some(w.handover.id)) {
        with_active(|s| {
            let at = s.coordinator.now_world_ns.saturating_add(30_000_000_000);
            s.coordinator.schedule_world_event(
                at,
                EventDomain::WorldCustom,
                SimObjectId(id),
                None,
                move |_| {
                    if world(|w| w.handover.id == id && w.handover.phase == Phase::Reopen) {
                        lost();
                    }
                },
            );
        });
    }
    crossing(Step::AbortSent);
}

fn offer(unit: SimUnitId) -> Response {
    let (fault, across) = world(|w| {
        let b = &mut w.handover;
        for i in &b.items {
            w.net.escrow(SimSocketId(i.socket), b.id, unit);
        }
        b.phase = Phase::Escrow;
        (b.fault, b.across())
    });
    if fault == Fault::KillOldDuringOffer {
        lost();
        return Err(13);
    }
    if fault == Fault::ResetInEscrow {
        let wakes = world(|w| {
            let mut wakes = Vec::new();
            for item in &w.handover.items {
                if let Some(peer) = item.peer {
                    wakes.extend(w.net.abort_connection(peer, item.local).unwrap());
                }
            }
            wakes
        });
        apply_net_wakes(wakes);
    }
    crossing(Step::OfferEscrowed);
    if !across {
        if world(|w| w.handover.claim_cancelled) {
            abort(0);
        }
        match wait(unit, |b| b.phase == Phase::Prepared)? {
            Phase::Abort(reason) => return Ok(world(|w| w.attach_batch(unit, Some(reason)))),
            Phase::Prepared => {}
            _ => return Err(11),
        }
    }
    if fault == Fault::DropBrokerBeforeCommit {
        if world(|w| w.allowances.os_profile == SimOsProfile::Darwin) {
            abort(4);
            return Ok(world(|w| w.attach_batch(unit, Some(4))));
        }
        lost();
        return Err(11);
    }
    world(|w| w.handover.phase = Phase::Commit);
    if fault != Fault::KillOldInEscrow {
        crossing(Step::CommitSent);
    }
    Ok(Reply::Done)
}

fn delay_reap(ns: u64) {
    let at = with_active(|s| {
        let c = &mut s.coordinator;
        let at = c.now_world_ns.saturating_add(ns);
        c.schedule_world_event(
            at,
            EventDomain::WorldCustom,
            SimObjectId(c.world.handover.id),
            c.current_unit,
            |_| {},
        );
        at
    });
    while hook_now_world_ns() < at {
        hirsel_rt_kernel::sim_hooks::park_handover(None);
    }
}

fn fence() -> Response {
    let reap = world(|w| {
        let b = &w.handover;
        b.across() || b.scopes[&b.old].foreign || b.fault == Fault::HangOldAtCommit
    });
    if reap {
        crossing(Step::ReapStarted);
        if world(|w| w.handover.fault == Fault::HangOldAtCommit) {
            delay_reap(500_000_000);
        }
    }
    world(|w| {
        w.refund_fenced();
        w.handover.old_reaped = reap;
        w.handover.phase = Phase::Fenced;
    });
    crossing(Step::FencedOrReaped);
    if world(|w| w.handover.claim_cancelled) {
        abort(0);
    }
    if !reap && world(|w| w.handover.fault == Fault::LingerOld) {
        let old = world(|w| w.handover.old);
        if wait(old, |b| b.phase == Phase::Active)? == Phase::Active {
            delay_reap(2_000_000_000);
            world(|w| w.handover.old_reaped = true);
            crossing(Step::OldExited);
        }
    }
    Ok(Reply::Done)
}

pub(super) fn dispatch(op: Op) -> Response {
    let unit = hook_current_unit_id().unwrap_or_default();
    let (id, phase, old, new, fault) = world(|w| {
        let b = &w.handover;
        (b.id, b.phase, b.old, b.new, b.fault)
    });
    match op {
        Op::Bind(key, sock) => world(|w| {
            assert_eq!(
                w.handover.files.insert(sock, (unit, key)),
                None,
                "duplicate simulated socket"
            );
            Ok(Reply::Done)
        }),
        Op::Unbind(sock) => world(|w| {
            w.handover.files.remove(&sock);
            Ok(Reply::Done)
        }),
        Op::Hello => world(|w| {
            let root = w.handover.root(unit);
            w.handover.hello.insert(root);
            Ok(Reply::Done)
        }),
        Op::Request if old == unit && phase == Phase::Hello => {
            crossing(Step::HelloExchanged);
            if fault == Fault::VersionSkew {
                abort(2);
                return Err(10);
            }
            world(|w| w.handover.phase = Phase::Requested);
            crossing(Step::RequestDelivered);
            Ok(Reply::Request(id))
        }
        Op::Begin(r) if old == unit && id == r && phase == Phase::Requested => {
            world(|w| w.handover.phase = Phase::Staging);
            Ok(Reply::Request(id))
        }
        Op::Stage(r, item) if old == unit && id == r && phase == Phase::Staging => world(|w| {
            let b = &mut w.handover;
            if b.files.get(&item.socket) != Some(&(unit, item.key))
                || b.items.iter().any(|i| i.socket == item.socket)
            {
                return Err(4);
            }
            if let Some(SimTcpEndpoint::Stream(s)) = w.net.endpoint(SimSocketId(item.socket))
                && (s.shared_read.is_some()
                    || s.shared_write.is_some()
                    || s.tls_hello.is_some()
                    || s.tls_result.is_some())
            {
                return Err(4);
            }
            b.items.push(item);
            Ok(Reply::Done)
        }),
        Op::Preflight(r) if old == unit && id == r && phase == Phase::Staging => {
            world(|w| w.handover.phase = Phase::Preflight);
            crossing(Step::OfferPreflight);
            let keys = world(|w| {
                let b = &w.handover;
                (b.items.len() <= b.scopes[&old].fd_headroom)
                    .then(|| b.items.iter().map(|i| (i.key, i.socket)).collect())
            });
            if let Some(keys) = keys {
                Ok(Reply::Withdraw(keys))
            } else {
                abort(3);
                Ok(Reply::Rollback(3))
            }
        }
        Op::Offer(r) if old == unit && id == r && phase == Phase::Preflight => offer(unit),
        Op::Fenced(r) if old == unit && id == r && phase == Phase::Commit => fence(),
        Op::Decline(r)
            if old == unit
                && id == r
                && matches!(phase, Phase::Requested | Phase::Staging | Phase::Preflight) =>
        {
            abort(0);
            Ok(Reply::Done)
        }
        Op::CancelClaim => {
            if !world(|w| w.handover.claimed.insert(unit)) {
                return Err(3);
            }
            if unit == old || new.is_some() {
                return Err(STALE);
            }
            // A pre-warmed candidate can expire even before OLD has offered.
            // Resolve at the first point where OLD can roll back or reopen.
            let ready = world(|w| {
                let b = &mut w.handover;
                let ready = if b.across() {
                    Phase::Fenced
                } else {
                    Phase::Escrow
                };
                b.claim_cancelled = phase != ready;
                phase == ready
            });
            if ready {
                abort(0);
            }
            Ok(Reply::Done)
        }
        Op::Claim {
            rules,
            ceiling,
            clock,
        } => {
            if !world(|w| w.handover.claimed.insert(unit)) {
                return Err(3);
            }
            if phase == Phase::Idle || unit == old {
                return Err(14);
            }
            // The launcher reads OLD's hello without waiting. A process that
            // never called wait_request since it last activated is not
            // exporting, so the candidate is refused before any request.
            if phase == Phase::Hello && world(|w| !w.handover.hello.contains(&w.handover.root(old)))
            {
                abort(0);
                return Err(13);
            }
            match wait(unit, |b| {
                b.phase == Phase::Reopen
                    || if b.across() {
                        b.phase == Phase::Fenced
                    } else {
                        b.phase == Phase::Escrow
                    }
            })? {
                Phase::Lost => return Err(11),
                Phase::Abort(_) => return Err(13),
                Phase::Active => return Err(3),
                _ => {}
            }
            if world(|w| w.handover.id != id || w.handover.claim_cancelled) {
                return Err(STALE);
            }
            let res = world(|w| w.reserve_claim(unit, rules, ceiling, clock));
            if let Err(code) = res {
                abort(if code == 13 { 0 } else { 1 });
                return Err(code);
            }
            crossing(Step::DeliverReady);
            Ok(Reply::Claim(id, world(|w| w.handover.items.len())))
        }
        Op::Meta(i) if new == Some(unit) && phase == Phase::Delivering => world(|w| {
            let b = &w.handover;
            b.items
                .get(i)
                .filter(|_| i == b.adopted.len())
                .cloned()
                .map(Reply::Item)
                .ok_or(STALE)
        }),
        Op::Adopt(i, key) if new == Some(unit) && phase == Phase::Delivering => world(|w| {
            let b = &mut w.handover;
            if i != b.adopted.len() {
                return Err(STALE);
            }
            let item = b.items.get(i).ok_or(STALE)?.clone();
            b.adopted.push(key);
            Ok(Reply::Item(item))
        }),
        Op::Reject(r) if id == r && new == Some(unit) && phase == Phase::Delivering => {
            abort(1);
            Ok(Reply::Done)
        }
        Op::Prepared(r) if id == r && new == Some(unit) && phase == Phase::Delivering => {
            let reaped = world(|w| {
                let b = &mut w.handover;
                if b.adopted.len() != b.items.len() {
                    return Err(STALE);
                }
                b.phase = Phase::Prepared;
                Ok(b.old_reaped)
            })?;
            crossing(Step::PreparedAck);
            if !reaped && wait(unit, |b| b.phase == Phase::Fenced)? != Phase::Fenced {
                return Err(11);
            }
            if matches!(
                fault,
                Fault::DropBrokerBetweenFencedAndActivate | Fault::KillNewAfterCommit
            ) {
                lost();
                return Err(11);
            }
            let reply = world(|w| w.attach_batch(unit, None));
            crossing(Step::ActivateSent);
            Ok(reply)
        }
        _ => Err(STALE),
    }
}
