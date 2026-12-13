use crate::{
    EventDomain, NET_ERR_RESET, QuiescenceStep, SIM_SECTOR_BYTES, SimAllowances, SimClockConfig,
    SimClockId, SimCoordinator, SimEventSeq, SimFsFault, SimFsIoEvent, SimFsOutcome, SimMountId,
    SimNetConfig, SimNetOwner, SimObjectId, SimOsProfile, SimPartition, SimProfile, SimRunOutcome,
    SimSocketId, SimStrategy, SimUdpCapture, SimUdpCaptureRecord, SimUdpConfig, SimUdpLoss,
    SimUdpOwner, SimUdpSteer, SimUnitId, SkewMode, WorldSimNet, WorldSimUdp, launch_sim_with,
    sim_tests::{SIM_POOL_LOCK, cross_plain, run_root_fn, value_layout},
    steer_member, with_active_world,
};
use hirsel_rt_kernel::{
    Context,
    sim_hooks::{
        self, SimNetAddr, SimUdpCreateOpts, SimUdpTxDesc, net_attach, net_connect, net_detach,
        net_listen, net_recv, net_send, udp_attach, udp_create, udp_detach, udp_recv, udp_send,
    },
    tasks::{Join, hirsel_core_join, layout::TaskLayout},
    unit::spawn::SpawnEntry,
    units_lang::hirsel_core_spawn_unit,
};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Mutex,
};

#[derive(Clone, Copy)]
struct HandoffMsg {
    tcp_id: u64,
    udp_id: u64,
}

static LAW2_RESULT: Mutex<Option<(Vec<u8>, Vec<u8>, bool, bool)>> = Mutex::new(None);

unsafe extern "C" fn law2_receiver_unit(c: *mut Context, out: *mut u8, arg: *mut u8) -> u8 {
    // SAFETY: `arg` holds `(tcp_sim_id, udp_sim_id)` transferred across Unit boundary.
    let msg = unsafe { arg.cast::<HandoffMsg>().read() };
    let tcp_id = SimObjectId(msg.tcp_id);
    let udp_id = SimObjectId(msg.udp_id);

    let replayed_edge = net_attach(tcp_id, 0x1000);
    udp_attach(udp_id);

    let client_ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
    let server_ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));
    with_active_world(|w| {
        let _ = w.net.cut(client_ip, server_ip, SimPartition::Stall);
    });
    let mut stalled_buf = [0u8; 32];
    let stalled = net_recv(tcp_id, &mut stalled_buf, 0).expect("stalled recv must not reset");
    let saw_stall = stalled.is_none();

    with_active_world(|w| {
        let _ = w.net.restore(client_ip, server_ip);
    });
    let mut tcp_buf = [0u8; 32];
    let n = net_recv(tcp_id, &mut tcp_buf, 0)
        .expect("restored recv")
        .expect("buffered bytes ready after restore");
    let tcp_got = tcp_buf[..n].to_vec();

    let mut udp_buf = [0u8; 64];
    let (_, recs) = udp_recv(udp_id, &mut udp_buf, 4, false, 0)
        .expect("udp recv")
        .expect("udp datagram queued");
    assert_eq!(recs.len(), 1);
    let udp_got = udp_buf[recs[0].offset..recs[0].offset + recs[0].appended].to_vec();

    *LAW2_RESULT.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((tcp_got, udp_got, replayed_edge.is_readable(), saw_stall));

    let _ = c;
    unsafe {
        out.cast::<u64>().write(1);
    }
    0
}

