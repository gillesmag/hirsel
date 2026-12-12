use super::*;

pub(super) fn flush_shared_readies() {
    let readies = with_active(|state| state.coordinator.world.net.take_shared_readies());
    for r in readies {
        r.notify();
    }
}

pub(super) fn apply_net_wakes(wakes: Vec<SimNetWake>) {
    flush_shared_readies();
    for wake in wakes {
        if let (Some(unit), Some(tag)) = (wake.unit, wake.shared_tag)
            && !wake.edge.is_empty()
        {
            let key = with_active(|state| state.coordinator.unit_key_for(unit));
            if let Some(key) = key {
                push_unit_arrival_by_key(key, tag, wake.edge);
            }
        }
        if wake.token != 0 {
            hirsel_core_ready(wake.token);
        }
        if let Some(unit) = wake.unit {
            wake_sim_unit_key(unit);
        }
    }
}

pub(super) fn apply_udp_wakes(wakes: Vec<SimUdpWake>) {
    for wake in wakes {
        if wake.token != 0 {
            hirsel_core_ready(wake.token);
        }
        if let Some(unit) = wake.unit {
            wake_sim_unit_key(unit);
        }
    }
}

pub(super) fn hook_net_listen(
    addr: SimNetAddr,
    backlog: u16,
) -> Result<(SimObjectId, SimNetAddr), IoError> {
    hook_net_listen_with(
        addr,
        backlog,
        hirsel_core_net::tcp_options::TcpOptions::defaults(),
        None,
    )
}

pub(super) fn hook_net_connect(
    addr: SimNetAddr,
    public: bool,
) -> Result<(SimObjectId, SimNetAddr), IoError> {
    hook_net_connect_with(
        addr,
        public,
        hirsel_core_net::tcp_options::TcpOptions::defaults(),
        None,
    )
}

pub(super) fn hook_net_accept(
    id: SimObjectId,
    token: u64,
) -> Result<Option<(SimObjectId, SimNetAddr)>, IoError> {
    let res = with_active(|state| {
        let unit = state.coordinator.current_unit;
        let owner = unit.map_or(SimNetOwner::Detached, SimNetOwner::Unit);
        let world = &mut state.coordinator.world;
        let (net, allowances) = world.tcp_scope(unit);
        let accepted = net.accept_with(SimSocketId(id), owner, token, unit, Some(allowances))?;
        if let Some((id, _)) = accepted {
            world.remember_charge(id, unit);
        }
        Ok(accepted.map(|(peer_id, addr)| (peer_id.0, SimNetAddr::from(addr))))
    });
    if let Ok(Some((peer_id, _))) = res {
        hook_on_crossing(CrossingPoint::after(
            CrossingKind::WorldProviderOp(WorldProviderKind::Net, peer_id),
            Some(peer_id),
        ));
    }
    res
}

pub(super) fn hook_net_recv_ready(id: SimObjectId, token: u64) -> Result<bool, IoError> {
    with_active(|state| {
        let unit = state.coordinator.current_unit;
        state
            .coordinator
            .world
            .net
            .recv_ready(SimSocketId(id), token, unit)
    })
}

