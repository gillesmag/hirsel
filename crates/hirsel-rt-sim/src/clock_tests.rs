use crate::{
    DueEvent, EventDomain, ParkReason, QuiescenceStep, RecordedChoice, SimClockConfig, SimClockId,
    SimCoordinator, SimEventSeq, SimObjectId, SimProfile, SimRunOutcome, SimScript, SimStrategy,
    SkewMode, launch_sim_with,
    sim_tests::{
        CROSS_CLIENT, SIM_POOL_LOCK, cross_client, cross_plain, run_root_fn, value_layout,
    },
};
use hirsel_rt_kernel::{
    Context,
    tasks::{Join, hirsel_core_join, layout::TaskLayout},
    unit::{cross::Cross, spawn::SpawnEntry},
    units_lang::{
        ClientH, hirsel_core_client_drop, hirsel_core_conn_new, hirsel_core_conn_receive,
        hirsel_core_conn_send, hirsel_core_inbox_drop, hirsel_core_spawn_unit,
    },
};
use std::{
    ptr,
    sync::atomic::{AtomicU64, Ordering},
};

#[test]
fn quiescence_phase1_idle_and_idle_armed_priority_without_advancing_t_world() {
    let mut coord = SimCoordinator::with_profile(
        0x1d1e,
        SimProfile {
            strategy: SimStrategy::Uniform,
            skew_mode: SkewMode::Off,
            max_arrival_deferral: 8,
        },
    );
    let u_driver = coord.register_unit();
    let u_worker = coord.register_unit();
    let c0 = coord.create_clock(SimClockConfig {
        start_mono_ns: 1_000,
        start_wall_ms: 1_700_000_000_000,
        rate_ppm: 0,
        auto_advance: true,
    });
    assert_eq!(c0, SimClockId(0));

    assert!(coord.park_unit(
        u_driver,
        ParkReason::ClockIdle {
            clock: c0,
            armed_only: true,
        }
    ));
    assert!(coord.park_unit(u_worker, ParkReason::LedgerWait));

    let seq_idle_armed = coord.alloc_event_seq();
    assert!(
        !coord
            .world
            .clock
            .register_idle_waiter(c0, 101, true, Some(u_driver), seq_idle_armed)
    );

    let seq_wall = coord.alloc_event_seq();
    assert!(!coord.world.clock.register_wall_timer(
        c0,
        1_700_000_005_000,
        seq_wall,
        202,
        Some(u_worker)
    ));
    match coord.advance_quiescent() {
        QuiescenceStep::AdvancedWall { to_wall_ms, due } => {
            assert_eq!(to_wall_ms, 1_700_000_005_000);
            assert_eq!(due.len(), 1);
            assert_eq!(due[0].token, 202);
            assert_eq!(coord.now_world_ns, 0, "Phase 3 must not advance T_world");
            assert_eq!(coord.world.clock.mono_ns(c0), Some(1_000));
            assert_eq!(coord.world.clock.wall_ms(c0), Some(1_700_000_005_000));
        }
        other => panic!(
            "expected Phase 3 AdvancedWall, got {:?}",
            std::mem::discriminant(&other)
        ),
    }
    assert!(
        coord.is_unit_parked(u_driver),
        "idle_armed must stay parked when unarmed"
    );

    assert!(coord.park_unit(
        u_worker,
        ParkReason::ClockTimer {
            clock: c0,
            deadline_ns: 50_000,
        }
    ));
    let seq_timer = coord.alloc_event_seq();
    assert!(!coord.world.clock.register_monotonic_timer(
        c0,
        50_000,
        seq_timer,
        303,
        Some(u_worker),
        false
    ));
    let seq_idle = coord.alloc_event_seq();
    assert!(
        !coord
            .world
            .clock
            .register_idle_waiter(c0, 102, false, Some(u_driver), seq_idle)
    );

    match coord.advance_quiescent() {
        QuiescenceStep::WokeIdle(woken) => {
            assert_eq!(woken.len(), 2);
            assert_eq!(woken[0].token, 101);
            assert_eq!(woken[0].earliest_deadline, Some(50_000));
            assert_eq!(woken[1].token, 102);
            assert_eq!(woken[1].earliest_deadline, Some(50_000));
            assert_eq!(coord.now_world_ns, 0, "Phase 1 must NOT advance T_world");
            assert_eq!(coord.world.clock.mono_ns(c0), Some(1_000));
            assert_eq!(coord.world.clock.take_idle_answer(c0, 101), Some(50_000));
            assert_eq!(coord.world.clock.take_idle_answer(c0, 102), Some(50_000));
        }
        _ => panic!("expected Phase 1 WokeIdle"),
    }

    assert!(
        coord
            .world
            .clock
            .register_idle_waiter(c0, 101, true, Some(u_driver), SimEventSeq(99))
    );
    assert!(coord.world.clock.register_idle_waiter(
        c0,
        102,
        false,
        Some(u_driver),
        SimEventSeq(100)
    ));
    assert!(coord.park_unit(u_driver, ParkReason::LedgerWait));

    match coord.advance_quiescent() {
        QuiescenceStep::AdvancedWorld { to_world_ns, due } => {
            assert_eq!(to_world_ns, 49_000);
            assert_eq!(coord.now_world_ns, 49_000);
            assert_eq!(coord.world.clock.mono_ns(c0), Some(50_000));
            assert_eq!(due.len(), 1);
        }
        _ => panic!("expected Phase 2 AdvancedWorld"),
    }

    assert!(coord.park_unit(u_worker, ParkReason::LedgerWait));
    assert!(matches!(
        coord.advance_quiescent(),
        QuiescenceStep::CheckLegacyServersOrDeadlock
    ));
}