unsafe extern "C" fn law2_root_unit(c: *mut Context, out: *mut u8, _arg: *mut u8) -> u8 {
    let client_ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
    let server_ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));
    with_active_world(|w| {
        w.net.set_config(SimNetConfig {
            queue_bytes: 4096,
            fragment_bytes: 4096,
            latency_ns: 0,
            random_fragments: false,
        });
        w.net.set_source_ip(Some(client_ip));
    });

    let (listener_id, listen_addr) =
        net_listen(SimNetAddr::from(SocketAddr::new(server_ip, 9000)), 8).expect("sim listen");
    let (client_id, _) = net_connect(listen_addr, false).expect("sim connect");
    let (server_id, _) = sim_hooks::net_accept(listener_id, 0)
        .expect("sim accept")
        .expect("queued peer");

    let udp_addr = SimNetAddr::from(SocketAddr::new(server_ip, 9001));
    let (udp_ids, bound_udp) = udp_create(SimUdpCreateOpts {
        endpoint: udp_addr,
        bind: true,
        slots: 8,
        slot_bytes: 2048,
        recv_bytes: 0,
        send_bytes: 0,
        members: 1,
        steer_quic: false,
    })
    .expect("sim udp bind");
    let udp_rx = udp_ids[0];
    let (udp_tx_ids, _) = udp_create(SimUdpCreateOpts {
        endpoint: SimNetAddr::from(SocketAddr::new(client_ip, 0)),
        bind: false,
        slots: 8,
        slot_bytes: 2048,
        recv_bytes: 0,
        send_bytes: 0,
        members: 1,
        steer_quic: false,
    })
    .expect("sim udp open");
    let udp_tx = udp_tx_ids[0];

    net_detach(server_id);
    udp_detach(udp_rx);

    let sent = net_send(client_id, b"hello-across-units", &[], 0)
        .expect("tcp send")
        .expect("sent bytes");
    assert_eq!(sent, 18);
    let udp_payload = b"udp-crossed-dgram";
    let sent_udp = udp_send(
        udp_tx,
        udp_payload,
        &[SimUdpTxDesc {
            to: bound_udp,
            offset: 0,
            len: udp_payload.len(),
            ecn: 2,
        }],
    )
    .expect("udp send");
    assert_eq!(sent_udp, 1);

    let mut msg = HandoffMsg {
        tcp_id: server_id.0,
        udp_id: udp_rx.0,
    };
    let entry = SpawnEntry {
        bridge: law2_receiver_unit,
        adapter: 0,
        layout: TaskLayout {
            input: value_layout(std::mem::size_of::<HandoffMsg>()),
            result: value_layout(8),
        },
        x: cross_plain(std::mem::size_of::<HandoffMsg>() as u64),
        r: cross_plain(8),
    };
    unsafe {
        let spawned = hirsel_core_spawn_unit(c, 0, 32_768, (&raw mut msg).cast(), &entry, 0);
        assert!(!spawned.task.is_null());
        let mut child_out = 0u64;
        let joined: Join = hirsel_core_join(c, spawned.task, (&raw mut child_out).cast(), 0);
        assert_eq!((joined.kind, joined.status, child_out), (0, 0, 1));
        out.cast::<u64>().write(1);
    }
    0
}

#[test]
fn law2_cross_unit_sim_tcp_and_udp_handoff_in_transit_stall_and_restore() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    *LAW2_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = None;

    let coord = SimCoordinator::with_profile(
        0x2026_0002,
        SimProfile {
            strategy: SimStrategy::Uniform,
            skew_mode: SkewMode::Off,
            max_arrival_deferral: 8,
        },
    );
    let res = launch_sim_with(coord, 1, 1 << 20, &|| run_root_fn(1 << 20, law2_root_unit))
        .expect("law2 run");
    assert_eq!(res.outcome, SimRunOutcome::Exited(0));

    let got = LAW2_RESULT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .expect("law2 result recorded");
    assert_eq!(got.0, b"hello-across-units");
    assert_eq!(got.1, b"udp-crossed-dgram");
    assert!(
        got.2,
        "bytes arriving while InTransit must replay Ready::READABLE on attach"
    );
    assert!(
        got.3,
        "directional Partition::Stall must deterministically stall recv in Unit B"
    );
}

