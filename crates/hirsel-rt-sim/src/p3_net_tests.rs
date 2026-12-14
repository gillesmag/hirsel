use crate::{
    NET_ERR_EXHAUSTED, NET_ERR_OPTION_UNSUPPORTED, NET_ERR_RESET, SimAllowances, SimClockConfig,
    SimClockId, SimCoordinator, SimEventSeq, SimNetConfig, SimNetOwner, SimOsProfile, SimPartition,
    SimProfile, SimSocketId, SimStrategy, SkewMode, WorldSimNet, clock::WorldSimClock,
    net::SimDeadlineKind, phc_ns,
};
use hirsel_core_net::tcp_options::{
    StampQuality, TcpKeepalive, TcpOptionUpdate, TcpOptions, TcpState, TimestampConfig,
    TimestampDomain, TimestampMask, TxStage,
};
use hirsel_rt_kernel::{
    readiness::Readies,
    sim_hooks::{SimObjectId, SimSharedSent, SimSharedTaken},
};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

fn addr(last: u8, port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, last)), port)
}

fn sw_rx_tx_stamps() -> TimestampConfig {
    TimestampConfig {
        domain: TimestampDomain::Software,
        mask: TimestampMask {
            rx: true,
            tx_sched: true,
            tx_sw: true,
            tx_hw: false,
            tx_ack: true,
        },
    }
}

fn hw_rx_tx_stamps() -> TimestampConfig {
    TimestampConfig {
        domain: TimestampDomain::Hardware,
        mask: TimestampMask {
            rx: true,
            tx_sched: false,
            tx_sw: false,
            tx_hw: true,
            tx_ack: false,
        },
    }
}