#[test]
fn simultaneous_events_fisher_yates_explores_both_orders_and_replays_identically() {
    const TARGET_T: u64 = 10_000_000;

    let run_simultaneous = |seed: u64, script: Option<SimScript>| {
        let profile = SimProfile {
            strategy: SimStrategy::Uniform,
            skew_mode: SkewMode::Off,
            max_arrival_deferral: 8,
        };
        let mut coord = match script {
            Some(s) => SimCoordinator::with_script(seed, profile, s),
            None => SimCoordinator::with_profile(seed, profile),
        };
        coord.enable_recording(true);
        let u0 = coord.register_unit();
        let u1 = coord.register_unit();
        let c0 = coord.create_clock(SimClockConfig::default());
        assert_eq!(c0, SimClockId(0));

        assert!(coord.park_unit(
            u0,
            ParkReason::ClockTimer {
                clock: c0,
                deadline_ns: TARGET_T,
            }
        ));
        assert!(coord.park_unit(u1, ParkReason::LedgerWait));

        let seq_timer = coord.alloc_event_seq();
        assert!(!coord.world.clock.register_monotonic_timer(
            c0,
            TARGET_T,
            seq_timer,
            501,
            Some(u0),
            false
        ));

        let net_obj = coord.alloc_object_id();
        let _seq_net =
            coord.schedule_world_event(TARGET_T, EventDomain::WorldNet, net_obj, Some(u1), |_| {});

        let order = match coord.advance_quiescent() {
            QuiescenceStep::AdvancedWorld { to_world_ns, due } => {
                assert_eq!(to_world_ns, TARGET_T);
                assert_eq!(due.len(), 2);
                let labels: Vec<&'static str> = due
                    .iter()
                    .map(|ev| match ev {
                        DueEvent::ClockTimer { .. } => "timer",
                        DueEvent::WorldProvider(_) => "net",
                        _ => "other",
                    })
                    .collect();
                labels
            }
            _ => panic!("expected Phase 2 AdvancedWorld for simultaneous events"),
        };

        let recorder = coord.recorder.as_ref().expect("recorder enabled");
        assert!(
            recorder.events().iter().any(|e| matches!(
                e.choice,
                RecordedChoice::TieBreak {
                    at_world_ns: TARGET_T
                }
            )),
            "simultaneous tie-break must be recorded in SimTraceRecorder"
        );
        let script = recorder.to_script();
        (order, script)
    };

    let mut saw_timer_first = false;
    let mut saw_net_first = false;
    for seed in 0..64u64 {
        let (order1, script) = run_simultaneous(seed, None);
        let (order2, _) = run_simultaneous(seed, None);
        let (order_replay, _) = run_simultaneous(seed, Some(script));
        assert_eq!(order1, order2, "same seed {seed} must replay identically");
        assert_eq!(
            order1, order_replay,
            "recorded SimScript for seed {seed} must replay exact tie-break order"
        );
        if order1 == vec!["timer", "net"] {
            saw_timer_first = true;
        } else if order1 == vec!["net", "timer"] {
            saw_net_first = true;
        } else {
            panic!("unexpected simultaneous order: {order1:?}");
        }
    }
    assert!(
        saw_timer_first && saw_net_first,
        "Fisher-Yates tie-breaking must explore both simultaneous orders across seeds"
    );
}