fn run_law3_race(seed: u64) -> &'static str {
    let mut coord = SimCoordinator::with_profile(
        seed,
        SimProfile {
            strategy: SimStrategy::Uniform,
            skew_mode: SkewMode::Off,
            max_arrival_deferral: 8,
        },
    );
    let unit_a = coord.register_unit();
    let unit_b = coord.register_unit();
    let c0 = coord.create_clock(SimClockConfig::default());
    assert_eq!(c0, SimClockId(0));

    let latency_ns = 10_000_000u64;
    coord.world.net.set_config(SimNetConfig {
        queue_bytes: 1024,
        fragment_bytes: 1024,
        latency_ns,
        random_fragments: false,
    });

    let listener = SimSocketId(coord.alloc_object_id());
    let client = SimSocketId(coord.alloc_object_id());
    let server = SimSocketId(coord.alloc_object_id());
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080);

    coord
        .world
        .net
        .listen(listener, SimNetOwner::Unit(unit_b), addr, 4)
        .expect("listen");
    let _ = coord
        .world
        .net
        .connect(client, server, SimNetOwner::Unit(unit_a), addr, false)
        .expect("connect");
    let accepted = coord
        .world
        .net
        .accept(listener, SimNetOwner::Unit(unit_b), 0, Some(unit_b))
        .expect("accept")
        .expect("peer");
    assert_eq!(accepted.0, server);

    let fseq = coord.alloc_event_seq();
    let (sent_opt, _) = coord
        .world
        .net
        .send(client, b"ping", &[], 0, fseq, 0, Some(unit_a))
        .expect("send");
    let (n, flight) = sent_opt.expect("committed send");
    assert_eq!(n, 4);
    let flight = flight.expect("10ms flight scheduled");
    coord.schedule_world_event_with_seq(
        flight.arrive_at_ns,
        EventDomain::WorldNet,
        server.0,
        flight.seq,
        Some(unit_b),
        |_t| {},
    );

    let tseq = coord.alloc_event_seq();
    assert!(!coord.world.clock.register_monotonic_timer(
        c0,
        latency_ns,
        tseq,
        9001,
        Some(unit_b),
        false,
    ));
    let (recv_before, _) = coord
        .world
        .net
        .recv(server, &mut [0u8; 8], 9002, Some(unit_b))
        .expect("recv");
    assert!(recv_before.is_none(), "bytes still in flight at T=0");

    assert!(coord.park_unit(unit_a, crate::ParkReason::LedgerWait));
    assert!(coord.park_unit(
        unit_b,
        crate::ParkReason::ClockTimer {
            clock: c0,
            deadline_ns: latency_ns,
        }
    ));

    match coord.advance_quiescent() {
        QuiescenceStep::AdvancedWorld { to_world_ns, due } => {
            assert_eq!(to_world_ns, latency_ns);
            assert_eq!(due.len(), 2);
            match due[0].key().domain {
                EventDomain::WorldNet => {
                    let wakes = coord.world.net.land_flight(flight.arrive_at_ns, flight.seq);
                    assert!(!wakes.is_empty());
                    let mut buf = [0u8; 8];
                    let (got, _) = coord
                        .world
                        .net
                        .recv(server, &mut buf, 0, Some(unit_b))
                        .expect("recv after flight");
                    assert_eq!(got, Some(4));
                    assert_eq!(&buf[..4], b"ping");
                    "delivery"
                }
                EventDomain::ClockTimer => "timeout",
                other => panic!("unexpected domain: {other:?}"),
            }
        }
        _ => panic!("expected Phase 2 AdvancedWorld at 10ms"),
    }
}

#[test]
fn law3_simultaneous_world_sim_net_arrival_vs_clock_timer_race_explores_both_and_replays() {
    let mut delivery_seeds = Vec::new();
    let mut timeout_seeds = Vec::new();

    for seed in 0..50u64 {
        let outcome = run_law3_race(seed);
        assert_eq!(run_law3_race(seed), outcome, "replay drift on seed {seed}");
        match outcome {
            "delivery" => delivery_seeds.push(seed),
            "timeout" => timeout_seeds.push(seed),
            _ => unreachable!(),
        }
    }
    assert!(
        !delivery_seeds.is_empty(),
        "expected delivery-wins outcome across 50 seeds"
    );
    assert!(
        !timeout_seeds.is_empty(),
        "expected timeout-wins outcome across 50 seeds"
    );
}

