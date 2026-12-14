use crate::{
    CrossingKind, ParkReason, SimCoordinator, SimProfile, SimRunOutcome, SimStrategy, SimUnitId,
    SkewMode, UnitSimState, launch_sim_with,
};
use hirsel_rt_kernel::{
    Context, causes, context,
    shared::{hirsel_core_shared_new, hirsel_core_shared_release, hirsel_core_shared_share},
    steps::{hirsel_core_step_enter, hirsel_core_step_leave, hirsel_core_step_out},
    tasks::{
        self, Join, SchedulerProvider, hirsel_core_cancel, hirsel_core_join,
        layout::{TaskLayout, ValueLayout},
        run_root,
    },
    unit::{cross::Cross, spawn::SpawnEntry},
    units_lang::{
        ClientH, hirsel_core_client_drop, hirsel_core_conn_new, hirsel_core_conn_receive,
        hirsel_core_conn_send, hirsel_core_inbox_drop, hirsel_core_spawn_unit,
    },
};
use std::{
    ptr,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

// `hirsel-rt-kernel` allows one installed untied pool per process at a time.
pub(super) static SIM_POOL_LOCK: Mutex<()> = Mutex::new(());

pub(super) const CROSS_CLIENT: u64 = 1;
const CROSS_SHARED: u64 = 3;

const CLIENT_OWNER: [[u64; 4]; 1] = [[0, CROSS_CLIENT, 0, 0]];
const SHARED_OWNER: [[u64; 4]; 1] = [[0, CROSS_SHARED, 0, 0]];

pub(super) fn cross_plain(bytes: u64) -> Cross {
    Cross {
        bytes,
        owners: ptr::null(),
        count: 0,
        at: 0,
        len: bytes,
    }
}

pub(super) fn cross_client() -> Cross {
    Cross {
        bytes: 8,
        owners: CLIENT_OWNER.as_ptr(),
        count: 1,
        at: 0,
        len: 8,
    }
}

fn cross_shared() -> Cross {
    Cross {
        bytes: 8,
        owners: SHARED_OWNER.as_ptr(),
        count: 1,
        at: 0,
        len: 8,
    }
}

pub(super) fn value_layout(bytes: usize) -> ValueLayout {
    ValueLayout {
        bytes,
        align: 8,
        logical: bytes as u64,
        clean: None,
    }
}

pub(super) fn run_root_fn(root_limit: u64, body: tasks::layout::Body) -> u8 {
    let mut ctx = context::new(root_limit);
    causes::task_start(&mut ctx).expect("start root causes");
    let mut arg = 0u64;
    let mut out = 0u64;
    // SAFETY: pinned stack context and arg/out slots live for the entire root run.
    let failed = unsafe {
        run_root(
            &raw mut ctx,
            body,
            (&raw mut arg).cast(),
            (&raw mut out).cast(),
            8,
            8,
            SchedulerProvider::default(),
        )
    };
    failed
}

const SHARED_PAYLOAD_BYTES: u64 = 256;
const SHARED_CHARGE: u64 = 40 + SHARED_PAYLOAD_BYTES;
const TIGHT_SHARED_LIMIT: u64 = SHARED_CHARGE + 128;

static SHARED_SECOND_ALLOC_OK: AtomicBool = AtomicBool::new(false);
static SHARED_CONSUMER_SUM: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
struct SharedInput {
    client: *mut ClientH,
}

unsafe extern "C" fn shared_consumer(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` carries the parent's `ClientH` for the reply/handshake channel.
    unsafe {
        let to_parent = input.cast::<SharedInput>().read().client;
        let shared_desc = cross_shared();
        let made = hirsel_core_conn_new(c, 2, 64, &shared_desc, 8, 0);
        assert!(!made.inbox.is_null());

        let mut back = made.client;
        let sent = hirsel_core_conn_send(c, to_parent, (&raw mut back).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));

        let mut holder: *mut u8 = ptr::null_mut();
        let rec = hirsel_core_conn_receive(c, made.inbox, (&raw mut holder).cast(), 0, true);
        assert_eq!(rec.code_and_requested, 0);
        assert!(!holder.is_null());
        let first_word = holder.add(8).cast::<u64>().read_unaligned();
        SHARED_CONSUMER_SUM.fetch_add(first_word, Ordering::Relaxed);
        hirsel_core_shared_release(c, holder);

        hirsel_core_client_drop(c, to_parent);
        hirsel_core_inbox_drop(c, made.inbox);
        out.cast::<u64>().write(first_word);
        0
    }
}

unsafe extern "C" fn shared_producer_root(c: *mut Context, out: *mut u8, _input: *mut u8) -> u8 {
    // SAFETY: root context and stack buffers stay pinned across all runtime calls.
    unsafe {
        let client_desc = cross_client();
        let handshake = hirsel_core_conn_new(c, 1, 64, &client_desc, 8, 0);
        assert!(!handshake.inbox.is_null());

        let mut arg = SharedInput {
            client: handshake.client,
        };
        let entry = SpawnEntry {
            bridge: shared_consumer,
            adapter: 0,
            layout: TaskLayout {
                input: value_layout(8),
                result: value_layout(8),
            },
            x: cross_client(),
            r: cross_plain(8),
        };
        let spawned = hirsel_core_spawn_unit(c, 0, 8192, (&raw mut arg).cast(), &entry, 0);
        assert!(!spawned.task.is_null());

        let mut to_consumer: *mut ClientH = ptr::null_mut();
        let rec =
            hirsel_core_conn_receive(c, handshake.inbox, (&raw mut to_consumer).cast(), 0, true);
        assert_eq!(rec.code_and_requested, 0);

        (*c).limit_enter(TIGHT_SHARED_LIMIT)
            .expect("enter tight shared limit");

        let payload_desc = cross_plain(SHARED_PAYLOAD_BYTES);
        let mut payload = [0u64; (SHARED_PAYLOAD_BYTES / 8) as usize];
        payload[0] = 0xCAFE_BABE;
        let first =
            hirsel_core_shared_new(c, payload.as_ptr().cast(), &payload_desc, SHARED_CHARGE);
        assert!(!first.node.is_null(), "first Shared allocation must fit");

        let mut for_consumer = hirsel_core_shared_share(first.node);
        let sent = hirsel_core_conn_send(c, to_consumer, (&raw mut for_consumer).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));

        hirsel_core_shared_release(c, first.node);

        let mut probe: *mut ClientH = ptr::null_mut();
        let probed =
            hirsel_core_conn_receive(c, handshake.inbox, (&raw mut probe).cast(), 0, false);
        let handshake_already_closed = (probed.code_and_requested & 0xff) == 1;

        let mut second_payload = [0u64; (SHARED_PAYLOAD_BYTES / 8) as usize];
        second_payload[0] = 0x1234_5678;
        let second = hirsel_core_shared_new(
            c,
            second_payload.as_ptr().cast(),
            &payload_desc,
            SHARED_CHARGE,
        );
        let second_ok = !second.node.is_null();
        SHARED_SECOND_ALLOC_OK.store(second_ok, Ordering::Relaxed);
        if second_ok {
            hirsel_core_shared_release(c, second.node);
        }

        hirsel_core_client_drop(c, to_consumer);
        let mut joined_val = 0u64;
        let j: Join = hirsel_core_join(c, spawned.task, (&raw mut joined_val).cast(), 0);
        assert_eq!((j.kind, j.status), (0, 0));
        assert_eq!(joined_val, 0xCAFE_BABE);

        if !handshake_already_closed {
            let mut dummy: *mut ClientH = ptr::null_mut();
            let closed =
                hirsel_core_conn_receive(c, handshake.inbox, (&raw mut dummy).cast(), 0, true);
            assert_eq!(closed.code_and_requested, 1);
        }
        hirsel_core_inbox_drop(c, handshake.inbox);

        (*c).limit_exit();
        out.cast::<u64>().write(u64::from(second_ok));
        0
    }
}

#[test]
fn multi_unit_conn_shared_deterministic_replay_and_delayed_refund_exploration() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let run_seed = |seed: u64| {
        SHARED_SECOND_ALLOC_OK.store(false, Ordering::Relaxed);
        SHARED_CONSUMER_SUM.store(0, Ordering::Relaxed);
        let mut coord = SimCoordinator::new(seed);
        coord.enable_recording(true);
        let res = launch_sim_with(coord, 1, 1 << 20, &|| {
            run_root_fn(1 << 20, shared_producer_root)
        })
        .expect("launch_sim_with");
        assert_eq!(res.outcome, SimRunOutcome::Exited(0));
        assert_eq!(SHARED_CONSUMER_SUM.load(Ordering::Relaxed), 0xCAFE_BABE);
        let digest = res
            .coordinator
            .recorder
            .as_ref()
            .expect("recorder enabled")
            .trace_digest(&res.coordinator.crossing_log);
        let script = res
            .coordinator
            .recorder
            .as_ref()
            .expect("recorder enabled")
            .to_script();
        (
            SHARED_SECOND_ALLOC_OK.load(Ordering::Relaxed),
            digest,
            script,
            res.coordinator.crossing_log.clone(),
            res.counters.arrivals_intercepted,
            res.counters.arrivals_delivered,
        )
    };

    let (ok_a, digest_a, script_a, log_a, intercepted_a, delivered_a) = run_seed(0x2a);
    let (ok_b, digest_b, _script_b, log_b, intercepted_b, delivered_b) = run_seed(0x2a);
    assert_eq!(ok_a, ok_b);
    assert_eq!(digest_a, digest_b);
    assert_eq!(log_a, log_b);
    assert!(intercepted_a > 0 && intercepted_a == intercepted_b);
    assert!(delivered_a > 0 && delivered_a == delivered_b);

    SHARED_SECOND_ALLOC_OK.store(false, Ordering::Relaxed);
    SHARED_CONSUMER_SUM.store(0, Ordering::Relaxed);
    let replay_coord = SimCoordinator::with_script(0x2a, SimProfile::from_seed(0x2a), script_a);
    let replay = launch_sim_with(replay_coord, 1, 1 << 20, &|| {
        run_root_fn(1 << 20, shared_producer_root)
    })
    .expect("script replay");
    assert_eq!(replay.outcome, SimRunOutcome::Exited(0));
    assert_eq!(SHARED_SECOND_ALLOC_OK.load(Ordering::Relaxed), ok_a);
    assert_eq!(replay.coordinator.crossing_log, log_a);

    let mut saw_ok = false;
    let mut saw_capacity = false;
    let mut saw_shared_crossing = false;
    for seed in 0..80u64 {
        let (ok, _, _, log, _, _) = run_seed(seed);
        if ok {
            saw_ok = true;
        } else {
            saw_capacity = true;
        }
        if log
            .iter()
            .any(|r| matches!(r.point.kind, CrossingKind::SharedLastRelease(_)))
        {
            saw_shared_crossing = true;
        }
        if saw_ok && saw_capacity && saw_shared_crossing {
            break;
        }
    }
    assert!(
        saw_shared_crossing,
        "expected SharedLastRelease crossing events"
    );
    assert!(
        saw_ok,
        "expected a seed where consumer's SharedRelease refund arrived before 2nd alloc"
    );
    assert!(
        saw_capacity,
        "expected a seed where 2nd alloc ran before delayed SharedRelease refund landed"
    );
}

static CANCEL_RACE_RECEIVED: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn cancel_race_consumer(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    unsafe {
        let to_parent = input.cast::<*mut ClientH>().read();
        let u64_desc = cross_plain(8);
        let made = hirsel_core_conn_new(c, 4, 64, &u64_desc, 8, 0);
        assert!(!made.inbox.is_null());

        let mut back = made.client;
        let sent = hirsel_core_conn_send(c, to_parent, (&raw mut back).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));

        let mut got = 0u64;
        for _ in 0..2 {
            let mut v = 0u64;
            let rec = hirsel_core_conn_receive(c, made.inbox, (&raw mut v).cast(), 0, true);
            let status = (rec.code_and_requested >> 8) & 0xff;
            let outcome = rec.code_and_requested & 0xff;
            if status != 0 || outcome != 0 {
                break;
            }
            got += 1;
        }
        CANCEL_RACE_RECEIVED.store(got, Ordering::Relaxed);
        hirsel_core_client_drop(c, to_parent);
        hirsel_core_inbox_drop(c, made.inbox);
        out.cast::<u64>().write(got);
        0
    }
}

unsafe extern "C" fn cancel_race_root(c: *mut Context, out: *mut u8, _input: *mut u8) -> u8 {
    unsafe {
        let client_desc = cross_client();
        let handshake = hirsel_core_conn_new(c, 1, 64, &client_desc, 8, 0);
        assert!(!handshake.inbox.is_null());

        let mut arg = handshake.client;
        let entry = SpawnEntry {
            bridge: cancel_race_consumer,
            adapter: 0,
            layout: TaskLayout {
                input: value_layout(8),
                result: value_layout(8),
            },
            x: cross_client(),
            r: cross_plain(8),
        };
        let spawned = hirsel_core_spawn_unit(c, 0, 8192, (&raw mut arg).cast(), &entry, 0);
        assert!(!spawned.task.is_null());

        let mut to_consumer: *mut ClientH = ptr::null_mut();
        let rec =
            hirsel_core_conn_receive(c, handshake.inbox, (&raw mut to_consumer).cast(), 0, true);
        assert_eq!(rec.code_and_requested, 0);

        let mut v1 = 1u64;
        let _ = hirsel_core_conn_send(c, to_consumer, (&raw mut v1).cast(), 0, true);
        let mut v2 = 2u64;
        let _ = hirsel_core_conn_send(c, to_consumer, (&raw mut v2).cast(), 0, true);
        hirsel_core_cancel(c, spawned.task);

        hirsel_core_client_drop(c, to_consumer);
        let mut got = 0u64;
        let j: Join = hirsel_core_join(c, spawned.task, (&raw mut got).cast(), 0);
        assert_eq!(j.status, 0);

        let mut dummy: *mut ClientH = ptr::null_mut();
        let _ = hirsel_core_conn_receive(c, handshake.inbox, (&raw mut dummy).cast(), 0, true);
        hirsel_core_inbox_drop(c, handshake.inbox);
        out.cast::<u64>().write(got);
        0
    }
}

#[test]
fn cancel_vs_recv_race_explores_distinct_interleavings_and_replays() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let run = |seed: u64| {
        CANCEL_RACE_RECEIVED.store(u64::MAX, Ordering::Relaxed);
        let mut coord = SimCoordinator::new(seed);
        coord.enable_recording(false);
        let res = launch_sim_with(coord, 1, 1 << 20, &|| {
            run_root_fn(1 << 20, cancel_race_root)
        })
        .expect("cancel race run");
        assert_eq!(res.outcome, SimRunOutcome::Exited(0));
        let digest = res
            .coordinator
            .recorder
            .as_ref()
            .expect("recorder")
            .trace_digest(&res.coordinator.crossing_log);
        (CANCEL_RACE_RECEIVED.load(Ordering::Relaxed), digest)
    };

    assert_eq!(run(17), run(17));

    let mut saw_early_cancel = false;
    let mut saw_full_recv = false;
    for seed in 0..80u64 {
        let (received, _) = run(seed);
        if received < 2 {
            saw_early_cancel = true;
        } else {
            saw_full_recv = true;
        }
        if saw_early_cancel && saw_full_recv {
            break;
        }
    }
    assert!(
        saw_early_cancel && saw_full_recv,
        "expected both cancel-wins (early={saw_early_cancel}) and recv-wins (full={saw_full_recv}) outcomes"
    );
}

unsafe extern "C" fn deadlock_peer(c: *mut Context, _out: *mut u8, input: *mut u8) -> u8 {
    unsafe {
        let to_parent = input.cast::<*mut ClientH>().read();
        let u64_desc = cross_plain(8);
        let made = hirsel_core_conn_new(c, 1, 64, &u64_desc, 8, 0);
        assert!(!made.inbox.is_null());

        let mut back = made.client;
        let sent = hirsel_core_conn_send(c, to_parent, (&raw mut back).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));

        let mut v = 0u64;
        let _ = hirsel_core_conn_receive(c, made.inbox, (&raw mut v).cast(), 0, true);
        hirsel_core_client_drop(c, to_parent);
        hirsel_core_inbox_drop(c, made.inbox);
        0
    }
}

unsafe extern "C" fn deadlock_root(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
    unsafe {
        let client_desc = cross_client();
        let handshake = hirsel_core_conn_new(c, 1, 64, &client_desc, 8, 0);
        assert!(!handshake.inbox.is_null());

        let mut arg = handshake.client;
        let entry = SpawnEntry {
            bridge: deadlock_peer,
            adapter: 0,
            layout: TaskLayout {
                input: value_layout(8),
                result: value_layout(8),
            },
            x: cross_client(),
            r: cross_plain(8),
        };
        let spawned = hirsel_core_spawn_unit(c, 0, 8192, (&raw mut arg).cast(), &entry, 0);
        assert!(!spawned.task.is_null());

        let mut peer_client: *mut ClientH = ptr::null_mut();
        let rec =
            hirsel_core_conn_receive(c, handshake.inbox, (&raw mut peer_client).cast(), 0, true);
        assert_eq!(rec.code_and_requested, 0);

        let mut never: *mut ClientH = ptr::null_mut();
        let _ = hirsel_core_conn_receive(c, handshake.inbox, (&raw mut never).cast(), 0, true);
        hirsel_core_client_drop(c, peer_client);
        let mut res = 0u64;
        let _ = hirsel_core_join(c, spawned.task, (&raw mut res).cast(), 0);
        hirsel_core_inbox_drop(c, handshake.inbox);
        0
    }
}

#[test]
fn sim_deadlock_detected_immediately_on_mutual_conn_receive() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let start = Instant::now();
    let seed = 0xDEAD_0001u64;
    let res = launch_sim_with(SimCoordinator::new(seed), 1, 1 << 20, &|| {
        run_root_fn(1 << 20, deadlock_root)
    })
    .expect("deadlock run");
    let elapsed = start.elapsed();

    let SimRunOutcome::Deadlock(dl) = res.outcome else {
        panic!("expected SimRunOutcome::Deadlock, got {:?}", res.outcome);
    };
    assert!(
        elapsed.as_millis() < 2_000,
        "SimDeadlock must trigger immediately without waiting for timeouts (took {elapsed:?})"
    );
    assert_eq!(dl.root_seed, seed);
    assert_eq!(dl.live_units.len(), 2);
    assert_eq!(dl.live_units[0].id, SimUnitId(0));
    assert_eq!(dl.live_units[1].id, SimUnitId(1));
    for unit in &dl.live_units {
        assert_eq!(unit.state, UnitSimState::Parked(ParkReason::LedgerWait));
        assert!(
            !unit.blocked_objects.is_empty(),
            "deadlocked Unit {:?} should report blocked SimObjectId",
            unit.id
        );
    }
    let diag = dl.to_string();
    assert!(diag.contains("SimDeadlock:"));
    assert!(diag.contains("Unit(0)"));
    assert!(diag.contains("Unit(1)"));
    assert!(diag.contains("LedgerWait"));
}

/// Host work the root began and has not completed: its completion would come
/// from beyond the simulated world.
static ROOT_OUTSIDE: Mutex<Option<tasks::Outside>> = Mutex::new(None);

unsafe extern "C" fn outside_wait_root(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    *ROOT_OUTSIDE.lock().unwrap_or_else(|e| e.into_inner()) = Some(tasks::Outside::begin());
    // SAFETY: forwarded unchanged from the root task's own call.
    unsafe { deadlock_root(c, out, input) }
}

/// The same closed cycle of conn receives as
/// `sim_deadlock_detected_immediately_on_mutual_conn_receive`, except that the
/// root still holds outside work: a host completion can still wake it, so the
/// simulator must report unproven deadlock instead of `SimDeadlock`.
#[test]
fn sim_outside_work_blocks_deadlock_verdict() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let seed = 0xDEAD_0002u64;
    let res = launch_sim_with(SimCoordinator::new(seed), 1, 1 << 20, &|| {
        run_root_fn(1 << 20, outside_wait_root)
    })
    .expect("outside wait run");
    drop(
        ROOT_OUTSIDE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(),
    );

    let SimRunOutcome::OutsideWait(wait) = res.outcome else {
        panic!("expected SimRunOutcome::OutsideWait, got {:?}", res.outcome);
    };
    assert_eq!(wait.awaiting_outside, vec![SimUnitId(0)]);
    assert_eq!(wait.live_units.len(), 2);
}

static SIBLING_RAN: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn sibling_worker(_c: *mut Context, out: *mut u8, _input: *mut u8) -> u8 {
    SIBLING_RAN.store(true, Ordering::Release);
    // SAFETY: `out` is an 8-byte result slot.
    unsafe { out.cast::<u64>().write(42) };
    0
}

unsafe extern "C" fn cpu_bound_root(c: *mut Context, out: *mut u8, _input: *mut u8) -> u8 {
    unsafe {
        let mut arg = 0u64;
        let entry = SpawnEntry {
            bridge: sibling_worker,
            adapter: 0,
            layout: TaskLayout {
                input: value_layout(8),
                result: value_layout(8),
            },
            x: cross_plain(8),
            r: cross_plain(8),
        };
        let spawned = hirsel_core_spawn_unit(c, 0, 8192, (&raw mut arg).cast(), &entry, 0);
        assert!(!spawned.task.is_null());

        assert!(hirsel_core_step_enter(c, 1_000_000));
        let mut slices = 0u64;
        while !SIBLING_RAN.load(Ordering::Acquire) {
            (*c).steps = 0;
            (*c).step_slice_tail = 0;
            let status = hirsel_core_step_out(c, 0);
            assert_eq!(status, 0);
            slices += 1;
            assert!(
                slices < 1_000,
                "CPU-bound Unit starved sibling Unit on single worker!"
            );
        }
        hirsel_core_step_leave(c);

        let mut res = 0u64;
        let j: Join = hirsel_core_join(c, spawned.task, (&raw mut res).cast(), 0);
        assert_eq!((j.kind, j.status, res), (0, 0, 42));
        out.cast::<u64>().write(slices);
        0
    }
}

#[test]
fn step_slice_preemption_prevents_cpu_bound_unit_from_starving_sibling() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    for strategy in [
        SimStrategy::Uniform,
        SimStrategy::Pct { depth: 3 },
        SimStrategy::AdversarialDelay,
    ] {
        SIBLING_RAN.store(false, Ordering::Relaxed);
        let profile = SimProfile {
            strategy,
            skew_mode: SkewMode::Off,
            max_arrival_deferral: 8,
        };
        let coord = SimCoordinator::with_profile(0x511c, profile);
        let res = launch_sim_with(coord, 1, 1 << 20, &|| run_root_fn(1 << 20, cpu_bound_root))
            .expect("step slice run");
        assert_eq!(res.outcome, SimRunOutcome::Exited(0));
        assert!(SIBLING_RAN.load(Ordering::Acquire));
        assert!(
            res.coordinator
                .crossing_log
                .iter()
                .any(|r| matches!(r.point.kind, CrossingKind::SpawnUnit(_))),
            "expected SpawnUnit crossing for {strategy:?}"
        );
    }

    SIBLING_RAN.store(false, Ordering::Relaxed);
    let profile = SimProfile {
        strategy: SimStrategy::Uniform,
        skew_mode: SkewMode::Off,
        max_arrival_deferral: 8,
    };
    let script = crate::SimScript::dense(vec![0, 0, 1]);
    let coord = SimCoordinator::with_script(0x511c, profile, script);
    let res = launch_sim_with(coord, 1, 1 << 20, &|| run_root_fn(1 << 20, cpu_bound_root))
        .expect("scripted step slice run");
    assert_eq!(res.outcome, SimRunOutcome::Exited(0));
    assert!(SIBLING_RAN.load(Ordering::Acquire));
    assert!(
        res.coordinator
            .crossing_log
            .iter()
            .any(|r| r.point.kind == CrossingKind::StepSlice),
        "expected CrossingKind::StepSlice preemption in crossing log"
    );
}

static OBSERVED_UNIT_SEEDS: Mutex<Vec<(SimUnitId, Option<u64>)>> = Mutex::new(Vec::new());

unsafe extern "C" fn seed_probe_child(_c: *mut Context, out: *mut u8, _input: *mut u8) -> u8 {
    let id = hirsel_rt_kernel::sim_hooks::current_unit_id().expect("child unit id");
    let seed = hirsel_rt_kernel::sim_hooks::intra_unit_task_seed();
    OBSERVED_UNIT_SEEDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((id, seed));
    unsafe { out.cast::<u64>().write(seed.unwrap_or(0)) };
    0
}

unsafe extern "C" fn seed_probe_root(c: *mut Context, out: *mut u8, _input: *mut u8) -> u8 {
    let id = hirsel_rt_kernel::sim_hooks::current_unit_id().expect("root unit id");
    let seed = hirsel_rt_kernel::sim_hooks::intra_unit_task_seed();
    OBSERVED_UNIT_SEEDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((id, seed));
    unsafe {
        let mut arg = 0u64;
        let entry = SpawnEntry {
            bridge: seed_probe_child,
            adapter: 0,
            layout: TaskLayout {
                input: value_layout(8),
                result: value_layout(8),
            },
            x: cross_plain(8),
            r: cross_plain(8),
        };
        let spawned = hirsel_core_spawn_unit(c, 0, 8192, (&raw mut arg).cast(), &entry, 0);
        assert!(!spawned.task.is_null());
        let mut child_seed = 0u64;
        let j: Join = hirsel_core_join(c, spawned.task, (&raw mut child_seed).cast(), 0);
        assert_eq!((j.kind, j.status), (0, 0));
        out.cast::<u64>().write(child_seed);
        0
    }
}

#[test]
fn intra_unit_task_seeds_are_domain_separated_per_unit() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    OBSERVED_UNIT_SEEDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();

    let root_seed = 0xABCD_EF01u64;
    let res = launch_sim_with(SimCoordinator::new(root_seed), 1, 1 << 20, &|| {
        run_root_fn(1 << 20, seed_probe_root)
    })
    .expect("seed probe run");
    assert_eq!(res.outcome, SimRunOutcome::Exited(0));

    let observed = OBSERVED_UNIT_SEEDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    assert_eq!(observed.len(), 2);
    let expected_u0 = res.coordinator.intra_unit_task_seed(SimUnitId(0));
    let expected_u1 = res.coordinator.intra_unit_task_seed(SimUnitId(1));
    assert_ne!(expected_u0, expected_u1);
    assert!(observed.contains(&(SimUnitId(0), Some(expected_u0))));
    assert!(observed.contains(&(SimUnitId(1), Some(expected_u1))));
}

#[test]
fn sparse_override_and_explicit_skew_replay_reproduces_trace_digest() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let seed = 0x5A17_9540_0001_u64;
    let profile = SimProfile::from_seed_with_overrides(
        seed,
        Some(SimStrategy::Pct { depth: 3 }),
        Some(SkewMode::Adversarial),
    );
    let mut coord = SimCoordinator::with_profile(seed, profile);
    coord.enable_recording(true);
    let first = launch_sim_with(coord, 1, 256 * 1024, &|| {
        run_root_fn(256 * 1024, shared_producer_root)
    })
    .expect("first adversarial run");
    assert_eq!(first.outcome, SimRunOutcome::Exited(0));
    let first_rec = first.coordinator.recorder.as_ref().expect("recorder");
    let first_digest = first_rec.trace_digest(&first.coordinator.crossing_log);
    let sparse_script = first_rec.to_sparse_script();
    let skew_events = first_rec.skew_events().clone();

    let mut replay_coord = SimCoordinator::with_script(seed, profile, sparse_script);
    replay_coord.set_explicit_skew(skew_events);
    replay_coord.enable_recording(true);
    let replayed = launch_sim_with(replay_coord, 1, 256 * 1024, &|| {
        run_root_fn(256 * 1024, shared_producer_root)
    })
    .expect("sparse replay run");
    assert_eq!(replayed.outcome, first.outcome);
    let replayed_rec = replayed.coordinator.recorder.as_ref().expect("recorder");
    assert_eq!(
        replayed_rec.trace_digest(&replayed.coordinator.crossing_log),
        first_digest
    );
    assert_eq!(replayed_rec.events().len(), first_rec.events().len());
}

mod host_stubs {
    use hirsel_rt_kernel::{
        Context,
        funding::{Payer, charge::HandedOver},
        provider::Provider,
        readiness::Readies,
        tasks::channel_clock::{Arm, ChannelClock},
        unit::{
            files::{Grants, Sockets, UnitFiles},
            ledger::conn::Client,
            sockets::CrossingSockets,
        },
    };
    use std::ptr;

    #[unsafe(export_name = "hirsel_rt_unit_files_grants")]
    unsafe fn hirsel_rt_unit_files_grants(_context: *const Context) -> Option<Grants> {
        None
    }

    #[unsafe(export_name = "hirsel_rt_unit_files_open")]
    fn hirsel_rt_unit_files_open(_grants: Option<&Grants>) -> *mut Sockets {
        ptr::null_mut()
    }

    #[unsafe(export_name = "hirsel_rt_unit_files_hand_over")]
    unsafe fn hirsel_rt_unit_files_hand_over(_files: &UnitFiles, _payer: Payer) -> HandedOver {
        Vec::new()
    }

    #[unsafe(export_name = "hirsel_rt_unit_files_close")]
    unsafe fn hirsel_rt_unit_files_close(_files: *mut Sockets, _context: *mut Context) {}

    #[unsafe(export_name = "hirsel_rt_unit_files_detach")]
    unsafe fn hirsel_rt_unit_files_detach(
        _files: *mut Sockets,
        _keys: &[u64],
    ) -> Option<CrossingSockets> {
        None
    }

    #[unsafe(export_name = "hirsel_rt_unit_conn_opened")]
    fn hirsel_rt_unit_conn_opened(_client: &Client) {}

    #[unsafe(export_name = "hirsel_rt_channel_clock_of")]
    unsafe fn hirsel_rt_channel_clock_of(
        _provider: &Provider,
        _handle: u64,
    ) -> Option<ChannelClock> {
        None
    }

    #[unsafe(export_name = "hirsel_rt_channel_clock_arm")]
    unsafe fn hirsel_rt_channel_clock_arm(
        _clock: ChannelClock,
        _at: u64,
        _observed: bool,
        _readies: &Readies,
        _token: u64,
    ) -> Option<Arm> {
        None
    }

    #[unsafe(export_name = "hirsel_rt_provider_os_epoch")]
    fn hirsel_rt_provider_os_epoch(_provider: &Provider) -> Option<u64> {
        None
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn hirsel_core_capability_provider(
        _context: *const Context,
        _handle: u64,
    ) -> *const Provider {
        ptr::null()
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn hirsel_core_capability_handle(
        _context: *const Context,
        _handle: u64,
    ) -> u64 {
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn hirsel_core_media_drop(_context: *mut Context, _handle: u64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn hirsel_core_socket_drop(_context: *mut Context, _key: u64) {}
}