static SKEW_MONOTONICITY_VIOLATIONS: AtomicU64 = AtomicU64::new(0);
static SKEW_NON_QUIESCENT_EXPIRED: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
struct SkewDualInput {
    handshake: *mut ClientH,
    replies: *mut ClientH,
}

const DUAL_CLIENT_OWNERS: [[u64; 4]; 2] = [[0, CROSS_CLIENT, 0, 0], [8, CROSS_CLIENT, 0, 0]];

fn cross_dual_client() -> Cross {
    Cross {
        bytes: 16,
        owners: DUAL_CLIENT_OWNERS.as_ptr(),
        count: 2,
        at: 0,
        len: 16,
    }
}

unsafe extern "C" fn skew_dual_child(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    use hirsel_rt_kernel::sim_hooks::{SimClockId, clock_mono_ns};
    // SAFETY: `input` carries two live `ClientH` handles transferred on spawn.
    unsafe {
        let dual = input.cast::<SkewDualInput>().read();
        let plain_desc = cross_plain(8);
        let made = hirsel_core_conn_new(c, 8, 64, &plain_desc, 8, 0);
        assert!(!made.inbox.is_null());

        let mut back = made.client;
        let sent = hirsel_core_conn_send(c, dual.handshake, (&raw mut back).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));

        let mut last_seen = 0u64;
        for _ in 0..8 {
            let mut t1 = 0u64;
            let rec = hirsel_core_conn_receive(c, made.inbox, (&raw mut t1).cast(), 0, true);
            assert_eq!(rec.code_and_requested, 0);
            let t2 = clock_mono_ns(SimClockId(0));
            if t2 < t1 || t2 < last_seen {
                SKEW_MONOTONICITY_VIOLATIONS.fetch_add(1, Ordering::Relaxed);
            }
            last_seen = t2;
            let mut reply = t2;
            let sent = hirsel_core_conn_send(c, dual.replies, (&raw mut reply).cast(), 0, true);
            assert_eq!((sent.status, sent.outcome), (0, 0));
        }

        hirsel_core_client_drop(c, dual.handshake);
        hirsel_core_client_drop(c, dual.replies);
        hirsel_core_inbox_drop(c, made.inbox);
        out.cast::<u64>().write(last_seen);
        0
    }
}