#[test]
fn world_sim_udp_deterministic_gilbert_elliott_loss_reorder_quic_steer_and_gro() {
    let run_once = |seed: u64| {
        let mut udp = WorldSimUdp::new(seed);
        udp.set_config(SimUdpConfig {
            loss: SimUdpLoss {
                good_to_bad: 250_000,
                bad_to_good: 400_000,
                good_loss: 50_000,
                bad_loss: 800_000,
            },
            delay_ns: 1_000_000,
            jitter_ns: 500_000,
            reorder: 350_000,
            reorder_ns: 2_000_000,
            duplicate: 150_000,
            rebind: 0,
            source_v4: Ipv4Addr::LOCALHOST,
            source_v6: Ipv6Addr::LOCALHOST,
        });
        let rx_id = SimObjectId(1);
        let tx_id = SimObjectId(2);
        let rx_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12000);
        udp.create(
            vec![rx_id],
            SimUnitId(0),
            rx_addr,
            true,
            128,
            2048,
            SimUdpSteer::Hash,
        )
        .expect("bind rx");
        udp.create(
            vec![tx_id],
            SimUnitId(1),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            false,
            128,
            2048,
            SimUdpSteer::Hash,
        )
        .expect("open tx");

        let mut seq_n = 0u64;
        let mut flights = Vec::new();
        for i in 0..40u8 {
            let payload = [i; 8];
            let (_, _, sched) = udp
                .send(tx_id, 0, &[(rx_addr, i & 3, &payload)], || {
                    let s = SimEventSeq(seq_n);
                    seq_n += 1;
                    s
                })
                .expect("udp send");
            flights.extend(sched);
        }
        flights.sort_by_key(|f| (f.arrive_at_ns, f.seq));
        for f in &flights {
            let _ = udp.deliver_flight(f.arrive_at_ns, f.seq);
        }
        let mut out_bytes = vec![0u8; 4096];
        let (_, recs) = udp
            .recv(rx_id, &mut out_bytes, 128, false, 0, Some(SimUnitId(0)))
            .expect("recv")
            .expect("batch");
        let seqs: Vec<(u8, u8)> = recs
            .iter()
            .map(|&(_, off, _, _, ecn)| (out_bytes[off], ecn))
            .collect();
        let stats = udp.stats_for(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        );
        (seqs, stats)
    };

    let (seqs_a, stats_a) = run_once(0x51a0);
    let (seqs_b, stats_b) = run_once(0x51a0);
    assert_eq!(seqs_a, seqs_b, "DOMAIN_UDP stream must replay identically");
    assert_eq!(stats_a, stats_b);
    assert!(stats_a.lost > 0, "expected Gilbert-Elliott drops");
    assert!(stats_a.reordered > 0, "expected reordered deliveries");
    assert!(stats_a.duplicated > 0, "expected duplicate deliveries");

    let mut udp = WorldSimUdp::new(99);
    let group_ids = vec![SimObjectId(10), SimObjectId(11), SimObjectId(12)];
    let group_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4433);
    udp.create(
        group_ids.clone(),
        SimUnitId(0),
        group_addr,
        true,
        16,
        1500,
        SimUdpSteer::Quic,
    )
    .expect("bind quic group");

    let pkt = vec![0x40, 0x00, 0x00, 0x02, 0xaa, 0xbb];
    assert_eq!(
        steer_member(
            SimUdpSteer::Quic,
            3,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5555),
            &pkt
        ),
        2
    );

    assert!(udp.detach_for_crossing(SimObjectId(12)));
    assert_eq!(
        udp.endpoint(SimObjectId(12)).expect("member 2").owner,
        SimUdpOwner::InTransit
    );
    let mut gro_payload = pkt.clone();
    gro_payload.extend_from_slice(&pkt);
    let (wakes, sched) = udp.inject_capture(
        SimUdpCaptureRecord {
            at_world_ns: 0,
            source: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5555),
            destination: group_addr,
            payload: gro_payload,
            ecn: 3,
            capture: SimUdpCapture::Gro {
                stride: pkt.len(),
                captured: pkt.len() * 2,
            },
        },
        0,
        SimEventSeq(0),
    );
    assert!(
        wakes.is_empty(),
        "InTransit socket must buffer without waking"
    );
    assert!(sched.is_none());

    assert!(
        udp.attach_after_crossing(SimObjectId(12), SimUnitId(1)),
        "attach must report pending datagrams that landed while InTransit"
    );
    let mut buf = [0u8; 64];
    let (_, recs) = udp
        .recv(SimObjectId(12), &mut buf, 4, false, 0, Some(SimUnitId(1)))
        .expect("recv")
        .expect("gro datagrams");
    assert_eq!(recs.len(), 2, "GRO record should split into 2 datagrams");
    assert_eq!(recs[0].4, 3, "ECN preserved");
    assert_eq!(recs[1].4, 3, "ECN preserved");
}

