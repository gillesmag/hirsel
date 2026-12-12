#![allow(
    clippy::disallowed_methods,
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "pool scheduling tests isolate the process-global untied pool in child processes and fail by panicking"
)]
use super::*;
use std::sync::atomic::{AtomicBool as StdBool, AtomicUsize as StdUsize};
use std::time::{Duration, Instant};

const CHILD_ENV: &str = "HIRSEL_UNITS_SCHED_TEST_CHILD";

fn in_fresh_pool_process(name: &str, body: impl FnOnce()) {
    if std::env::var(CHILD_ENV).as_deref() == Ok(name) {
        body();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            &format!("units::tests::{name}"),
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, name)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "pool test child `{name}` failed (status {:?})\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

fn run_pool_test(workers: usize, spin_ns: u64, root: &(dyn Fn() -> u8 + Sync)) {
    let host = plan::HostEnvelope::observe().unwrap();
    let plan = UntiedPlan::derive(
        1,
        workers,
        64 << 20,
        host,
        plan::ReactorChoice::Readiness(hirsel_rt_reactor::Fallback::Planned),
    )
    .unwrap();
    let pollers = hirsel_rt_reactor::slot_readiness_pollers(workers, here).unwrap();
    let status = launch::launch_planned(plan, pollers, root, spin_ns).unwrap();
    assert_eq!(status, 0);
}

fn must_spawn(job: Job) {
    assert!(spawn_job(job).is_ok(), "spawn_job failed");
}

fn wait_for(timeout: Duration, mut cond: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + timeout;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::yield_now();
    }
}

fn wait_all_parked(p: &Pool, _workers: usize) {
    wait_for(
        Duration::from_secs(5),
        || {
            p.nsleep.load(Ordering::SeqCst) == p.spawned_workers()
                && p.searching.load(Ordering::SeqCst) == 0
                && p.work.queued(Ordering::SeqCst) == 0
        },
        "all workers parked",
    );
}