#[test]
fn p3_allowances_and_darwin_profile_enforcement() {
    let mut net = WorldSimNet::new(0x9541_0001);
    net.set_config(SimNetConfig {
        queue_bytes: 65536,
        fragment_bytes: 1460,
        latency_ns: 2_000_000,
        random_fragments: false,
    });
    net.set_source_ip(Some(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))));
    let mut allowances = SimAllowances::new(32_768, 65_536, 100, false, SimOsProfile::Linux);

    let l_id = SimSocketId(SimObjectId(1));
    let c_id = SimSocketId(SimObjectId(2));
    let s_id = SimSocketId(SimObjectId(3));

    let too_busy = TcpOptions {
        busy_poll_us: 101,
        ..TcpOptions::default()
    };
    assert_eq!(
        net.listen_with(
            l_id,
            SimNetOwner::Detached,
            addr(2, 9000),
            4,
            too_busy,
            None,
            Some(&mut allowances),
        )
        .unwrap_err(),
        NET_ERR_EXHAUSTED
    );

    let want_hw = TcpOptions {
        stamps: Some(hw_rx_tx_stamps()),
        ..TcpOptions::default()
    };
    assert_eq!(
        net.listen_with(
            l_id,
            SimNetOwner::Detached,
            addr(2, 9000),
            4,
            want_hw,
            None,
            Some(&mut allowances),
        )
        .unwrap_err(),
        NET_ERR_EXHAUSTED
    );

    let sized = TcpOptions {
        recv_bytes: 8192,
        send_bytes: 8192,
        busy_poll_us: 50,
        quick_ack: true,
        user_timeout_ms: 250,
        ..TcpOptions::default()
    };
    let bound = net
        .listen_with(
            l_id,
            SimNetOwner::Detached,
            addr(2, 9000),
            4,
            sized,
            None,
            Some(&mut allowances),
        )
        .expect("listen_with within budget");
    assert_eq!(allowances.tcp_reserved_bytes, 16_384);

    let _ = net
        .connect_with(
            c_id,
            s_id,
            SimNetOwner::Detached,
            bound,
            false,
            sized,
            None,
            Some(&mut allowances),
        )
        .expect("connect_with fills remaining budget");
    assert_eq!(allowances.tcp_reserved_bytes, 32_768);

    let eff_linux = net.tcp_options(c_id, &allowances).expect("linux options");
    assert_eq!(eff_linux.recv_bytes_requested, 8192);
    assert_eq!(eff_linux.recv_bytes_actual, 16_384);
    assert_eq!(eff_linux.send_bytes_requested, 8192);
    assert_eq!(eff_linux.send_bytes_actual, 16_384);
    assert!(eff_linux.quick_ack_supported);
    assert_eq!(eff_linux.busy_poll_us, 50);

    let info_linux = net.tcp_info(c_id, &allowances).expect("linux tcp_info");
    assert_eq!(info_linux.state, TcpState::Established);
    assert_eq!(info_linux.rtt_us, 4000);
    assert_eq!(info_linux.snd_mss, 1460);
    assert!(info_linux.min_rtt_us.is_some());
    assert!(info_linux.reordering.is_some());
    assert!(info_linux.bytes_acked.is_some());
    assert!(info_linux.delivery_rate_app_limited.is_some());
    assert_eq!(info_linux.unsent_bytes, Some(0));
    assert_eq!(info_linux.peer_window_bytes, None);
    let listener_linux = net
        .tcp_info(l_id, &allowances)
        .expect("linux listener info");
    assert_eq!(listener_linux.unsent_bytes, Some(0));
    assert_eq!(listener_linux.peer_window_bytes, None);

    assert_eq!(
        net.accept_with(l_id, SimNetOwner::Detached, 0, None, Some(&mut allowances))
            .unwrap_err(),
        NET_ERR_EXHAUSTED
    );
    assert_eq!(allowances.tcp_reserved_bytes, 32_768);
    assert_eq!(
        net.tcp_info(c_id, &allowances).unwrap().state,
        TcpState::CloseWait
    );

    let mut darwin = SimAllowances::new(65_536, 65_536, 100, false, SimOsProfile::Darwin);
    let d_listener = SimSocketId(SimObjectId(10));
    assert_eq!(
        net.listen_with(
            d_listener,
            SimNetOwner::Detached,
            addr(2, 9010),
            4,
            TcpOptions {
                busy_poll_us: 200,
                ..TcpOptions::default()
            },
            None,
            Some(&mut darwin),
        )
        .unwrap_err(),
        NET_ERR_EXHAUSTED
    );
    assert_eq!(
        net.listen_with(
            d_listener,
            SimNetOwner::Detached,
            addr(2, 9010),
            4,
            TcpOptions {
                stamps: Some(hw_rx_tx_stamps()),
                ..TcpOptions::default()
            },
            None,
            Some(&mut darwin),
        )
        .unwrap_err(),
        NET_ERR_EXHAUSTED
    );
    for unsupported in [
        TcpOptions {
            quick_ack: true,
            ..TcpOptions::default()
        },
        TcpOptions {
            user_timeout_ms: 50,
            ..TcpOptions::default()
        },
        TcpOptions {
            busy_poll_us: 50,
            ..TcpOptions::default()
        },
        TcpOptions {
            stamps: Some(sw_rx_tx_stamps()),
            ..TcpOptions::default()
        },
    ] {
        assert_eq!(
            net.listen_with(
                d_listener,
                SimNetOwner::Detached,
                addr(2, 9010),
                4,
                unsupported,
                None,
                Some(&mut darwin),
            )
            .unwrap_err(),
            NET_ERR_OPTION_UNSUPPORTED
        );
    }
    let eff_darwin = net.tcp_options(c_id, &darwin).expect("darwin options");
    assert_eq!(eff_darwin.recv_bytes_actual, 8192);
    assert_eq!(eff_darwin.send_bytes_actual, 8192);
    assert!(!eff_darwin.quick_ack_supported);
    assert_eq!(
        net.tcp_quick_ack(c_id, &darwin).unwrap_err(),
        NET_ERR_OPTION_UNSUPPORTED
    );
    let mut seq = 1u64;
    let mut alloc = || {
        let s = SimEventSeq(seq);
        seq += 1;
        s
    };
    assert_eq!(
        net.tcp_set_option(
            c_id,
            TcpOptionUpdate::UserTimeoutMs(100),
            &darwin,
            0,
            &mut alloc,
        )
        .unwrap_err(),
        NET_ERR_OPTION_UNSUPPORTED
    );

    let info_darwin = net.tcp_info(c_id, &darwin).expect("darwin tcp_info");
    assert_eq!(info_darwin.state, TcpState::CloseWait);
    assert_eq!(info_darwin.rtt_us, 4000);
    assert_eq!(info_darwin.min_rtt_us, None);
    assert_eq!(info_darwin.reordering, None);
    assert_eq!(info_darwin.lost_packets, None);
    assert_eq!(info_darwin.unacked_packets, None);
    assert_eq!(info_darwin.pacing_rate_bps, None);
    assert_eq!(info_darwin.delivery_rate_bps, None);
    assert_eq!(info_darwin.delivery_rate_app_limited, None);
    assert_eq!(info_darwin.unsent_bytes, None);
    assert_eq!(info_darwin.peer_window_bytes, None);

    let _ = net.release_with_allowances(l_id, 0, Some(&mut allowances));
    assert_eq!(allowances.tcp_reserved_bytes, 16_384);
    let _ = net.release_with_allowances(c_id, 0, Some(&mut allowances));
    assert_eq!(allowances.tcp_reserved_bytes, 0);
}

