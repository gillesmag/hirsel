//! P3 (`NET-1a`) `WorldSimNet` option, timestamp, `TcpInfo`, stall-deadline, and `SharedReceive` hooks.
use super::*;
use crate::net::{SimDeadlineArm, SimDeadlineCancel, SimTxStampEvent};
use hirsel_core_net::tcp_options::{
    RxStamp, TcpEffectiveOptions, TcpInfo, TcpOptionUpdate, TcpOptions, TxStamp,
};
use hirsel_rt_kernel::sim_hooks::{SimSharedSent, SimSharedTaken, SimSocketMeta};

pub(super) fn apply_deadline_updates(
    coordinator: &mut SimCoordinator,
    arms: Vec<SimDeadlineArm>,
    cancels: Vec<SimDeadlineCancel>,
) {
    for cancel in cancels {
        coordinator
            .world
            .clock
            .cancel_world_event(cancel.at_world_ns, cancel.key);
    }
    for arm in arms {
        let sock = arm.socket;
        let kind = arm.kind;
        let generation = arm.generation;
        coordinator.schedule_world_event_with_seq(
            arm.at_world_ns,
            EventDomain::WorldNet,
            sock.0,
            arm.seq,
            arm.target_unit,
            move |_t_world| {
                let wakes = with_active(|st| {
                    st.coordinator
                        .world
                        .net
                        .fire_stall_deadline(sock, kind, generation)
                });
                apply_net_wakes(wakes);
            },
        );
    }
}

pub(super) fn schedule_tx_stamp_events(
    coordinator: &mut SimCoordinator,
    events: Vec<SimTxStampEvent>,
) {
    for ev in events {
        coordinator.schedule_world_event_with_seq(
            ev.at_world_ns,
            EventDomain::WorldNet,
            ev.socket.0,
            ev.seq_event,
            ev.target_unit,
            move |t_world| {
                let target = with_active(|st| {
                    let world = &mut st.coordinator.world;
                    world
                        .net
                        .deliver_tx_stamp_event(ev, t_world, &world.clock, &world.allowances)
                });
                flush_shared_readies();
                if let Some(u) = target {
                    wake_sim_unit_key(u);
                }
            },
        );
    }
}

pub(super) fn hook_net_listen_with(
    addr: SimNetAddr,
    backlog: u16,
    opts: TcpOptions,
    stamp_clock: Option<SimClockId>,
) -> Result<(SimObjectId, SimNetAddr), IoError> {
    let res = with_active(|state| {
        let id = state.coordinator.alloc_object_id();
        let owner = state
            .coordinator
            .current_unit
            .map_or(SimNetOwner::Detached, SimNetOwner::Unit);
        let world = &mut state.coordinator.world;
        let unit = state.coordinator.current_unit;
        let (net, allowances) = world.tcp_scope(unit);
        let bound = net.listen_with(
            SimSocketId(id),
            owner,
            SocketAddr::from(addr),
            backlog,
            opts,
            stamp_clock,
            Some(allowances),
        )?;
        world.remember_charge(SimSocketId(id), unit);
        Ok((id, SimNetAddr::from(bound)))
    });
    if let Ok((id, _)) = res {
        hook_on_crossing(CrossingPoint::after(
            CrossingKind::WorldProviderOp(WorldProviderKind::Net, id),
            Some(id),
        ));
    }
    res
}

pub(super) fn hook_net_connect_with(
    addr: SimNetAddr,
    public: bool,
    opts: TcpOptions,
    stamp_clock: Option<SimClockId>,
) -> Result<(SimObjectId, SimNetAddr), IoError> {
    let res = with_active(|state| {
        let client_id = state.coordinator.alloc_object_id();
        let server_id = state.coordinator.alloc_object_id();
        let owner = state
            .coordinator
            .current_unit
            .map_or(SimNetOwner::Detached, SimNetOwner::Unit);
        let world = &mut state.coordinator.world;
        let unit = state.coordinator.current_unit;
        let (net, allowances) = world.tcp_scope(unit);
        let (remote, wakes) = net.connect_with(
            SimSocketId(client_id),
            SimSocketId(server_id),
            owner,
            SocketAddr::from(addr),
            public,
            opts,
            stamp_clock,
            Some(allowances),
        )?;
        world.remember_charge(SimSocketId(client_id), unit);
        Ok((client_id, SimNetAddr::from(remote), wakes))
    });
    match res {
        Ok((client_id, remote, wakes)) => {
            apply_net_wakes(wakes);
            hook_on_crossing(CrossingPoint::after(
                CrossingKind::WorldProviderOp(WorldProviderKind::Net, client_id),
                Some(client_id),
            ));
            Ok((client_id, remote))
        }
        Err(err) => Err(err),
    }
}