/// Lost-wake stress across `w = 2, 4, 8` workers under bursty, single, and
/// staggered wake/park cycles from both external threads and in-pool units.
#[test]
fn lost_wake_stress_across_worker_counts() {
    in_fresh_pool_process("lost_wake_stress_across_worker_counts", || {
        for workers in [2usize, 4, 8] {
            let helpers = workers * 2;
            let rounds = 40usize;
            run_pool_test(workers, 5_000, &|| {
                let keys: Arc<Vec<std::sync::atomic::AtomicU64>> = Arc::new(
                    (0..helpers)
                        .map(|_| std::sync::atomic::AtomicU64::new(UnitKey::NONE.0))
                        .collect(),
                );
                let requested: Arc<Vec<StdUsize>> =
                    Arc::new((0..helpers).map(|_| StdUsize::new(0)).collect());
                let acked: Arc<Vec<StdUsize>> =
                    Arc::new((0..helpers).map(|_| StdUsize::new(0)).collect());
                let stop = Arc::new(StdBool::new(false));
                let total = Arc::new(StdUsize::new(0));
                let root_key = crate::unit::current_key();

                for idx in 0..helpers {
                    let keys = Arc::clone(&keys);
                    let requested = Arc::clone(&requested);
                    let acked = Arc::clone(&acked);
                    let stop = Arc::clone(&stop);
                    let total = Arc::clone(&total);
                    must_spawn(one_turn(move || {
                        keys[idx].store(crate::unit::current_key().0, Ordering::Release);
                        let mut seen = 0usize;
                        loop {
                            while requested[idx].load(Ordering::Acquire) == seen
                                && !stop.load(Ordering::Acquire)
                            {
                                park(None);
                            }
                            let target = requested[idx].load(Ordering::Acquire);
                            if target > seen {
                                let delta = target - seen;
                                seen = target;
                                acked[idx].store(seen, Ordering::Release);
                                total.fetch_add(delta, Ordering::AcqRel);
                                continue;
                            }
                            if stop.load(Ordering::Acquire) {
                                break;
                            }
                        }
                    }));
                }

                // Wait for every helper to publish its UnitKey, parking so
                // root releases its private slot and wakes the pool.
                let reg_deadline = Instant::now() + Duration::from_secs(5);
                while keys
                    .iter()
                    .any(|k| k.load(Ordering::Acquire) == UnitKey::NONE.0)
                {
                    assert!(
                        Instant::now() < reg_deadline,
                        "timed out waiting for helper registration"
                    );
                    park(Some(now().saturating_add(100_000)));
                }

                // Drive external bursts on two threads while root also drives
                // in-turn wakes.
                let driver_done = Arc::new(StdBool::new(false));
                let mut drivers = Vec::new();
                for lane in 0..2 {
                    let keys = Arc::clone(&keys);
                    let requested = Arc::clone(&requested);
                    let acked = Arc::clone(&acked);
                    let driver_done = Arc::clone(&driver_done);
                    drivers.push(std::thread::spawn(move || {
                        for round in 0..rounds {
                            if round % 3 == 0 {
                                // Full burst across this lane's helpers.
                                for idx in (lane..helpers).step_by(2) {
                                    requested[idx].fetch_add(1, Ordering::AcqRel);
                                    wake_unit(UnitKey(keys[idx].load(Ordering::Acquire)));
                                }
                            } else {
                                // Staggered single wakes with brief pauses to
                                // cross the idle_search -> park_slot boundary.
                                for idx in (lane..helpers).step_by(2) {
                                    requested[idx].fetch_add(1, Ordering::AcqRel);
                                    wake_unit(UnitKey(keys[idx].load(Ordering::Acquire)));
                                    if round % 3 == 1 {
                                        std::thread::sleep(Duration::from_micros(10));
                                    }
                                }
                            }
                            let want = round + 1;
                            wait_for(
                                Duration::from_secs(10),
                                || {
                                    (lane..helpers)
                                        .step_by(2)
                                        .all(|idx| acked[idx].load(Ordering::Acquire) >= want)
                                },
                                "external burst wake completion",
                            );
                        }
                        if lane == 0 {
                            driver_done.store(true, Ordering::Release);
                            wake_unit(root_key);
                        }
                    }));
                }

                // Wait for external drivers while parking and waking root too.
                while !driver_done.load(Ordering::Acquire) {
                    park(Some(now().saturating_add(500_000)));
                }
                for driver in drivers {
                    driver.join().unwrap();
                }

                // Also exercise in-turn bursts from root itself.
                for round in 1..=10 {
                    let want = rounds + round;
                    for idx in 0..helpers {
                        requested[idx].fetch_add(1, Ordering::AcqRel);
                        wake_unit(UnitKey(keys[idx].load(Ordering::Acquire)));
                    }
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while acked.iter().any(|a| a.load(Ordering::Acquire) < want) {
                        assert!(
                            Instant::now() < deadline,
                            "lost wake on in-turn burst (workers={workers}, round={round})"
                        );
                        park(Some(now().saturating_add(100_000)));
                    }
                }

                assert_eq!(total.load(Ordering::Acquire), helpers * (rounds + 10));
                stop.store(true, Ordering::Release);
                for key in keys.iter() {
                    wake_unit(UnitKey(key.load(Ordering::Acquire)));
                }
                0
            });
        }
    });
}