#[test]
fn p3_stall_user_timeout_and_keepalive_exact_t_world() {
    let mut coord = SimCoordinator::with_profile(
        0x9541_0002,
        SimProfile {
            strategy: SimStrategy::Uniform,
            skew_mode: SkewMode::Off,
            max_arrival_deferral: 8,
        },
    );
    let unit = coord.register_unit();
    let client_ip = IpAddr::V4(Ipv4Addr::new(10, 0, 1, 1));
    let server_ip = IpAddr::V4(Ipv4Addr::new(10, 0, 1, 2));
    coord.world.net.set_source_ip(Some(client_ip));
    coord.world.net.set_config(SimNetConfig {
        queue_bytes: 1024,
        fragment_bytes: 1024,
        latency_ns: 0,
        random_fragments: false,
    });

    let listener = SimSocketId(coord.alloc_object_id());
    let c1 = SimSocketId(coord.alloc_object_id());
    let s1 = SimSocketId(coord.alloc_object_id());
    let bound = coord
        .world
        .net
        .listen(
            listener,
            SimNetOwner::Unit(unit),
            SocketAddr::new(server_ip, 9100),
            4,
        )
        .unwrap();
    let ut_opts = TcpOptions {
        user_timeout_ms: 50,
        ..TcpOptions::default()
    };
    let _ = coord
        .world
        .net
        .connect_with(
            c1,
            s1,
            SimNetOwner::Unit(unit),
            bound,
            false,
            ut_opts,
            None,
            None,
        )
        .unwrap();
    let _ = coord
        .world
        .net
        .accept(listener, SimNetOwner::Unit(unit), 0, Some(unit))
        .unwrap()
        .unwrap();

    let _ = coord
        .world
        .net
        .cut(client_ip, server_ip, SimPartition::Stall);
    let seq = coord.alloc_event_seq();
    let (sent, _) = coord
        .world
        .net
        .send(c1, b"stalled-data", &[], 0, seq, 7, Some(unit))
        .unwrap();
    assert!(sent.is_none());

    let mut local_seq = 100u64;
    let mut next_seq = || {
        local_seq += 1;
        SimEventSeq(local_seq)
    };
    let (arms, cancels) = coord
        .world
        .net
        .sync_socket_stall_deadlines(c1, 0, &mut next_seq);
    assert!(cancels.is_empty());
    assert_eq!(arms.len(), 1);
    assert_eq!(arms[0].kind, SimDeadlineKind::UserTimeout);
    assert_eq!(arms[0].at_world_ns, 50_000_000);

    let arm = arms[0];
    let _ = coord
        .world
        .net
        .fire_stall_deadline(arm.socket, arm.kind, arm.generation);
    assert_eq!(
        coord.world.net.recv_ready(c1, 0, None).unwrap_err(),
        NET_ERR_RESET
    );
    let info = coord
        .world
        .net
        .tcp_info(c1, &coord.world.allowances)
        .unwrap();
    assert_eq!(info.state, TcpState::Close);
    assert_eq!(info.retransmits, 1);

    let _ = coord.world.net.restore(client_ip, server_ip);
    let c2 = SimSocketId(coord.alloc_object_id());
    let s2 = SimSocketId(coord.alloc_object_id());
    let ka_opts = TcpOptions {
        keepalive: Some(TcpKeepalive {
            idle_s: 1,
            interval_s: 2,
            count: 3,
        }),
        ..TcpOptions::default()
    };
    let _ = coord
        .world
        .net
        .connect_with(
            c2,
            s2,
            SimNetOwner::Unit(unit),
            bound,
            false,
            ka_opts,
            None,
            None,
        )
        .unwrap();
    let _ = coord
        .world
        .net
        .accept(listener, SimNetOwner::Unit(unit), 0, Some(unit))
        .unwrap()
        .unwrap();
    let _ = coord
        .world
        .net
        .cut(client_ip, server_ip, SimPartition::Stall);
    let (ka_arms, _) = coord
        .world
        .net
        .sync_socket_stall_deadlines(c2, 1_000_000, &mut next_seq);
    assert_eq!(ka_arms.len(), 1);
    assert_eq!(ka_arms[0].kind, SimDeadlineKind::Keepalive);
    assert_eq!(ka_arms[0].at_world_ns, 1_000_000 + 7_000_000_000);

    let _ = coord.world.net.restore(client_ip, server_ip);
    let (arms_after, cancels_after) =
        coord
            .world
            .net
            .sync_socket_stall_deadlines(c2, 2_000_000, &mut next_seq);
    assert!(arms_after.is_empty());
    assert_eq!(cancels_after.len(), 1);
    let _ = coord.world.net.fire_stall_deadline(
        ka_arms[0].socket,
        ka_arms[0].kind,
        ka_arms[0].generation,
    );
    assert!(coord.world.net.recv_ready(c2, 0, None).is_ok());
}