unsafe extern "C" fn skew_dual_root(c: *mut Context, out: *mut u8, _input: *mut u8) -> u8 {
    use hirsel_rt_kernel::sim_hooks::{SimClockId, clock_mono_ns};
    // SAFETY: pinned stack buffers outlive all runtime calls.
    unsafe {
        let client_desc = cross_client();
        let handshake = hirsel_core_conn_new(c, 1, 64, &client_desc, 8, 0);
        assert!(!handshake.inbox.is_null());

        let plain_desc = cross_plain(8);
        let replies = hirsel_core_conn_new(c, 8, 64, &plain_desc, 8, 0);
        assert!(!replies.inbox.is_null());

        let mut arg = SkewDualInput {
            handshake: handshake.client,
            replies: replies.client,
        };
        let entry = SpawnEntry {
            bridge: skew_dual_child,
            adapter: 0,
            layout: TaskLayout {
                input: value_layout(16),
                result: value_layout(8),
            },
            x: cross_dual_client(),
            r: cross_plain(8),
        };
        let spawned = hirsel_core_spawn_unit(c, 0, 8192, (&raw mut arg).cast(), &entry, 0);
        assert!(!spawned.task.is_null());

        let mut to_child: *mut ClientH = ptr::null_mut();
        let rec = hirsel_core_conn_receive(c, handshake.inbox, (&raw mut to_child).cast(), 0, true);
        assert_eq!(rec.code_and_requested, 0);

        let mut last_seen = 0u64;
        for _ in 0..8 {
            let t1 = clock_mono_ns(SimClockId(0));
            if t1 < last_seen {
                SKEW_MONOTONICITY_VIOLATIONS.fetch_add(1, Ordering::Relaxed);
            }
            let mut send_val = t1;
            let sent = hirsel_core_conn_send(c, to_child, (&raw mut send_val).cast(), 0, true);
            assert_eq!((sent.status, sent.outcome), (0, 0));

            let mut t2 = 0u64;
            let rec = hirsel_core_conn_receive(c, replies.inbox, (&raw mut t2).cast(), 0, true);
            assert_eq!(rec.code_and_requested, 0);

            let t3 = clock_mono_ns(SimClockId(0));
            if t2 < t1 || t3 < t2 || t3 < last_seen {
                SKEW_MONOTONICITY_VIOLATIONS.fetch_add(1, Ordering::Relaxed);
            }
            last_seen = t3;
        }

        hirsel_core_client_drop(c, to_child);
        let mut child_last = 0u64;
        let j: Join = hirsel_core_join(c, spawned.task, (&raw mut child_last).cast(), 0);
        assert_eq!((j.kind, j.status), (0, 0));
        let final_t = clock_mono_ns(SimClockId(0));
        if final_t < child_last || final_t < last_seen {
            SKEW_MONOTONICITY_VIOLATIONS.fetch_add(1, Ordering::Relaxed);
        }

        hirsel_core_inbox_drop(c, handshake.inbox);
        hirsel_core_inbox_drop(c, replies.inbox);
        out.cast::<u64>().write(final_t);
        0
    }
}