/// Directed wake locality: waking a parked Unit whose `last_worker` is idle
/// routes to `last_worker` (beating blind LIFO idle-stack pop); when
/// `last_worker` is busy, another idle worker picks the Unit up promptly.
#[test]
fn directed_wake_prefers_idle_last_worker_and_falls_back_when_busy() {
    in_fresh_pool_process(
        "directed_wake_prefers_idle_last_worker_and_falls_back_when_busy",
        || {
            let workers = 4usize;
            run_pool_test(workers, 5_000, &|| {
                let root_key = crate::unit::current_key();
                let p = pool();

                let a_key = Arc::new(std::sync::atomic::AtomicU64::new(UnitKey::NONE.0));
                let b_key = Arc::new(std::sync::atomic::AtomicU64::new(UnitKey::NONE.0));
                let c_key = Arc::new(std::sync::atomic::AtomicU64::new(UnitKey::NONE.0));

                let a_req = Arc::new(StdUsize::new(0));
                let a_ack = Arc::new(StdUsize::new(0));
                let a_worker = Arc::new(StdUsize::new(usize::MAX));
                let a_hold = Arc::new(StdBool::new(false));
                let a_in_hold = Arc::new(StdBool::new(false));

                let b_req = Arc::new(StdUsize::new(0));
                let b_ack = Arc::new(StdUsize::new(0));
                let b_worker = Arc::new(StdUsize::new(usize::MAX));
                let b_hold = Arc::new(StdBool::new(false));
                let b_in_hold = Arc::new(StdBool::new(false));
                let b_wake_c = Arc::new(StdBool::new(false));

                let c_req = Arc::new(StdUsize::new(0));
                let c_ack = Arc::new(StdUsize::new(0));
                let c_worker = Arc::new(StdUsize::new(usize::MAX));

                let done = Arc::new(StdBool::new(false));

                {
                    let a_key = Arc::clone(&a_key);
                    let a_req = Arc::clone(&a_req);
                    let a_ack = Arc::clone(&a_ack);
                    let a_worker = Arc::clone(&a_worker);
                    let a_hold = Arc::clone(&a_hold);
                    let a_in_hold = Arc::clone(&a_in_hold);
                    let done = Arc::clone(&done);
                    must_spawn(one_turn(move || {
                        a_key.store(crate::unit::current_key().0, Ordering::Release);
                        let mut seen = 0;
                        loop {
                            while a_req.load(Ordering::Acquire) == seen
                                && !done.load(Ordering::Acquire)
                            {
                                park(None);
                            }
                            if done.load(Ordering::Acquire) {
                                break;
                            }
                            seen = a_req.load(Ordering::Acquire);
                            a_worker.store(worker_ix(), Ordering::Release);
                            if a_hold.load(Ordering::Acquire) {
                                a_in_hold.store(true, Ordering::Release);
                                while a_hold.load(Ordering::Acquire) {
                                    std::hint::spin_loop();
                                }
                                a_in_hold.store(false, Ordering::Release);
                            }
                            a_ack.store(seen, Ordering::Release);
                        }
                    }));
                }

                {
                    let b_key = Arc::clone(&b_key);
                    let b_req = Arc::clone(&b_req);
                    let b_ack = Arc::clone(&b_ack);
                    let b_worker = Arc::clone(&b_worker);
                    let b_hold = Arc::clone(&b_hold);
                    let b_in_hold = Arc::clone(&b_in_hold);
                    let b_wake_c = Arc::clone(&b_wake_c);
                    let c_key = Arc::clone(&c_key);
                    let c_req = Arc::clone(&c_req);
                    let done = Arc::clone(&done);
                    must_spawn(one_turn(move || {
                        b_key.store(crate::unit::current_key().0, Ordering::Release);
                        let mut seen = 0;
                        loop {
                            while b_req.load(Ordering::Acquire) == seen
                                && !done.load(Ordering::Acquire)
                            {
                                park(None);
                            }
                            if done.load(Ordering::Acquire) {
                                break;
                            }
                            seen = b_req.load(Ordering::Acquire);
                            b_worker.store(worker_ix(), Ordering::Release);
                            if b_wake_c.swap(false, Ordering::AcqRel) {
                                c_req.fetch_add(1, Ordering::AcqRel);
                                wake_unit(UnitKey(c_key.load(Ordering::Acquire)));
                                b_ack.store(seen, Ordering::Release);
                                park(None);
                                continue;
                            }
                            if b_hold.load(Ordering::Acquire) {
                                b_in_hold.store(true, Ordering::Release);
                                while b_hold.load(Ordering::Acquire) {
                                    std::hint::spin_loop();
                                }
                                b_in_hold.store(false, Ordering::Release);
                            }
                            b_ack.store(seen, Ordering::Release);
                        }
                    }));
                }

                {
                    let c_key = Arc::clone(&c_key);
                    let c_req = Arc::clone(&c_req);
                    let c_ack = Arc::clone(&c_ack);
                    let c_worker = Arc::clone(&c_worker);
                    let done = Arc::clone(&done);
                    must_spawn(one_turn(move || {
                        c_key.store(crate::unit::current_key().0, Ordering::Release);
                        let mut seen = 0;
                        loop {
                            while c_req.load(Ordering::Acquire) == seen
                                && !done.load(Ordering::Acquire)
                            {
                                park(None);
                            }
                            if done.load(Ordering::Acquire) {
                                break;
                            }
                            seen = c_req.load(Ordering::Acquire);
                            c_worker.store(worker_ix(), Ordering::Release);
                            c_ack.store(seen, Ordering::Release);
                        }
                    }));
                }

                let driver = {
                    let p = Arc::clone(&p);
                    let a_key = Arc::clone(&a_key);
                    let b_key = Arc::clone(&b_key);
                    let c_key = Arc::clone(&c_key);
                    let a_req = Arc::clone(&a_req);
                    let a_ack = Arc::clone(&a_ack);
                    let a_worker = Arc::clone(&a_worker);
                    let a_hold = Arc::clone(&a_hold);
                    let a_in_hold = Arc::clone(&a_in_hold);
                    let b_req = Arc::clone(&b_req);
                    let b_ack = Arc::clone(&b_ack);
                    let b_worker = Arc::clone(&b_worker);
                    let b_hold = Arc::clone(&b_hold);
                    let b_in_hold = Arc::clone(&b_in_hold);
                    let b_wake_c = Arc::clone(&b_wake_c);
                    let c_req = Arc::clone(&c_req);
                    let c_ack = Arc::clone(&c_ack);
                    let c_worker = Arc::clone(&c_worker);
                    let done = Arc::clone(&done);
                    std::thread::spawn(move || {
                        wait_for(
                            Duration::from_secs(5),
                            || {
                                a_key.load(Ordering::Acquire) != UnitKey::NONE.0
                                    && b_key.load(Ordering::Acquire) != UnitKey::NONE.0
                                    && c_key.load(Ordering::Acquire) != UnitKey::NONE.0
                            },
                            "helpers initialized",
                        );
                        let ak = UnitKey(a_key.load(Ordering::Acquire));
                        let bk = UnitKey(b_key.load(Ordering::Acquire));
                        let ck = UnitKey(c_key.load(Ordering::Acquire));

                        wait_all_parked(&p, workers);

                        // Pin A on its worker w_a while waking B so B gets a
                        // distinct last_worker w_b != w_a.
                        a_hold.store(true, Ordering::Release);
                        a_req.fetch_add(1, Ordering::AcqRel);
                        wake_unit(ak);
                        wait_for(
                            Duration::from_secs(5),
                            || a_in_hold.load(Ordering::Acquire),
                            "A holding its worker",
                        );
                        let w_a = a_worker.load(Ordering::Acquire);

                        b_req.fetch_add(1, Ordering::AcqRel);
                        wake_unit(bk);
                        wait_for(
                            Duration::from_secs(5),
                            || b_ack.load(Ordering::Acquire) == 1,
                            "B running on distinct worker",
                        );
                        let w_b = b_worker.load(Ordering::Acquire);
                        assert_ne!(w_a, w_b, "B must run on another worker while w_a is busy");

                        a_hold.store(false, Ordering::Release);
                        wait_for(
                            Duration::from_secs(5),
                            || a_ack.load(Ordering::Acquire) == 1,
                            "A released",
                        );

                        // Part 1: Sticky affinity. On each round, wake B last so w_b
                        // sits on top of the idle stack (blind LIFO pop would choose
                        // w_b), then wake A and verify A still lands on w_a.
                        for round in 2..=12 {
                            wait_all_parked(&p, workers);
                            b_req.fetch_add(1, Ordering::AcqRel);
                            wake_unit(bk);
                            wait_for(
                                Duration::from_secs(5),
                                || b_ack.load(Ordering::Acquire) == round,
                                "B affinity round",
                            );
                            assert_eq!(
                                b_worker.load(Ordering::Acquire),
                                w_b,
                                "B lost sticky affinity on round {round}"
                            );

                            wait_all_parked(&p, workers);
                            a_req.fetch_add(1, Ordering::AcqRel);
                            wake_unit(ak);
                            wait_for(
                                Duration::from_secs(5),
                                || a_ack.load(Ordering::Acquire) == round,
                                "A affinity round",
                            );
                            assert_eq!(
                                a_worker.load(Ordering::Acquire),
                                w_a,
                                "A lost sticky affinity on round {round} (idle LIFO top was {w_b})"
                            );
                        }

                        // Part 2: Prompt fallback when last_worker is busy.
                        // Have B hand C a private-slot turn on w_b so C's
                        // last_worker becomes w_b.
                        wait_all_parked(&p, workers);
                        b_wake_c.store(true, Ordering::Release);
                        let next_b = b_req.fetch_add(1, Ordering::AcqRel) + 1;
                        wake_unit(bk);
                        wait_for(
                            Duration::from_secs(5),
                            || {
                                b_ack.load(Ordering::Acquire) == next_b
                                    && c_ack.load(Ordering::Acquire) == 1
                            },
                            "C adopting w_b",
                        );
                        assert_eq!(c_worker.load(Ordering::Acquire), w_b);

                        // Now occupy w_b with B, and wake C whose last_worker is w_b.
                        wait_all_parked(&p, workers);
                        b_hold.store(true, Ordering::Release);
                        let hold_b = b_req.fetch_add(1, Ordering::AcqRel) + 1;
                        wake_unit(bk);
                        wait_for(
                            Duration::from_secs(5),
                            || b_in_hold.load(Ordering::Acquire),
                            "B occupying w_b",
                        );
                        assert_eq!(b_worker.load(Ordering::Acquire), w_b);

                        c_req.fetch_add(1, Ordering::AcqRel);
                        wake_unit(ck);
                        wait_for(
                            Duration::from_secs(2),
                            || c_ack.load(Ordering::Acquire) == 2,
                            "C picked up by another idle worker while w_b is busy",
                        );
                        assert_ne!(
                            c_worker.load(Ordering::Acquire),
                            w_b,
                            "C must run on another worker while w_b is busy"
                        );

                        b_hold.store(false, Ordering::Release);
                        wait_for(
                            Duration::from_secs(5),
                            || b_ack.load(Ordering::Acquire) == hold_b,
                            "B hold released",
                        );

                        done.store(true, Ordering::Release);
                        wake_unit(ak);
                        wake_unit(bk);
                        wake_unit(ck);
                        wake_unit(root_key);
                    })
                };

                while !done.load(Ordering::Acquire) {
                    park(None);
                }
                driver.join().unwrap();
                0
            });
        },
    );
}