pub(super) fn hook_net_tcp_set_option(
    id: SimObjectId,
    update: TcpOptionUpdate,
) -> Result<(), IoError> {
    let res = with_active(|state| {
        let now = state.coordinator.now_world_ns;
        let next_seq = &mut state.coordinator.next_event_seq;
        let mut alloc = || {
            let s = SimEventSeq(*next_seq);
            *next_seq += 1;
            s
        };
        let (wakes, arms, cancels) = {
            let world = &mut state.coordinator.world;
            world
                .net
                .tcp_set_option(SimSocketId(id), update, &world.allowances, now, &mut alloc)?
        };
        apply_deadline_updates(&mut state.coordinator, arms, cancels);
        Ok(wakes)
    });
    match res {
        Ok(wakes) => {
            apply_net_wakes(wakes);
            Ok(())
        }
        Err(err) => Err(err),
    }
}

pub(super) fn hook_net_tcp_quick_ack(id: SimObjectId) -> Result<(), IoError> {
    with_active(|state| {
        let world = &mut state.coordinator.world;
        world.net.tcp_quick_ack(SimSocketId(id), &world.allowances)
    })
}

pub(super) fn hook_net_tcp_options(id: SimObjectId) -> Result<TcpEffectiveOptions, IoError> {
    with_active(|state| {
        let world = &state.coordinator.world;
        world.net.tcp_options(SimSocketId(id), &world.allowances)
    })
}

pub(super) fn hook_net_tcp_info(id: SimObjectId) -> Result<TcpInfo, IoError> {
    with_active(|state| {
        let world = &state.coordinator.world;
        world.net.tcp_info(SimSocketId(id), &world.allowances)
    })
}

pub(super) fn hook_net_recv_stamped(
    id: SimObjectId,
    buf: &mut [u8],
    token: u64,
) -> Result<Option<(usize, Option<RxStamp>)>, IoError> {
    let res = with_active(|state| {
        let unit = state.coordinator.current_unit;
        let world = &mut state.coordinator.world;
        world.net.recv_stamped(
            SimSocketId(id),
            buf,
            token,
            unit,
            &world.clock,
            &world.allowances,
        )
    });
    match res {
        Ok((taken, wakes)) => {
            apply_net_wakes(wakes);
            if taken.is_some() {
                hook_on_crossing(CrossingPoint::after(
                    CrossingKind::WorldProviderOp(WorldProviderKind::Net, id),
                    Some(id),
                ));
            }
            Ok(taken)
        }
        Err(err) => Err(err),
    }
}

pub(super) fn hook_net_socket_meta(id: SimObjectId) -> Option<SimSocketMeta> {
    with_active(|state| state.coordinator.world.net.socket_meta(SimSocketId(id)))
}

pub(super) fn hook_net_shared_open(readies: &Readies) -> SimObjectId {
    with_active(|state| {
        let set_id = state.coordinator.alloc_object_id();
        let owner = state.coordinator.current_unit;
        state
            .coordinator
            .world
            .net
            .shared_open(set_id, readies.clone(), owner);
        set_id
    })
}

pub(super) fn hook_net_shared_close(set_id: SimObjectId) {
    with_active(|state| state.coordinator.world.net.shared_close(set_id));
}

pub(super) fn hook_net_shared_pending(set_id: SimObjectId) -> bool {
    with_active(|state| state.coordinator.world.net.shared_pending(set_id))
}

pub(super) fn hook_net_shared_add_member(
    set_id: SimObjectId,
    sock_id: SimObjectId,
    key: u64,
    credit: Option<u64>,
) -> Result<(), IoError> {
    let res = with_active(|state| {
        state
            .coordinator
            .world
            .net
            .shared_add_member(set_id, SimSocketId(sock_id), key, credit)
    });
    flush_shared_readies();
    res
}