#[test]
fn world_sim_fs_multi_unit_durability_torn_sector_power_cut_faults_and_zero_host_io() {
    let mut coord = SimCoordinator::new(0xF5_0001);
    let mount_id = SimMountId(coord.alloc_object_id());
    let root_u0 = coord.world.fs.create_mount(mount_id);
    let root_u1 = coord
        .world
        .fs
        .share_mount_root(mount_id)
        .expect("shared mount root");

    for name in [b"zeta.dat".as_slice(), b"alpha.dat", b"mid.dat"] {
        let fh = coord
            .world
            .fs
            .open_file(root_u0, name, 1, 100)
            .expect("create");
        coord.world.fs.close_file(fh).expect("close");
    }
    let entries_u1 = coord.world.fs.readdir(root_u1, b"").expect("readdir u1");
    let names: Vec<Vec<u8>> = entries_u1.into_iter().map(|(_, n)| n).collect();
    assert_eq!(
        names,
        vec![
            b"alpha.dat".to_vec(),
            b"mid.dat".to_vec(),
            b"zeta.dat".to_vec()
        ],
        "BTreeMap readdir order must be deterministic across Units"
    );

    coord.world.fs.sync_dir(root_u0).expect("sync_dir");

    let f_alpha = coord
        .world
        .fs
        .open_file(root_u0, b"alpha.dat", 4, 200)
        .expect("open alpha");
    let baseline = vec![0xAAu8; (SIM_SECTOR_BYTES * 2) as usize];
    coord
        .world
        .fs
        .write_file(f_alpha, Some(0), &baseline, 200)
        .expect("write baseline");
    coord.world.fs.sync_file(f_alpha).expect("sync alpha");

    let f_mid = coord
        .world
        .fs
        .open_file(root_u1, b"mid.dat", 4, 250)
        .expect("open mid");
    coord
        .world
        .fs
        .write_file(f_mid, Some(0), b"unsynced-volatile-bytes", 250)
        .expect("write mid");
    coord.world.fs.close_file(f_mid).expect("close mid");

    let f_dur = coord
        .world
        .fs
        .open_file(
            root_u1,
            b"alpha.dat",
            hirsel_core_ids::host_op::MODE_DURABLE,
            300,
        )
        .expect("open durable");
    let new_data = vec![0x55u8; (SIM_SECTOR_BYTES * 2) as usize];
    let dur_site = coord.world.fs.mount(mount_id).expect("mount").site_counter;
    coord
        .world
        .fs
        .mount_mut(mount_id)
        .expect("mount mut")
        .scripted_faults
        .insert(dur_site, SimFsFault::Eio);
    assert_eq!(
        coord.world.fs.write_file(f_dur, Some(0), &new_data, 300),
        Err(5),
        "refused MODE_DURABLE write returns EIO while remaining pending for torn-sector cut"
    );
    coord.world.fs.close_file(f_dur).expect("close dur");
    coord.world.fs.close_file(f_alpha).expect("close alpha");

    assert!(coord.world.fs.power_cut(mount_id));
    let f_mid_r = coord
        .world
        .fs
        .open_file(root_u0, b"mid.dat", 0, 400)
        .expect("open mid r");
    let mid_after = coord
        .world
        .fs
        .read_file(f_mid_r, Some(0), 64)
        .expect("read mid");
    assert!(
        mid_after.is_empty(),
        "unsynced writes must roll back on power_cut"
    );
    coord.world.fs.close_file(f_mid_r).expect("close");

    let img = coord.world.fs.mount(mount_id).expect("mount");
    assert_eq!(img.crashes, 1);
    assert!(
        !img.torn_writes.is_empty(),
        "pending durable multi-sector write must produce a 4096 B Torn receipt"
    );
    assert!(matches!(
        img.torn_writes[0].outcome,
        SimFsOutcome::Torn(ref tear) if !tear.candidates.is_empty()
    ));
    assert!(
        img.io_events
            .iter()
            .any(|e| matches!(e, SimFsIoEvent::FileSynced(_)))
            && img
                .io_events
                .iter()
                .any(|e| matches!(e, SimFsIoEvent::DirectorySynced { .. })),
        "IoEvent capture must record sync & sync_dir barriers"
    );

    let f_fault = coord
        .world
        .fs
        .open_file(root_u0, b"zeta.dat", 4, 500)
        .expect("open zeta");
    let next_site = coord.world.fs.mount(mount_id).expect("mount").site_counter;
    coord
        .world
        .fs
        .mount_mut(mount_id)
        .expect("mount mut")
        .scripted_faults
        .insert(next_site, SimFsFault::Corrupt);
    let orig = b"integrity-check-payload";
    coord
        .world
        .fs
        .write_file(f_fault, Some(0), orig, 500)
        .expect("corrupt write acknowledged");
    let read_back = coord
        .world
        .fs
        .read_file(f_fault, Some(0), orig.len())
        .expect("read corrupted");
    assert_ne!(
        read_back.as_slice(),
        orig,
        "Corrupt fault must flip 1 presented bit"
    );
    coord.world.fs.sync_file(f_fault).expect("sync zeta");
    assert!(
        coord.world.fs.rot(mount_id),
        "at-rest rot must flip 1 durable bit"
    );

    let img = coord.world.fs.mount(mount_id).expect("mount");
    assert!(
        img.receipts.iter().any(
            |r| r.outcome == SimFsOutcome::Acknowledged && r.fault == Some(SimFsFault::Corrupt)
        )
    );
    assert!(
        img.receipts
            .iter()
            .any(|r| r.outcome == SimFsOutcome::DamagedRead)
    );
    assert!(
        img.receipts
            .iter()
            .any(|r| r.outcome == SimFsOutcome::Rotted && r.fault == Some(SimFsFault::Rot))
    );
    let _ = (
        NET_ERR_RESET,
        SimAllowances::new(1024, 1024, 0, false, SimOsProfile::Linux),
        WorldSimNet::new(0),
    );
}