// Only armed in the isolated child. The first operation in idle_search is
// check_slot. Hold each entrant there until every worker has entered or
// parked, so all counted searches overlap and none can reach a second poll.
static HOLD_SEARCHERS: StdBool = StdBool::new(false);
static SEARCH_ENTRIES: StdUsize = StdUsize::new(0);

pub(super) fn idle_search_check_slot(p: &Pool, ix: usize) {
    if HOLD_SEARCHERS.load(Ordering::Acquire) {
        SEARCH_ENTRIES.fetch_add(1, Ordering::SeqCst);
        wait_for(
            Duration::from_secs(5),
            || !HOLD_SEARCHERS.load(Ordering::Acquire),
            "release of idle searchers",
        );
    }
    poll::check_slot(p, ix);
}

/// When all workers go idle together, exactly one searches while the rest park.
#[test]
fn idle_search_caps_searchers_at_one() {
    in_fresh_pool_process("idle_search_caps_searchers_at_one", || {
        let peaks = [4usize, 8].map(|workers| {
            run_pool_test(workers, launch::IDLE_SPIN_NS, &|| {
                let p = pool();
                let root_key = crate::unit::current_key();
                let ready = Arc::new(StdUsize::new(0));
                let go = Arc::new(StdBool::new(false));
                let done = Arc::new(StdBool::new(false));
                let helper_keys: Arc<Vec<std::sync::atomic::AtomicU64>> = Arc::new(
                    (0..workers - 1)
                        .map(|_| std::sync::atomic::AtomicU64::new(UnitKey::NONE.0))
                        .collect(),
                );

                for idx in 0..workers - 1 {
                    let ready = Arc::clone(&ready);
                    let go = Arc::clone(&go);
                    let done = Arc::clone(&done);
                    let helper_keys = Arc::clone(&helper_keys);
                    must_spawn(one_turn(move || {
                        helper_keys[idx].store(crate::unit::current_key().0, Ordering::Release);
                        ready.fetch_add(1, Ordering::AcqRel);
                        while !go.load(Ordering::Acquire) {
                            std::hint::spin_loop();
                        }
                        while !done.load(Ordering::Acquire) {
                            park(None);
                        }
                    }));
                }

                let observer = {
                    let p = Arc::clone(&p);
                    let ready = Arc::clone(&ready);
                    let go = Arc::clone(&go);
                    let done = Arc::clone(&done);
                    let helper_keys = Arc::clone(&helper_keys);
                    std::thread::spawn(move || {
                        wait_for(
                            Duration::from_secs(5),
                            || ready.load(Ordering::Acquire) == workers - 1,
                            "w - 1 helpers active",
                        );
                        // Wake root from outside so it claims the remaining worker
                        // without blocking on a timer owned by a spinning worker.
                        wake_unit(root_key);
                        wait_for(
                            Duration::from_secs(5),
                            || ready.load(Ordering::Acquire) == workers,
                            "all w workers active",
                        );
                        SEARCH_ENTRIES.store(0, Ordering::SeqCst);
                        HOLD_SEARCHERS.store(true, Ordering::Release);
                        go.store(true, Ordering::Release);
                        wait_for(
                            Duration::from_secs(2),
                            || {
                                p.nsleep.load(Ordering::SeqCst)
                                    + SEARCH_ENTRIES.load(Ordering::SeqCst)
                                    == workers
                            },
                            "all workers parked or held in idle_search",
                        );
                        HOLD_SEARCHERS.store(false, Ordering::Release);
                        wait_all_parked(&p, workers);
                        done.store(true, Ordering::Release);
                        for key in helper_keys.iter() {
                            wake_unit(UnitKey(key.load(Ordering::Acquire)));
                        }
                        wake_unit(root_key);
                    })
                };

                // Park so the last spawned helper leaves root's private slot
                // and runs on a worker; observer wakes root once all helpers
                // are active.
                while ready.load(Ordering::Acquire) < workers - 1 {
                    park(None);
                }
                ready.fetch_add(1, Ordering::AcqRel);
                while !go.load(Ordering::Acquire) {
                    std::hint::spin_loop();
                }
                while !done.load(Ordering::Acquire) {
                    park(None);
                }
                observer.join().unwrap();
                0
            });
            SEARCH_ENTRIES.load(Ordering::SeqCst)
        });
        assert_eq!(peaks, [1, 1], "peak idle searchers for 4 and 8 workers");
    });
}