pub(super) fn hook_net_recv(
    id: SimObjectId,
    buf: &mut [u8],
    token: u64,
) -> Result<Option<usize>, IoError> {
    let res = with_active(|state| {
        let unit = state.coordinator.current_unit;
        state
            .coordinator
            .world
            .net
            .recv(SimSocketId(id), buf, token, unit)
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

pub(super) fn hook_net_send(
    id: SimObjectId,
    prefix: &[u8],
    tail: &[u8],
    token: u64,
) -> Result<Option<usize>, IoError> {
    let res = with_active(|state| {
        let now = state.coordinator.now_world_ns;
        let seq = state.coordinator.alloc_event_seq();
        let unit = state.coordinator.current_unit;
        let (sent_opt, wakes) = state.coordinator.world.net.send(
            SimSocketId(id),
            prefix,
            tail,
            now,
            seq,
            token,
            unit,
        )?;
        let sent_count = if let Some((count, flight)) = sent_opt {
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
            Some(count)
        } else {
            None
        };
        let next_seq = &mut state.coordinator.next_event_seq;
        let mut alloc = || {
            let s = SimEventSeq(*next_seq);
            *next_seq += 1;
            s
        };
        let (arms, cancels) = state.coordinator.world.net.sync_socket_stall_deadlines(
            SimSocketId(id),
            now,
            &mut alloc,
        );
        apply_deadline_updates(&mut state.coordinator, arms, cancels);
        Ok((sent_count, wakes))
    });
    match res {
        Ok((sent, wakes)) => {
            apply_net_wakes(wakes);
            if sent.is_some() {
                hook_on_crossing(CrossingPoint::after(
                    CrossingKind::WorldProviderOp(WorldProviderKind::Net, id),
                    Some(id),
                ));
            }
            Ok(sent)
        }
        Err(err) => Err(err),
    }
}

pub(super) fn hook_net_local_addr(id: SimObjectId) -> Result<SimNetAddr, IoError> {
    with_active(|state| {
        state
            .coordinator
            .world
            .net
            .local_addr(SimSocketId(id))
            .map(SimNetAddr::from)
    })
}

pub(super) fn hook_net_peer_addr(id: SimObjectId) -> Result<SimNetAddr, IoError> {
    with_active(|state| {
        state
            .coordinator
            .world
            .net
            .peer_addr(SimSocketId(id))
            .map(SimNetAddr::from)
    })
}

pub(super) fn hook_net_resolve(
    hostname: &str,
    max_addrs: usize,
) -> Result<Vec<SimNetAddr>, IoError> {
    with_active(|state| {
        let addrs = state.coordinator.world.net.resolve(hostname, max_addrs)?;
        Ok(addrs
            .into_iter()
            .map(|ip| SimNetAddr::from(SocketAddr::new(ip, 0)))
            .collect())
    })
}

pub(super) fn hook_net_abort(id: SimObjectId, token: u64) {
    with_active(|state| state.coordinator.world.net.abort(SimSocketId(id), token));
}

pub(super) fn hook_net_release(id: SimObjectId, part: u8) {
    let wakes = with_active(|state| {
        let (wakes, cancels) = {
            let world = &mut state.coordinator.world;
            let sock = SimSocketId(id);
            let unfunded = world.handover.unfunded.remove(&sock);
            let payer = world.handover.payer.get(&sock).copied();
            let (net, allowances) = world.tcp_scope(payer);
            let events = net.release_with_allowances(sock, part, (!unfunded).then_some(allowances));
            if net.socket_meta(sock).is_none_or(|m| m.kernel_charge == 0) {
                world.handover.payer.remove(&sock);
            }
            events
        };
        apply_deadline_updates(&mut state.coordinator, Vec::new(), cancels);
        wakes
    });
    apply_net_wakes(wakes);
}

pub(super) fn hook_net_detach(id: SimObjectId) {
    with_active(|state| {
        state
            .coordinator
            .world
            .net
            .detach_for_crossing(SimSocketId(id));
    });
    hook_on_crossing(CrossingPoint::before(
        CrossingKind::WorldProviderOp(WorldProviderKind::Net, id),
        Some(id),
    ));
}

pub(super) fn hook_net_attach(id: SimObjectId, local_key: u64) -> Ready {
    let edge = with_active(|state| {
        let owner = state.coordinator.current_unit.unwrap_or(SimUnitId(0));
        state
            .coordinator
            .world
            .net
            .attach_after_crossing(SimSocketId(id), owner, local_key)
    });
    hook_on_crossing(CrossingPoint::after(
        CrossingKind::WorldProviderOp(WorldProviderKind::Net, id),
        Some(id),
    ));
    edge
}

fn parse_u64_words(text: &str) -> Option<Vec<u64>> {
    let mut out = Vec::new();
    for part in text.split(' ') {
        if part.is_empty() {
            return None;
        }
        out.push(part.parse::<u64>().ok()?);
    }
    Some(out)
}

fn parse_ip_at(words: &[u64], at: usize) -> Option<std::net::IpAddr> {
    if words.len() < at + 3 {
        return None;
    }
    match words[at] {
        4 if words[at + 1] <= u64::from(u32::MAX) && words[at + 2] == 0 => Some(
            std::net::IpAddr::V4(std::net::Ipv4Addr::from(words[at + 1] as u32)),
        ),
        6 => {
            let bits = (u128::from(words[at + 1]) << 64) | u128::from(words[at + 2]);
            Some(std::net::IpAddr::V6(std::net::Ipv6Addr::from(bits)))
        }
        _ => None,
    }
}

pub(super) fn hook_net_control(root: &str, path: &str) -> Result<bool, IoError> {
    match path {
        "sim-net-link" => {
            let Some(words) = parse_u64_words(root) else {
                return Ok(false);
            };
            if words.len() < 7 {
                return Ok(false);
            }
            let (Some(from), Some(to)) = (parse_ip_at(&words, 1), parse_ip_at(&words, 4)) else {
                return Ok(false);
            };
            let (applied, wakes) = with_active(|state| {
                let now = state.coordinator.now_world_ns;
                let (applied, wakes, sync_deadlines) = match words[0] {
                    0 if words.len() == 7 => {
                        (true, state.coordinator.world.net.restore(from, to), true)
                    }
                    1 if words.len() == 7 => (
                        true,
                        state
                            .coordinator
                            .world
                            .net
                            .cut(from, to, crate::net::SimPartition::Stall),
                        true,
                    ),
                    2 if words.len() == 7 => (
                        true,
                        state
                            .coordinator
                            .world
                            .net
                            .cut(from, to, crate::net::SimPartition::Break),
                        true,
                    ),
                    3 if words.len() == 7 => {
                        state.coordinator.world.net.set_source_ip(Some(from));
                        (true, Vec::new(), false)
                    }
                    4 if words.len() == 9 && words[7] <= 65535 && words[8] <= 65535 => {
                        let ok = state.coordinator.world.net.black_hole(
                            SocketAddr::new(from, words[7] as u16),
                            SocketAddr::new(to, words[8] as u16),
                        );
                        (ok, Vec::new(), false)
                    }
                    5 if words.len() == 9 && words[7] <= 65535 && words[8] <= 65535 => {
                        match state.coordinator.world.net.abort_connection(
                            SocketAddr::new(from, words[7] as u16),
                            SocketAddr::new(to, words[8] as u16),
                        ) {
                            Some(wakes) => (true, wakes, false),
                            None => (false, Vec::new(), false),
                        }
                    }
                    _ => (false, Vec::new(), false),
                };
                if sync_deadlines {
                    let next_seq = &mut state.coordinator.next_event_seq;
                    let mut alloc = || {
                        let s = SimEventSeq(*next_seq);
                        *next_seq += 1;
                        s
                    };
                    let (arms, cancels) = state
                        .coordinator
                        .world
                        .net
                        .sync_all_stall_deadlines(now, &mut alloc);
                    apply_deadline_updates(&mut state.coordinator, arms, cancels);
                }
                (applied, wakes)
            });
            if !wakes.is_empty() {
                apply_net_wakes(wakes);
            }
            if applied {
                hook_on_crossing(CrossingPoint::after(
                    CrossingKind::WorldProviderOp(WorldProviderKind::Net, SimObjectId(0)),
                    None,
                ));
            }
            Ok(applied)
        }
        "sim-udp-link" => {
            const UDP_PPM: u64 = 1_000_000;
            let Some(words) = parse_u64_words(root) else {
                return Ok(false);
            };
            if words.len() < 7 {
                return Ok(false);
            }
            let (Some(from), Some(to)) = (parse_ip_at(&words, 1), parse_ip_at(&words, 4)) else {
                return Ok(false);
            };
            let applied = with_active(|state| match words[0] {
                0 if words.len() == 7 => {
                    state.coordinator.world.udp.restore_link(from, to);
                    true
                }
                1 if words.len() == 7 => {
                    state
                        .coordinator
                        .world
                        .udp
                        .set_link(from, to, crate::udp::SimUdpLink::Cut);
                    true
                }
                2 if words.len() == 13 => {
                    let loss = words[7];
                    let delay_ns = words[8];
                    let jitter_ns = words[9];
                    let reorder = words[10];
                    let reorder_ns = words[11];
                    let duplicate = words[12];
                    if loss > UDP_PPM
                        || reorder > UDP_PPM
                        || duplicate > UDP_PPM
                        || jitter_ns == u64::MAX
                    {
                        return false;
                    }
                    state.coordinator.world.udp.set_link(
                        from,
                        to,
                        crate::udp::SimUdpLink::Impaired(crate::udp::SimUdpImpairment {
                            loss,
                            delay_ns,
                            jitter_ns,
                            reorder,
                            reorder_ns,
                            duplicate,
                        }),
                    );
                    true
                }
                _ => false,
            });
            if applied {
                hook_on_crossing(CrossingPoint::after(
                    CrossingKind::WorldProviderOp(WorldProviderKind::Udp, SimObjectId(0)),
                    None,
                ));
            }
            Ok(applied)
        }
        "sim-world-ctrl" => {
            let parts: Vec<&str> = root.split(' ').collect();
            let (applied, crossing_kind) = with_active(|state| match parts.as_slice() {
                ["handover", args @ ..] => {
                    let unit = state.coordinator.current_unit.unwrap_or_default();
                    let world = &mut state.coordinator.world;
                    let ok = world.handover.control(unit, args, &mut world.allowances);
                    (
                        ok,
                        Some(CrossingKind::WorldProviderOp(
                            WorldProviderKind::Net,
                            SimObjectId(0),
                        )),
                    )
                }
                ["net-config", q, f, lat] => {
                    let (Ok(queue_bytes), Ok(fragment_bytes), Ok(latency_ns)) =
                        (q.parse::<u64>(), f.parse::<u64>(), lat.parse::<u64>())
                    else {
                        return (false, None);
                    };
                    if queue_bytes == 0 || fragment_bytes == 0 {
                        return (false, None);
                    }
                    let mut cfg = state.coordinator.world.net.config();
                    cfg.queue_bytes = queue_bytes;
                    cfg.fragment_bytes = fragment_bytes;
                    cfg.latency_ns = latency_ns;
                    state.coordinator.world.net.set_config(cfg);
                    (
                        true,
                        Some(CrossingKind::WorldProviderOp(
                            WorldProviderKind::Net,
                            SimObjectId(0),
                        )),
                    )
                }
                ["net-allowances", tcp, udp, busy, hw, os] => {
                    let (
                        Ok(tcp_kernel_bytes),
                        Ok(udp_kernel_bytes),
                        Ok(busy_poll_us),
                        Ok(hw_flag),
                        Ok(os_flag),
                    ) = (
                        tcp.parse::<u64>(),
                        udp.parse::<u64>(),
                        busy.parse::<u32>(),
                        hw.parse::<u8>(),
                        os.parse::<u8>(),
                    )
                    else {
                        return (false, None);
                    };
                    let os_profile = match os_flag {
                        0 => crate::allowances::SimOsProfile::Linux,
                        1 => crate::allowances::SimOsProfile::Darwin,
                        _ => return (false, None),
                    };
                    state.coordinator.world.allowances.tcp_kernel_bytes = tcp_kernel_bytes;
                    state.coordinator.world.allowances.udp_kernel_bytes = udp_kernel_bytes;
                    state.coordinator.world.allowances.busy_poll_us = busy_poll_us;
                    state.coordinator.world.allowances.hw_timestamps = hw_flag != 0;
                    state.coordinator.world.allowances.os_profile = os_profile;
                    (
                        true,
                        Some(CrossingKind::WorldProviderOp(
                            WorldProviderKind::Net,
                            SimObjectId(0),
                        )),
                    )
                }
                ["skew", mode] => {
                    let skew_mode = match *mode {
                        "0" | "off" => crate::profile::SkewMode::Off,
                        "1" | "bounded" => crate::profile::SkewMode::Bounded,
                        "2" | "adversarial" => crate::profile::SkewMode::Adversarial,
                        _ => return (false, None),
                    };
                    state.coordinator.profile.skew_mode = skew_mode;
                    (
                        true,
                        Some(CrossingKind::WorldProviderOp(
                            WorldProviderKind::Clock,
                            SimObjectId(0),
                        )),
                    )
                }
                ["clock-drift", cid, rate] => {
                    let (Ok(clock_id), Ok(rate_ppm)) = (cid.parse::<u64>(), rate.parse::<i64>())
                    else {
                        return (false, None);
                    };
                    let ok = state
                        .coordinator
                        .world
                        .clock
                        .try_set_rate_ppm(SimClockId(clock_id), rate_ppm);
                    (
                        ok,
                        ok.then_some(CrossingKind::WorldProviderOp(
                            WorldProviderKind::Clock,
                            SimObjectId(clock_id),
                        )),
                    )
                }
                ["clock-pause", cid, start, end] => {
                    let (Ok(clock_id), Ok(start_ns), Ok(end_ns)) =
                        (cid.parse::<u64>(), start.parse::<u64>(), end.parse::<u64>())
                    else {
                        return (false, None);
                    };
                    let ok = state.coordinator.world.clock.try_add_pause(
                        SimClockId(clock_id),
                        start_ns,
                        end_ns,
                    );
                    (
                        ok,
                        ok.then_some(CrossingKind::WorldProviderOp(
                            WorldProviderKind::Clock,
                            SimObjectId(clock_id),
                        )),
                    )
                }
                ["clock-step", cid, at, by] => {
                    let (Ok(clock_id), Ok(at_ns), Ok(by_ns)) =
                        (cid.parse::<u64>(), at.parse::<u64>(), by.parse::<u64>())
                    else {
                        return (false, None);
                    };
                    let seq = state.coordinator.alloc_event_seq();
                    let ok = state.coordinator.world.clock.add_step(
                        SimClockId(clock_id),
                        at_ns,
                        by_ns,
                        seq,
                    );
                    (
                        ok,
                        ok.then_some(CrossingKind::WorldProviderOp(
                            WorldProviderKind::Clock,
                            SimObjectId(clock_id),
                        )),
                    )
                }
                _ => (false, None),
            });
            if applied && let Some(kind) = crossing_kind {
                hook_on_crossing(CrossingPoint::after(kind, None));
            }
            Ok(applied)
        }
        _ => Ok(false),
    }
}

pub(super) fn hook_udp_create(
    opts: SimUdpCreateOpts,
) -> Result<(Vec<SimObjectId>, SimNetAddr), IoError> {
    let res = with_active(|state| {
        let count = usize::from(opts.members.max(1));
        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            ids.push(state.coordinator.alloc_object_id());
        }
        let owner = state.coordinator.current_unit.unwrap_or(SimUnitId(0));
        let steer = if opts.steer_quic {
            SimUdpSteer::Quic
        } else {
            SimUdpSteer::Hash
        };
        let bound = state.coordinator.world.udp.create(
            ids.clone(),
            owner,
            SocketAddr::from(opts.endpoint),
            opts.bind,
            opts.slots,
            opts.slot_bytes,
            steer,
        )?;
        Ok((ids, SimNetAddr::from(bound)))
    });
    if let Ok((ref ids, _)) = res
        && let Some(&first) = ids.first()
    {
        hook_on_crossing(CrossingPoint::after(
            CrossingKind::WorldProviderOp(WorldProviderKind::Udp, first),
            Some(first),
        ));
    }
    res
}

pub(super) fn hook_udp_local_addr(id: SimObjectId) -> Result<SimNetAddr, IoError> {
    with_active(|state| {
        state
            .coordinator
            .world
            .udp
            .local_addr(id)
            .map(SimNetAddr::from)
    })
}

pub(super) fn hook_udp_send(
    id: SimObjectId,
    data: &[u8],
    packets: &[SimUdpTxDesc],
) -> Result<usize, IoError> {
    let res = with_active(|state| {
        let now = state.coordinator.now_world_ns;
        let mut batch = Vec::with_capacity(packets.len());
        for p in packets {
            let end = p.offset.saturating_add(p.len).min(data.len());
            let slice = if p.offset <= end {
                &data[p.offset..end]
            } else {
                &[]
            };
            batch.push((SocketAddr::from(p.to), p.ecn, slice));
        }
        let next_seq_base = &mut state.coordinator.next_event_seq;
        let (sent, wakes, scheduled) = state.coordinator.world.udp.send(id, now, &batch, || {
            let s = SimEventSeq(*next_seq_base);
            *next_seq_base += 1;
            s
        })?;
        for flight in scheduled {
            let arrive = flight.arrive_at_ns;
            let fseq = flight.seq;
            let obj = flight.target_binding.unwrap_or(id);
            state.coordinator.schedule_world_event_with_seq(
                arrive,
                EventDomain::WorldUdp,
                obj,
                fseq,
                None,
                move |_t_world| {
                    let wakes =
                        with_active(|st| st.coordinator.world.udp.deliver_flight(arrive, fseq));
                    apply_udp_wakes(wakes);
                },
            );
        }
        Ok((sent, wakes))
    });
    match res {
        Ok((sent, wakes)) => {
            apply_udp_wakes(wakes);
            hook_on_crossing(CrossingPoint::after(
                CrossingKind::WorldProviderOp(WorldProviderKind::Udp, id),
                Some(id),
            ));
            Ok(sent)
        }
        Err(err) => Err(err),
    }
}

pub(super) fn hook_udp_recv(
    id: SimObjectId,
    out_bytes: &mut [u8],
    max_packets: usize,
    waits: bool,
    token: u64,
) -> Result<Option<(usize, Vec<SimUdpRxDesc>)>, IoError> {
    let res = with_active(|state| {
        let unit = state.coordinator.current_unit;
        let got =
            state
                .coordinator
                .world
                .udp
                .recv(id, out_bytes, max_packets, waits, token, unit)?;
        Ok(got.map(|(written, recs)| {
            let descs = recs
                .into_iter()
                .map(|(peer, offset, len, appended, ecn)| SimUdpRxDesc {
                    peer: SimNetAddr::from(peer),
                    offset,
                    len,
                    appended,
                    ecn,
                })
                .collect();
            (written, descs)
        }))
    });
    if let Ok(Some(_)) = res {
        hook_on_crossing(CrossingPoint::after(
            CrossingKind::WorldProviderOp(WorldProviderKind::Udp, id),
            Some(id),
        ));
    }
    res
}

pub(super) fn hook_udp_abort(id: SimObjectId, token: u64) {
    with_active(|state| state.coordinator.world.udp.abort(id, token));
}

pub(super) fn hook_udp_release(id: SimObjectId) {
    with_active(|state| state.coordinator.world.udp.release(id));
}

pub(super) fn hook_udp_detach(id: SimObjectId) {
    with_active(|state| {
        state.coordinator.world.udp.detach_for_crossing(id);
    });
    hook_on_crossing(CrossingPoint::before(
        CrossingKind::WorldProviderOp(WorldProviderKind::Udp, id),
        Some(id),
    ));
}

pub(super) fn hook_udp_attach(id: SimObjectId) {
    let has_pending = with_active(|state| {
        let owner = state.coordinator.current_unit.unwrap_or(SimUnitId(0));
        state.coordinator.world.udp.attach_after_crossing(id, owner)
    });
    if has_pending && let Some(owner) = with_active(|st| st.coordinator.current_unit) {
        wake_sim_unit_key(owner);
    }
    hook_on_crossing(CrossingPoint::after(
        CrossingKind::WorldProviderOp(WorldProviderKind::Udp, id),
        Some(id),
    ));
}

pub(super) fn hook_fs_request(request: *mut Request, token: u64) -> Step {
    let (step, op_obj) = with_active(|state| {
        let now = state.coordinator.now_world_ns;
        let unit = state.coordinator.current_unit;
        // SAFETY: `request` follows the pinned Hirsel `Provider` callback contract.
        let (step, scheduled) = unsafe {
            state
                .coordinator
                .world
                .fs
                .handle_request(&mut *request, token, now, unit)
        };
        let obj = if let Some(sched) = scheduled {
            let tok = sched.token;
            let target_unit = sched.unit;
            let mount_obj = sched.mount.0;
            state.coordinator.schedule_world_event(
                sched.complete_at_ns,
                EventDomain::WorldFs,
                mount_obj,
                target_unit,
                move |_t_world| {
                    with_active(|st| st.coordinator.world.fs.mark_delayed_ready(tok));
                    if tok != 0 {
                        hirsel_core_ready(tok);
                    }
                    if let Some(u) = target_unit {
                        wake_sim_unit_key(u);
                    }
                },
            );
            None
        } else {
            // SAFETY: request is valid for reading its handle.
            let handle = unsafe { (*request).handle };
            Some(
                state
                    .coordinator
                    .world
                    .fs
                    .mount_for_dir(handle)
                    .map_or(SimObjectId(handle), |m| m.0),
            )
        };
        (step, obj)
    });
    if let Some(obj) = op_obj {
        hook_on_crossing(CrossingPoint::after(
            CrossingKind::WorldProviderOp(WorldProviderKind::Fs, obj),
            Some(obj),
        ));
    }
    step
}

pub(super) fn hook_fs_abort(_request: *mut Request, _token: u64, _reason: u8) -> Outcome {
    Outcome::default()
}