pub(super) fn hook_net_shared_credit(set_id: SimObjectId, key: u64, credit: u64) {
    with_active(|state| {
        state
            .coordinator
            .world
            .net
            .shared_credit(set_id, key, credit);
    });
    flush_shared_readies();
}

pub(super) fn hook_net_shared_remove_member(set_id: SimObjectId, sock_id: SimObjectId, key: u64) {
    with_active(|state| {
        state
            .coordinator
            .world
            .net
            .shared_remove_member(set_id, SimSocketId(sock_id), key);
    });
}

pub(super) fn hook_net_shared_take(
    set_id: SimObjectId,
    out: &mut [u8],
    stamped: bool,
) -> Option<SimSharedTaken> {
    let (taken, wakes) = with_active(|state| {
        let world = &mut state.coordinator.world;
        world
            .net
            .shared_take(set_id, out, stamped, &world.clock, &world.allowances)
    });
    apply_net_wakes(wakes);
    taken
}

pub(super) fn hook_net_shared_add_writer(
    set_id: SimObjectId,
    sock_id: SimObjectId,
    key: u64,
) -> Result<bool, IoError> {
    with_active(|state| {
        state
            .coordinator
            .world
            .net
            .shared_add_writer(set_id, SimSocketId(sock_id), key)
    })
}

pub(super) fn hook_net_shared_remove_writer(set_id: SimObjectId, sock_id: SimObjectId, key: u64) {
    with_active(|state| {
        state
            .coordinator
            .world
            .net
            .shared_remove_writer(set_id, SimSocketId(sock_id), key);
    });
}

pub(super) fn hook_net_shared_send(
    set_id: SimObjectId,
    sock_id: SimObjectId,
    key: u64,
    prefix: &[u8],
    tail: &[u8],
    stamped: bool,
) -> SimSharedSent {
    let (sent, wakes) = with_active(|state| {
        let now = state.coordinator.now_world_ns;
        let next_seq = &mut state.coordinator.next_event_seq;
        let mut alloc = || {
            let s = SimEventSeq(*next_seq);
            *next_seq += 1;
            s
        };
        let (sent, flight, wakes, tx_events, arms, cancels) = {
            let world = &mut state.coordinator.world;
            let (sent, flight, wakes, tx_events) = world.net.shared_send(
                set_id,
                SimSocketId(sock_id),
                key,
                prefix,
                tail,
                stamped,
                now,
                &mut alloc,
                &world.clock,
                &world.allowances,
            );
            let (arms, cancels) =
                world
                    .net
                    .sync_socket_stall_deadlines(SimSocketId(sock_id), now, &mut alloc);
            (sent, flight, wakes, tx_events, arms, cancels)
        };
        if let Some(flight) = flight {
            let arrive = flight.arrive_at_ns;
            let fseq = flight.seq;
            let target_obj = flight.sender.0;
            state.coordinator.schedule_world_event_with_seq(
                arrive,
                EventDomain::WorldNet,
                target_obj,
                fseq,
                None,
                move |_t_world| {
                    let wakes =
                        with_active(|st| st.coordinator.world.net.land_flight(arrive, fseq));
                    apply_net_wakes(wakes);
                },
            );
        }
        schedule_tx_stamp_events(&mut state.coordinator, tx_events);
        apply_deadline_updates(&mut state.coordinator, arms, cancels);
        (sent, wakes)
    });
    apply_net_wakes(wakes);
    sent
}

pub(super) fn hook_net_shared_writable(set_id: SimObjectId) -> Option<u64> {
    with_active(|state| state.coordinator.world.net.shared_writable(set_id))
}

pub(super) fn hook_net_shared_tx_stamp(set_id: SimObjectId) -> Option<TxStamp> {
    with_active(|state| state.coordinator.world.net.shared_tx_stamp(set_id))
}

pub(super) fn hook_net_shared_tx_stamps_dropped(set_id: SimObjectId) -> u64 {
    with_active(|state| state.coordinator.world.net.shared_tx_stamps_dropped(set_id))
}