#[test]
fn native_metadata_stays_lazy_and_offloads_digest_to_memory_thread() {
    in_fresh_pool_process(
        "native_metadata_stays_lazy_and_offloads_digest_to_memory_thread",
        || {
            run_pool_test(1, 0, &|| {
                let memory = &pool().memory;
                let launch = memory.native_metadata("x86_64-unknown-linux-gnu", 419, false);
                assert_eq!(
                    launch.digest_resolved(),
                    !hirsel_core_ids::launch::DEFERRED_NATIVE_DIGEST,
                    "Memory::native_metadata must not eagerly hash the running image"
                );
                let clone = memory.native_metadata("x86_64-unknown-linux-gnu", 419, false);
                assert_eq!(
                    clone.digest_resolved(),
                    !hirsel_core_ids::launch::DEFERRED_NATIVE_DIGEST
                );

                let thread_name = Arc::new(std::sync::Mutex::new(None::<String>));
                let observed = Arc::clone(&thread_name);
                memory::offload_launch_digest(Box::new(move || {
                    *observed.lock().unwrap() = std::thread::current().name().map(str::to_owned);
                }));
                assert_eq!(
                    thread_name.lock().unwrap().as_deref(),
                    Some("hirsel-memory"),
                    "digest offload inside a pool unit must run on hirsel-memory"
                );

                // First digest read offloads hashing and caches across clones.
                let digest = launch.digest();
                assert_eq!(digest.len(), 32);
                assert!(launch.digest_resolved());
                assert!(clone.digest_resolved());
                assert_eq!(clone.digest(), digest);
                0
            });
        },
    );
}