#[test]
fn s5_control_plane_dispatches_net_udp_clock_and_records_crossing_points() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let coord = SimCoordinator::with_profile(
        0x5555,
        SimProfile {
            strategy: SimStrategy::Uniform,
            skew_mode: SkewMode::Off,
            max_arrival_deferral: 8,
        },
    );
    let session = crate::SimSession::enter(coord);

    let lo_u32 = u32::from(Ipv4Addr::LOCALHOST);
    assert_eq!(
        sim_hooks::net_control(&format!("1 4 {lo_u32} 0 4 {lo_u32} 0"), "sim-net-link"),
        Ok(true)
    );
    assert_eq!(
        with_active_world(|w| w.net.disrupted(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        )),
        Some(Some(SimPartition::Stall))
    );
    assert_eq!(
        sim_hooks::net_control(&format!("0 4 {lo_u32} 0 4 {lo_u32} 0"), "sim-net-link"),
        Ok(true)
    );
    assert_eq!(
        with_active_world(|w| w.net.disrupted(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        )),
        Some(None)
    );

    assert_eq!(
        sim_hooks::net_control(&format!("1 4 {lo_u32} 0 4 {lo_u32} 0"), "sim-udp-link"),
        Ok(true)
    );
    assert_eq!(
        sim_hooks::net_control(
            &format!("2 4 {lo_u32} 0 4 {lo_u32} 0 1000001 0 0 0 0 0"),
            "sim-udp-link"
        ),
        Ok(false),
        "UDP loss > 1_000_000 ppm must be refused"
    );
    assert_eq!(
        sim_hooks::net_control(
            &format!("2 4 {lo_u32} 0 4 {lo_u32} 0 500000 1000 0 0 0 0"),
            "sim-udp-link"
        ),
        Ok(true)
    );
    assert_eq!(
        sim_hooks::net_control(&format!("0 4 {lo_u32} 0 4 {lo_u32} 0"), "sim-udp-link"),
        Ok(true)
    );

    assert_eq!(
        sim_hooks::net_control("net-config 16384 4096 250000", "sim-world-ctrl"),
        Ok(true)
    );
    assert_eq!(
        sim_hooks::net_control("net-allowances 4096 2048 25 1 0", "sim-world-ctrl"),
        Ok(true)
    );
    assert_eq!(sim_hooks::net_control("skew 2", "sim-world-ctrl"), Ok(true));
    assert_eq!(
        sim_hooks::net_control("clock-drift 0 500", "sim-world-ctrl"),
        Ok(true)
    );
    assert_eq!(
        sim_hooks::net_control("clock-pause 0 1000 2000", "sim-world-ctrl"),
        Ok(true)
    );
    assert_eq!(
        sim_hooks::net_control("clock-step 0 1500 500", "sim-world-ctrl"),
        Ok(true)
    );
    assert_eq!(
        sim_hooks::net_control("clock-pause 0 1500 2500", "sim-world-ctrl"),
        Ok(false)
    );

    let (coord, _) = session.finish();
    assert_eq!(coord.world.net.config().latency_ns, 250_000);
    assert_eq!(coord.world.allowances.tcp_kernel_bytes, 4096);
    assert_eq!(coord.world.allowances.busy_poll_us, 25);
    assert!(coord.world.allowances.hw_timestamps);
    assert_eq!(coord.profile.skew_mode, SkewMode::Adversarial);
    assert!(
        coord.crossing_log.len() >= 11,
        "every applied control mutation must record a crossing point, got {}",
        coord.crossing_log.len()
    );
}