#[test]
fn p3_notsent_lowat_and_pipe_buffer_sizing() {
    let mut net = WorldSimNet::new(0x9541_0003);
    net.set_config(SimNetConfig {
        queue_bytes: 1024,
        fragment_bytes: 1024,
        latency_ns: 0,
        random_fragments: false,
    });
    let u = crate::SimUnitId(1);
    let l = SimSocketId(SimObjectId(1));
    let c = SimSocketId(SimObjectId(2));
    let s = SimSocketId(SimObjectId(3));
    let bound = net
        .listen(l, SimNetOwner::Unit(u), addr(2, 9200), 4)
        .unwrap();
    let opts = TcpOptions {
        send_bytes: 16,
        notsent_lowat: 8,
        ..TcpOptions::default()
    };
    let _ = net
        .connect_with(c, s, SimNetOwner::Unit(u), bound, false, opts, None, None)
        .unwrap();
    let _ = net
        .accept(l, SimNetOwner::Unit(u), 0, Some(u))
        .unwrap()
        .unwrap();

    let (sent, _) = net
        .send(c, b"0123456789", &[], 0, SimEventSeq(1), 0, Some(u))
        .unwrap();
    assert_eq!(sent.unwrap().0, 10);
    let linux = SimAllowances::new(0, 0, 0, false, SimOsProfile::Linux);
    let darwin = SimAllowances::new(0, 0, 0, false, SimOsProfile::Darwin);
    assert_eq!(net.tcp_info(c, &linux).unwrap().unsent_bytes, Some(10));
    assert_eq!(net.tcp_info(c, &darwin).unwrap().unsent_bytes, None);
    let (blocked, _) = net
        .send(c, b"abc", &[], 0, SimEventSeq(2), 42, Some(u))
        .unwrap();
    assert!(blocked.is_none());

    let mut buf = [0u8; 3];
    let (got, wakes) = net.recv(s, &mut buf, 0, Some(u)).unwrap();
    assert_eq!(got, Some(3));
    assert!(wakes.iter().any(|w| w.token == 42));
    assert_eq!(net.tcp_info(c, &linux).unwrap().unsent_bytes, Some(7));
}