/// Focused law 1 (9548b): a single-Unit program that never spawns helper Units
/// starts and exits with only 1 spawned worker, 1 opened slot poller, 1
/// allocated spare UnitStack, and zero Completion rings opened.
#[test]
fn single_unit_program_uses_one_worker_and_no_completion_ring() {
    in_fresh_pool_process(
        "single_unit_program_uses_one_worker_and_no_completion_ring",
        || {
            let status = launch::launch(1, 8, 64 << 20, 2, &|| {
                let p = pool();
                assert_eq!(p.w, 8);
                assert_eq!(
                    p.spawned_workers(),
                    1,
                    "single-Unit program must spawn only worker 0"
                );
                assert_eq!(
                    p.pollers.opened_count(),
                    1,
                    "single-Unit program must open only slot 0 poller"
                );
                assert!(
                    !p.pollers.any_completion_ring_open(),
                    "single-Unit program without SEND_ZC must open zero Completion rings"
                );
                assert_eq!(
                    p.memory.allocated_spare_count(),
                    0,
                    "worker 0 took its sole pre-mapped UnitStack and slots 1..w stay unallocated"
                );
                0
            });
            assert_eq!(status, 0);
        },
    );
}

/// Focused law 2 (9548b): spawning multiple concurrent Units scales workers
/// lazily from 1 up to `w` with zero lost wakes and clean shutdown/join.
#[test]
fn concurrent_units_scale_workers_lazily_up_to_w_with_clean_shutdown() {
    in_fresh_pool_process(
        "concurrent_units_scale_workers_lazily_up_to_w_with_clean_shutdown",
        || {
            for workers in [2usize, 4, 8] {
                let status = launch::launch(1, workers, 64 << 20, 2, &|| {
                    let p = pool();
                    assert_eq!(p.spawned_workers(), 1);
                    assert_eq!(p.pollers.opened_count(), 1);

                    let active = Arc::new(StdUsize::new(0));
                    let release = Arc::new(StdBool::new(false));
                    let done = Arc::new(StdUsize::new(0));
                    let root_key = crate::unit::current_key();

                    for _ in 0..workers - 1 {
                        let active = Arc::clone(&active);
                        let release = Arc::clone(&release);
                        let done = Arc::clone(&done);
                        must_spawn(one_turn(move || {
                            active.fetch_add(1, Ordering::AcqRel);
                            while !release.load(Ordering::Acquire) {
                                std::hint::spin_loop();
                            }
                            done.fetch_add(1, Ordering::AcqRel);
                        }));
                    }

                    // Wake root from outside once all w - 1 helpers occupy
                    // distinct workers, forcing worker w to scale up as well.
                    let driver = {
                        let active = Arc::clone(&active);
                        let release = Arc::clone(&release);
                        std::thread::spawn(move || {
                            wait_for(
                                Duration::from_secs(5),
                                || active.load(Ordering::Acquire) == workers - 1,
                                "w - 1 helpers concurrently active",
                            );
                            wake_unit(root_key);
                            wait_for(
                                Duration::from_secs(5),
                                || active.load(Ordering::Acquire) == workers,
                                "all w workers concurrently active",
                            );
                            release.store(true, Ordering::Release);
                        })
                    };

                    while active.load(Ordering::Acquire) < workers - 1 {
                        park(None);
                    }
                    active.fetch_add(1, Ordering::AcqRel);
                    while !release.load(Ordering::Acquire) {
                        std::hint::spin_loop();
                    }
                    driver.join().unwrap();
                    wait_for(
                        Duration::from_secs(5),
                        || done.load(Ordering::Acquire) == workers - 1,
                        "all helpers completed",
                    );
                    assert_eq!(p.spawned_workers(), workers);
                    assert_eq!(p.pollers.opened_count(), workers);
                    assert!(!p.pollers.any_completion_ring_open());
                    0
                });
                assert_eq!(status, 0);
            }
        },
    );
}