#[test]
fn seeded_clock_skew_preserves_causal_monotonicity_and_fires_peer_deadlines_eagerly() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    SKEW_MONOTONICITY_VIOLATIONS.store(0, Ordering::Relaxed);
    SKEW_NON_QUIESCENT_EXPIRED.store(0, Ordering::Relaxed);

    for (mode, seed_base) in [
        (SkewMode::Bounded, 1_000u64),
        (SkewMode::Adversarial, 2_000u64),
    ] {
        let mut saw_nonzero_skew = false;
        let mut saw_eager_expiry = false;
        let mut saw_recorded_delta = false;

        for offset in 0..120u64 {
            let seed = seed_base + offset;
            let mut profile = SimProfile::from_seed(seed);
            profile.skew_mode = mode;

            let mut coord = SimCoordinator::with_profile(seed, profile);
            coord.enable_recording(true);
            let deadline_obj = SimObjectId(9_999);
            let _ = coord.schedule_world_event(
                50_000,
                EventDomain::WorldNet,
                deadline_obj,
                None,
                |t_fired| {
                    assert_eq!(t_fired, 50_000, "eager firing must land at exact T_e");
                    SKEW_NON_QUIESCENT_EXPIRED.fetch_add(1, Ordering::Relaxed);
                },
            );

            let res = launch_sim_with(coord, 1, 1 << 20, &|| run_root_fn(1 << 20, skew_dual_root))
                .expect("skew causal run");
            assert_eq!(res.outcome, SimRunOutcome::Exited(0));
            if res.coordinator.now_world_ns > 0 {
                saw_nonzero_skew = true;
            }
            if res.counters.skew_events_fired > 0 {
                saw_eager_expiry = true;
            }
            if res
                .coordinator
                .recorder
                .as_ref()
                .expect("recorder")
                .events()
                .iter()
                .any(|e| e.delta_ns > 0)
            {
                saw_recorded_delta = true;
            }

            if offset < 3 {
                let d1 = res
                    .coordinator
                    .recorder
                    .as_ref()
                    .expect("recorder")
                    .trace_digest(&res.coordinator.crossing_log);
                let mut coord2 = SimCoordinator::with_profile(seed, profile);
                coord2.enable_recording(true);
                let _ = coord2.schedule_world_event(
                    50_000,
                    EventDomain::WorldNet,
                    deadline_obj,
                    None,
                    |_| {},
                );
                let res2 =
                    launch_sim_with(coord2, 1, 1 << 20, &|| run_root_fn(1 << 20, skew_dual_root))
                        .expect("skew replay run");
                let d2 = res2
                    .coordinator
                    .recorder
                    .as_ref()
                    .expect("recorder")
                    .trace_digest(&res2.coordinator.crossing_log);
                assert_eq!(
                    d1, d2,
                    "skew run must replay bit-for-bit identically (seed={seed})"
                );
                assert_eq!(res.coordinator.now_world_ns, res2.coordinator.now_world_ns);
            }
        }

        assert!(
            saw_nonzero_skew,
            "expected non-zero T_world skew under {mode:?}"
        );
        assert!(
            saw_eager_expiry,
            "expected crossing-point skew to eagerly fire peer deadline during non-quiescent execution under {mode:?}"
        );
        assert!(
            saw_recorded_delta,
            "expected SimTraceRecorder::record to capture delta_ns > 0 under {mode:?}"
        );
    }

    assert_eq!(
        SKEW_MONOTONICITY_VIOLATIONS.load(Ordering::Relaxed),
        0,
        "Law 4 violated: observed causal monotonicity regression under clock skew"
    );
    assert!(SKEW_NON_QUIESCENT_EXPIRED.load(Ordering::Relaxed) > 0);
}

unsafe extern "C" fn single_unit_no_skew_root(
    _c: *mut Context,
    out: *mut u8,
    _input: *mut u8,
) -> u8 {
    use hirsel_rt_kernel::sim_hooks::{SimClockId, clock_mono_ns, on_step_slice};
    // SAFETY: single-Unit step slices + clock reads without spawning any child Unit.
    unsafe {
        let t0 = clock_mono_ns(SimClockId(0));
        for _ in 0..8 {
            on_step_slice();
        }
        let t1 = clock_mono_ns(SimClockId(0));
        assert_eq!(t0, 0);
        assert_eq!(t1, 0);
        out.cast::<u64>().write(t1);
        0
    }
}

#[test]
fn single_unit_runs_default_to_zero_crossing_point_skew() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let profile = SimProfile {
        strategy: SimStrategy::Uniform,
        skew_mode: SkewMode::Adversarial,
        max_arrival_deferral: 8,
    };
    let res = launch_sim_with(
        SimCoordinator::with_profile(777, profile),
        1,
        1 << 20,
        &|| run_root_fn(1 << 20, single_unit_no_skew_root),
    )
    .expect("single-unit run");
    assert_eq!(res.outcome, SimRunOutcome::Exited(0));
    assert_eq!(
        res.coordinator.now_world_ns, 0,
        "single-Unit runs must not inject crossing-point clock skew"
    );
}