fn run_stamp_scenario(
    seed: u64,
    hw_nic_stamping: bool,
    tx_queue_cap: usize,
) -> (u64, u64, Vec<(u32, TxStage, u64)>, u64) {
    let mut clock = WorldSimClock::new(seed);
    let c0 = SimClockId(0);
    clock.configure_primary(SimClockConfig {
        start_mono_ns: 100_000,
        start_wall_ms: 1_700_000_000_000,
        rate_ppm: 1_000,
        auto_advance: true,
    });
    assert!(clock.add_pause(c0, 10_000_000, 15_000_000));

    let mut net = WorldSimNet::new(seed);
    net.set_config(SimNetConfig {
        queue_bytes: 65536,
        fragment_bytes: 65536,
        latency_ns: 2_000_000,
        random_fragments: false,
    });
    let mut allowances = SimAllowances::default()
        .with_hw_nic_stamping(hw_nic_stamping)
        .with_tx_stamp_queue(tx_queue_cap);
    allowances.hw_timestamps = true;

    let l = SimSocketId(SimObjectId(1));
    let c = SimSocketId(SimObjectId(2));
    let s = SimSocketId(SimObjectId(3));
    let l_hw = SimSocketId(SimObjectId(4));
    let c_hw = SimSocketId(SimObjectId(5));
    let s_hw = SimSocketId(SimObjectId(6));

    let sw_opts = TcpOptions {
        stamps: Some(sw_rx_tx_stamps()),
        ..TcpOptions::default()
    };
    let bound = net
        .listen_with(
            l,
            SimNetOwner::Detached,
            addr(2, 9300),
            4,
            sw_opts,
            Some(c0),
            Some(&mut allowances),
        )
        .unwrap();
    let _ = net
        .connect_with(
            c,
            s,
            SimNetOwner::Detached,
            bound,
            false,
            sw_opts,
            Some(c0),
            Some(&mut allowances),
        )
        .unwrap();
    let _ = net
        .accept_with(l, SimNetOwner::Detached, 0, None, Some(&mut allowances))
        .unwrap()
        .unwrap();

    let set_id = SimObjectId(99);
    let readies = Readies::for_unit(hirsel_rt_kernel::unit::UnitKey::NONE);
    net.shared_open(set_id, readies, None);
    let tx_stamped = net.shared_add_writer(set_id, c, 7).unwrap();
    assert!(tx_stamped);
    net.shared_add_member(set_id, s, 8, None).unwrap();

    let t_send = 10_000_000u64;
    let mut seq_n = 1u64;
    let mut alloc_seq = || {
        let s = SimEventSeq(seq_n);
        seq_n += 1;
        s
    };
    let (sent, flight, _, tx_events) = net.shared_send(
        set_id,
        c,
        7,
        b"hello",
        &[],
        true,
        t_send,
        &mut alloc_seq,
        &clock,
        &allowances,
    );
    let (len, seq_cursor) = match sent {
        SimSharedSent::Committed { len, seq } => (len, seq),
        other => panic!("expected Committed, got {other:?}"),
    };
    assert_eq!(len, 5);
    assert_eq!(seq_cursor, 4);

    let flight = flight.expect("2ms latency flight");
    assert_eq!(flight.arrive_at_ns, 12_000_000);
    let _ = net.land_flight(flight.arrive_at_ns, flight.seq);

    for ev in tx_events {
        let _ = net.deliver_tx_stamp_event(ev, ev.at_world_ns, &clock, &allowances);
    }

    let mut buf = [0u8; 16];
    let taken = net
        .shared_take(set_id, &mut buf, true, &clock, &allowances)
        .0
        .unwrap();
    let rx_sw_ns = match taken {
        SimSharedTaken::Bytes { key, len, stamp } => {
            assert_eq!((key, len), (8, 5));
            let st = stamp.expect("software rx stamp");
            assert_eq!(st.domain, TimestampDomain::Software);
            assert_eq!(st.quality, StampQuality::Coalesced);
            assert_eq!(st.ns, clock.read_stamp_ns(c0, 12_000_000));
            assert_eq!(st.ns, clock.read_stamp_ns(c0, 10_000_000));
            st.ns
        }
        other => panic!("expected Bytes, got {other:?}"),
    };

    let mut tx_got = Vec::new();
    while let Some(st) = net.shared_tx_stamp(set_id) {
        assert_eq!(st.key, 7);
        tx_got.push((st.seq, st.stage, st.ns));
    }
    let dropped = net.shared_tx_stamps_dropped(set_id);

    let hw_opts = TcpOptions {
        stamps: Some(hw_rx_tx_stamps()),
        ..TcpOptions::default()
    };
    let bound_hw = net
        .listen_with(
            l_hw,
            SimNetOwner::Detached,
            addr(2, 9301),
            4,
            hw_opts,
            Some(c0),
            Some(&mut allowances),
        )
        .unwrap();
    let _ = net
        .connect_with(
            c_hw,
            s_hw,
            SimNetOwner::Detached,
            bound_hw,
            false,
            hw_opts,
            Some(c0),
            Some(&mut allowances),
        )
        .unwrap();
    let _ = net
        .accept_with(l_hw, SimNetOwner::Detached, 0, None, Some(&mut allowances))
        .unwrap()
        .unwrap();
    let (sent_hw, _) = net
        .send(c_hw, b"hi", &[], 20_000_000, alloc_seq(), 0, None)
        .unwrap();
    let (_, flight_hw) = sent_hw.unwrap();
    let flight_hw = flight_hw.unwrap();
    let _ = net.land_flight(flight_hw.arrive_at_ns, flight_hw.seq);
    let mut hw_buf = [0u8; 8];
    let (got_hw, _) = net
        .recv_stamped(s_hw, &mut hw_buf, 0, None, &clock, &allowances)
        .unwrap();
    let (_, hw_stamp) = got_hw.unwrap();
    let hw_stamp = hw_stamp.expect("hw stamp record");
    let rx_hw_ns = if hw_nic_stamping {
        assert_eq!(hw_stamp.domain, TimestampDomain::Hardware);
        assert_eq!(hw_stamp.quality, StampQuality::Coalesced);
        assert_eq!(hw_stamp.ns, phc_ns(seed, addr(2, 9301).ip(), 22_000_000));
        assert_ne!(hw_stamp.ns, clock.read_stamp_ns(c0, 22_000_000));
        hw_stamp.ns
    } else {
        assert_eq!(hw_stamp.quality, StampQuality::Unavailable);
        assert_eq!(hw_stamp.ns, 0);
        0
    };

    let (_, _, _, more_ev) = net.shared_send(
        set_id,
        c,
        7,
        b"xyz",
        &[],
        true,
        30_000_000,
        &mut alloc_seq,
        &clock,
        &allowances,
    );
    for ev in more_ev {
        let _ = net.deliver_tx_stamp_event(ev, ev.at_world_ns, &clock, &allowances);
    }
    net.shared_remove_writer(set_id, c, 7);
    assert!(net.shared_tx_stamp(set_id).is_none());

    (rx_sw_ns, rx_hw_ns, tx_got, dropped)
}

#[test]
fn p3_rx_tx_virtual_stamps_phc_overflow_and_seed_reproducibility() {
    let run1 = run_stamp_scenario(0x9541_CAFE, true, 64);
    let run2 = run_stamp_scenario(0x9541_CAFE, true, 64);
    assert_eq!(
        run1, run2,
        "same seed must reproduce timestamps bit-for-bit"
    );
    assert_eq!(run1.2.len(), 3);
    assert_eq!(run1.2[0].1, TxStage::Sched);
    assert_eq!(run1.2[1].1, TxStage::Software);
    assert_eq!(run1.2[2].1, TxStage::Ack);
    assert_eq!(run1.3, 0);

    let overflow = run_stamp_scenario(0x9541_CAFE, true, 2);
    assert_eq!(overflow.2.len(), 2);
    assert_eq!(overflow.3, 1);

    let no_hw = run_stamp_scenario(0x9541_CAFE, false, 64);
    assert_eq!(no_hw.1, 0);
}