/// Liveness law (`units.rs:631`): a CPU-bound Unit calling `maybe_yield()` on a
/// slot with live socket or timer poll sources must not starve parked Units on
/// that slot when `p.work.queued == 0 && !has_private`.
#[test]
fn cpu_bound_maybe_yield_does_not_starve_slot_poll_sources() {
    in_fresh_pool_process(
        "cpu_bound_maybe_yield_does_not_starve_slot_poll_sources",
        || {
            use std::io::{Read, Write};
            use std::net::{TcpListener, TcpStream};
            use std::os::fd::OwnedFd;

            // 1. Timer poll source (net_used == false, next_timer != u64::MAX).
            run_pool_test(1, 0, &|| {
                let root_key = crate::unit::current_key();
                let cpu_active = Arc::new(StdBool::new(false));
                let timer_woke = Arc::new(StdBool::new(false));
                let stop = Arc::new(StdBool::new(false));

                {
                    let cpu_active = Arc::clone(&cpu_active);
                    let stop = Arc::clone(&stop);
                    must_spawn(one_turn(move || {
                        cpu_active.store(true, Ordering::Release);
                        while !stop.load(Ordering::Acquire) {
                            maybe_yield();
                        }
                    }));
                }

                let watchdog = {
                    let cpu_active = Arc::clone(&cpu_active);
                    let timer_woke = Arc::clone(&timer_woke);
                    let stop = Arc::clone(&stop);
                    std::thread::spawn(move || {
                        wait_for(
                            Duration::from_secs(2),
                            || cpu_active.load(Ordering::Acquire) || stop.load(Ordering::Acquire),
                            "cpu-bound helper active (timer)",
                        );
                        let limit = Instant::now() + Duration::from_millis(600);
                        while Instant::now() < limit && !timer_woke.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        if !timer_woke.load(Ordering::Acquire) {
                            stop.store(true, Ordering::Release);
                            wake_unit(root_key);
                        }
                    })
                };

                let deadline = now().saturating_add(5_000_000);
                while now() < deadline && !stop.load(Ordering::Acquire) {
                    park(Some(deadline));
                }
                if !stop.load(Ordering::Acquire) {
                    timer_woke.store(true, Ordering::Release);
                    stop.store(true, Ordering::Release);
                }
                watchdog.join().unwrap();
                assert!(
                    timer_woke.load(Ordering::Acquire),
                    "CPU-bound maybe_yield() starved slot timer while queued == 0"
                );
                0
            });

            // 2. TCP socket poll source (net_used == true) under both default
            //    slot pollers (io_uring on Linux) and readiness/epoll pollers.
            let run_socket_case = |mode: &'static str, use_default_launch: bool| {
                let body = move || -> u8 {
                    let root_key = crate::unit::current_key();
                    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                    listener.set_nonblocking(true).unwrap();
                    let addr = listener.local_addr().unwrap();

                    let mut sockets = hirsel_rt_reactor::Sockets::default();
                    let watch_fd: OwnedFd = listener.try_clone().unwrap().into();
                    let key = sockets.insert(watch_fd).unwrap();
                    sockets.arm(key, false, 1).unwrap();

                    let cpu_active = Arc::new(StdBool::new(false));
                    let echoed = Arc::new(StdBool::new(false));
                    let stop = Arc::new(StdBool::new(false));

                    {
                        let cpu_active = Arc::clone(&cpu_active);
                        let stop = Arc::clone(&stop);
                        must_spawn(one_turn(move || {
                            cpu_active.store(true, Ordering::Release);
                            while !stop.load(Ordering::Acquire) {
                                maybe_yield();
                            }
                        }));
                    }

                    let client = {
                        let cpu_active = Arc::clone(&cpu_active);
                        let echoed = Arc::clone(&echoed);
                        let stop = Arc::clone(&stop);
                        std::thread::spawn(move || {
                            wait_for(
                                Duration::from_secs(2),
                                || {
                                    cpu_active.load(Ordering::Acquire)
                                        || stop.load(Ordering::Acquire)
                                },
                                "cpu-bound helper active (socket)",
                            );
                            // Ensure root is parked and queued == 0 while helper runs past SLICE_NS.
                            std::thread::sleep(Duration::from_millis(5));
                            let mut stream = TcpStream::connect(addr).unwrap();
                            stream
                                .set_read_timeout(Some(Duration::from_millis(600)))
                                .unwrap();
                            stream.write_all(b"p").unwrap();
                            let mut buf = [0u8; 1];
                            if stream.read_exact(&mut buf).is_ok() && buf == *b"p" {
                                echoed.store(true, Ordering::Release);
                            }
                            stop.store(true, Ordering::Release);
                            wake_unit(root_key);
                        })
                    };

                    let mut served = false;
                    while !stop.load(Ordering::Acquire) {
                        take_xready(|_, _| {});
                        match listener.accept() {
                            Ok((mut conn, _)) => {
                                conn.set_nonblocking(false).unwrap();
                                let mut buf = [0u8; 1];
                                if conn.read_exact(&mut buf).is_ok() {
                                    let _ = conn.write_all(&buf);
                                    served = true;
                                }
                                break;
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                                park(None);
                            }
                            Err(err) => panic!("unexpected accept error ({mode}): {err}"),
                        }
                    }
                    client.join().unwrap();
                    sockets.release(key);
                    drop(sockets);
                    assert!(
                        served && echoed.load(Ordering::Acquire),
                        "CPU-bound maybe_yield() starved TCP socket readiness ({mode}) while queued == 0"
                    );
                    0
                };

                if use_default_launch {
                    let status = launch::launch(1, 1, 64 << 20, 2, &body);
                    assert_eq!(status, 0);
                } else {
                    run_pool_test(1, 0, &body);
                }
            };

            run_socket_case("default/io_uring", true);
            run_socket_case("readiness/epoll", false);
        },
    );
}
