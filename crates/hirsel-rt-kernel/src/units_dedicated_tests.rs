#![allow(
    clippy::disallowed_methods,
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "dedicated-shard pool tests isolate the process-global untied pool in child processes and fail by panicking"
)]
use super::*;
use std::sync::atomic::{AtomicBool as StdBool, AtomicUsize as StdUsize};
use std::time::{Duration, Instant};

const CHILD_ENV: &str = "HIRSEL_UNITS_DEDICATED_TEST_CHILD";

fn in_fresh_pool_process(name: &str, body: impl FnOnce()) {
    if std::env::var(CHILD_ENV).as_deref() == Ok(name) {
        body();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            &format!("units::dedicated_tests::{name}"),
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, name)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "dedicated pool test child `{name}` failed (status {:?})\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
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

#[test]
fn select_core_plan_excludes_smt_siblings_prefers_isolated_and_refuses_empty_pool() {
    let allowed: Vec<usize> = (0..16).collect();
    let siblings = |cpu: usize| {
        let base = cpu % 8;
        vec![base, base + 8]
    };

    let (layout, plan) = resolve_worker_layout_with(
        0,
        0,
        None,
        &allowed,
        DedicatedConfig {
            cores: 2,
            spin_us: DEFAULT_DEDICATED_SPIN_US,
        },
        true,
        siblings,
        &[],
        None,
    )
    .unwrap();
    assert_eq!(
        layout,
        WorkerLayout {
            pool: 12,
            shards: 2
        }
    );
    assert_eq!(plan.dedicated_cpus, vec![Some(0), Some(1)]);
    assert_eq!(plan.pool_cpus.len(), 12);
    for excluded in [0, 1, 8, 9] {
        assert!(
            !plan.pool_cpus.contains(&excluded),
            "SMT sibling or dedicated CPU {excluded} leaked into pool_cpus: {:?}",
            plan.pool_cpus
        );
    }

    let (_, iso_plan) = resolve_worker_layout_with(
        0,
        0,
        None,
        &allowed,
        DedicatedConfig {
            cores: 2,
            spin_us: 50,
        },
        true,
        siblings,
        &[6, 15],
        None,
    )
    .unwrap();
    assert_eq!(iso_plan.dedicated_cpus, vec![Some(6), Some(15)]);
    assert_eq!(iso_plan.pool_cpus.len(), 12);
    for excluded in [6, 14, 7, 15] {
        assert!(!iso_plan.pool_cpus.contains(&excluded));
    }

    let err = select_core_plan_with(&[0, 1], 1, 0, true, |_| vec![0, 1], &[], None).unwrap_err();
    assert!(
        err.contains("0 pool CPUs remain"),
        "unexpected error: {err}"
    );

    let err = select_core_plan_with(
        &[0, 1, 2, 3],
        1,
        2,
        true,
        |c| {
            let b = c % 2;
            vec![b, b + 2]
        },
        &[],
        None,
    )
    .unwrap_err();
    assert!(
        err.contains("2 pool CPUs remain"),
        "unexpected error: {err}"
    );

    let (darwin_layout, darwin_plan) = resolve_worker_layout_with(
        0,
        1,
        None,
        &[0, 1, 2, 3],
        DedicatedConfig {
            cores: 2,
            spin_us: 50,
        },
        false,
        |c| vec![c],
        &[],
        None,
    )
    .unwrap();
    assert_eq!(darwin_layout, WorkerLayout { pool: 1, shards: 2 });
    assert_eq!(darwin_plan.dedicated_cpus, vec![None, None]);
    assert_eq!(darwin_plan.pool_cpus.len(), 2);
    assert!(select_core_plan_with(&[0, 1, 2, 3], 3, 1, false, |c| vec![c], &[], None).is_err());
}

#[test]
fn dedicated_zero_spawns_no_shards_and_preserves_lazy_workers() {
    in_fresh_pool_process(
        "dedicated_zero_spawns_no_shards_and_preserves_lazy_workers",
        || {
            let status = launch_with_dedicated(
                1,
                8,
                DedicatedConfig {
                    cores: 0,
                    spin_us: DEFAULT_DEDICATED_SPIN_US,
                },
                None,
                64 << 20,
                2,
                &|| {
                    let p = pool();
                    assert_eq!(p.w, 8);
                    assert_eq!(p.dedicated_shards(), 0);
                    assert_eq!(p.total_slots(), 8);
                    assert_eq!(p.spawned_workers(), 1);
                    assert_eq!(p.pollers.opened_count(), 1);
                    assert_eq!(p.memory.allocated_spare_count(), 0);
                    assert!(acquire_dedicated_shard().is_none());
                    0
                },
            );
            assert_eq!(status, 0);
        },
    );
}

#[test]
fn dedicated_launch_eager_handshake_and_not_started_on_overflow() {
    in_fresh_pool_process(
        "dedicated_launch_eager_handshake_and_not_started_on_overflow",
        || {
            let ran = Arc::new(StdBool::new(false));
            let ran_check = Arc::clone(&ran);
            let too_many = crate::host::sys::allowed_cpu_count() + 1;
            let status = launch_with_dedicated(
                1,
                0,
                DedicatedConfig {
                    cores: too_many,
                    spin_us: DEFAULT_DEDICATED_SPIN_US,
                },
                None,
                64 << 20,
                2,
                &move || {
                    ran_check.store(true, Ordering::Release);
                    0
                },
            );
            assert_eq!(status, crate::process::NOT_STARTED);
            assert!(
                !ran.load(Ordering::Acquire),
                "run must never execute when core plan fails"
            );

            let status = launch_with_dedicated(
                1,
                0,
                DedicatedConfig {
                    cores: 1,
                    spin_us: 50,
                },
                Some(CorePlan {
                    dedicated_cpus: vec![None],
                    pool_cpus: Vec::new(),
                }),
                64 << 20,
                2,
                &|| 0,
            );
            assert_eq!(status, crate::process::NOT_STARTED);

            let allowed = crate::host::sys::allowed_cpus();
            if select_core_plan(&allowed, 1, 0, None).is_ok() {
                let status = launch_with_dedicated(
                    1,
                    2,
                    DedicatedConfig {
                        cores: 1,
                        spin_us: DEFAULT_DEDICATED_SPIN_US,
                    },
                    None,
                    64 << 20,
                    2,
                    &|| {
                        let p = pool();
                        assert_eq!(p.w, 2);
                        assert_eq!(p.dedicated_shards(), 1);
                        assert_eq!(p.total_slots(), 3);
                        assert_eq!(p.pollers.opened_count(), 2);
                        assert_eq!(p.spawned_workers(), 1);
                        assert_eq!(dedicated_shard_count(), 1);
                        assert_eq!(dedicated_slot_of(0), Some(2));
                        0
                    },
                );
                assert_eq!(status, 0);
            }
        },
    );
}

#[test]
fn dedicated_shard_exclusivity_inline_beside_and_reclaim() {
    in_fresh_pool_process(
        "dedicated_shard_exclusivity_inline_beside_and_reclaim",
        || {
            let run_case = |use_default_launch: bool| {
                let body = || -> u8 {
                    let p = pool();
                    let w = p.w;
                    let root_key = crate::unit::current_key();
                    assert_eq!(p.dedicated_shards(), 1);
                    let shard_offset = acquire_dedicated_shard().unwrap();
                    assert!(acquire_dedicated_shard().is_none());
                    let shard_slot = dedicated_slot_of(shard_offset).unwrap();
                    assert_eq!(shard_slot, w);

                    let stop_noise = Arc::new(StdBool::new(false));
                    let noise_runs = Arc::new(StdUsize::new(0));
                    let noise_on_shard = Arc::new(StdBool::new(false));
                    for _ in 0..4 {
                        let stop_noise = Arc::clone(&stop_noise);
                        let noise_runs = Arc::clone(&noise_runs);
                        let noise_on_shard = Arc::clone(&noise_on_shard);
                        must_spawn(one_turn(move || {
                            while !stop_noise.load(Ordering::Acquire) {
                                if worker_ix() == shard_slot || on_dedicated_slot() {
                                    noise_on_shard.store(true, Ordering::Release);
                                }
                                noise_runs.fetch_add(1, Ordering::Relaxed);
                                maybe_yield();
                            }
                        }));
                    }

                    let h1_key = Arc::new(std::sync::atomic::AtomicU64::new(UnitKey::NONE.0));
                    let h1_req = Arc::new(StdUsize::new(0));
                    let h1_ack = Arc::new(StdUsize::new(0));
                    let h1_wrong_slot = Arc::new(StdBool::new(false));
                    let h1_beside_offloaded = Arc::new(StdBool::new(false));
                    let h1_done = Arc::new(StdBool::new(false));
                    {
                        let h1_key = Arc::clone(&h1_key);
                        let h1_req = Arc::clone(&h1_req);
                        let h1_ack = Arc::clone(&h1_ack);
                        let h1_wrong_slot = Arc::clone(&h1_wrong_slot);
                        let h1_beside_offloaded = Arc::clone(&h1_beside_offloaded);
                        let h1_done = Arc::clone(&h1_done);
                        spawn_job_on_dedicated(
                            one_turn(move || {
                                h1_key.store(crate::unit::current_key().0, Ordering::Release);
                                if worker_ix() != shard_slot || !on_dedicated_slot() {
                                    h1_wrong_slot.store(true, Ordering::Release);
                                }
                                let mut job = || {};
                                let mut jobs: [&mut dyn FnMut(); 1] = [&mut job];
                                // SAFETY: trivial non-parking closure.
                                if unsafe { crate::tasks::run_beside(&mut jobs) } {
                                    h1_beside_offloaded.store(true, Ordering::Release);
                                }
                                if uses_file_ring() {
                                    let _ = std::fs::File::open("/dev/null");
                                }
                                for round in 1..=8usize {
                                    while h1_req.load(Ordering::Acquire) < round {
                                        park(None);
                                    }
                                    maybe_yield();
                                    if worker_ix() != shard_slot || !on_dedicated_slot() {
                                        h1_wrong_slot.store(true, Ordering::Release);
                                    }
                                    h1_ack.store(round, Ordering::Release);
                                    wake_unit(root_key);
                                }
                                h1_done.store(true, Ordering::Release);
                                wake_unit(root_key);
                            }),
                            shard_offset,
                        )
                        .unwrap();
                    }

                    wait_for(
                        Duration::from_secs(5),
                        || h1_key.load(Ordering::Acquire) != UnitKey::NONE.0,
                        "H1 started on dedicated shard",
                    );
                    let hk = UnitKey(h1_key.load(Ordering::Acquire));
                    for round in 1..=8usize {
                        h1_req.store(round, Ordering::Release);
                        wake_unit(hk);
                        while h1_ack.load(Ordering::Acquire) < round {
                            park(Some(now().saturating_add(500_000)));
                        }
                    }
                    while !h1_done.load(Ordering::Acquire) {
                        park(Some(now().saturating_add(500_000)));
                    }

                    assert!(
                        !h1_wrong_slot.load(Ordering::Acquire),
                        "dedicated helper H1 left its exclusive shard"
                    );
                    assert!(
                        !h1_beside_offloaded.load(Ordering::Acquire),
                        "run_beside must return false on dedicated shards"
                    );

                    release_dedicated_shard(shard_offset);
                    let shard_offset2 = acquire_dedicated_shard().unwrap();
                    assert_eq!(shard_offset2, shard_offset);
                    let h2_ran_on = Arc::new(StdUsize::new(usize::MAX));
                    let h2_done = Arc::new(StdBool::new(false));
                    {
                        let h2_ran_on = Arc::clone(&h2_ran_on);
                        let h2_done = Arc::clone(&h2_done);
                        spawn_job_on_dedicated(
                            one_turn(move || {
                                h2_ran_on.store(worker_ix(), Ordering::Release);
                                h2_done.store(true, Ordering::Release);
                                wake_unit(root_key);
                            }),
                            shard_offset2,
                        )
                        .unwrap();
                    }
                    while !h2_done.load(Ordering::Acquire) {
                        park(Some(now().saturating_add(500_000)));
                    }
                    assert_eq!(h2_ran_on.load(Ordering::Acquire), shard_slot);
                    release_dedicated_shard(shard_offset2);

                    stop_noise.store(true, Ordering::Release);
                    assert!(
                        !noise_on_shard.load(Ordering::Acquire),
                        "general helper stole onto dedicated shard"
                    );
                    0
                };

                if use_default_launch {
                    let allowed = crate::host::sys::allowed_cpus();
                    if select_core_plan(&allowed, 1, 0, None).is_ok() {
                        let status = launch_with_dedicated(
                            1,
                            2,
                            DedicatedConfig {
                                cores: 1,
                                spin_us: DEFAULT_DEDICATED_SPIN_US,
                            },
                            None,
                            64 << 20,
                            2,
                            &body,
                        );
                        assert_eq!(status, 0);
                    }
                } else {
                    let host = plan::HostEnvelope::observe().unwrap();
                    let plan = UntiedPlan::derive_with_dedicated(
                        1,
                        2,
                        1,
                        64 << 20,
                        host,
                        plan::ReactorChoice::Readiness(hirsel_rt_reactor::Fallback::Planned),
                    )
                    .unwrap();
                    let pollers =
                        hirsel_rt_reactor::slot_readiness_pollers(plan.total_slots(), here)
                            .unwrap();
                    let core_plan = CorePlan {
                        dedicated_cpus: vec![None],
                        pool_cpus: Vec::new(),
                    };
                    let status = launch_planned_with_dedicated(
                        plan,
                        pollers,
                        core_plan,
                        DEFAULT_DEDICATED_SPIN_US,
                        &body,
                        5_000,
                    )
                    .unwrap();
                    assert_eq!(status, 0);
                }
            };

            run_case(true);
            run_case(false);
        },
    );
}

#[test]
fn dedicated_shard_spin_poll_slot_wakes_promptly() {
    in_fresh_pool_process("dedicated_shard_spin_poll_slot_wakes_promptly", || {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::os::fd::OwnedFd;

        let run_socket_case = |mode: &'static str, use_default_launch: bool| {
            let body = move || -> u8 {
                let root_key = crate::unit::current_key();
                let shard_offset = acquire_dedicated_shard().unwrap();
                let shard_slot = dedicated_slot_of(shard_offset).unwrap();

                let echoed = Arc::new(StdBool::new(false));
                let server_ready = Arc::new(std::sync::Mutex::new(None::<std::net::SocketAddr>));
                let done = Arc::new(StdBool::new(false));

                {
                    let server_ready = Arc::clone(&server_ready);
                    let done = Arc::clone(&done);
                    spawn_job_on_dedicated(
                        one_turn(move || {
                            assert_eq!(worker_ix(), shard_slot);
                            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                            listener.set_nonblocking(true).unwrap();
                            let addr = listener.local_addr().unwrap();

                            let mut sockets = hirsel_rt_reactor::Sockets::default();
                            let watch_fd: OwnedFd = listener.try_clone().unwrap().into();
                            let key = sockets.insert(watch_fd).unwrap();
                            sockets.arm(key, false, 1).unwrap();
                            *server_ready.lock().unwrap() = Some(addr);

                            loop {
                                take_xready(|_, _| {});
                                match listener.accept() {
                                    Ok((mut conn, _)) => {
                                        assert_eq!(
                                            worker_ix(),
                                            shard_slot,
                                            "dedicated server must stay on shard ({mode})"
                                        );
                                        conn.set_nonblocking(false).unwrap();
                                        let mut buf = [0u8; 1];
                                        conn.read_exact(&mut buf).unwrap();
                                        conn.write_all(&buf).unwrap();
                                        break;
                                    }
                                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                                        park(None);
                                    }
                                    Err(err) => {
                                        panic!("unexpected accept error ({mode}): {err}")
                                    }
                                }
                            }
                            sockets.release(key);
                            drop(sockets);
                            done.store(true, Ordering::Release);
                            wake_unit(root_key);
                        }),
                        shard_offset,
                    )
                    .unwrap();
                }

                let client = {
                    let server_ready = Arc::clone(&server_ready);
                    let echoed = Arc::clone(&echoed);
                    std::thread::spawn(move || {
                        let addr = loop {
                            if let Some(addr) = *server_ready.lock().unwrap() {
                                break addr;
                            }
                            std::thread::yield_now();
                        };
                        let mut stream = TcpStream::connect(addr).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        stream.write_all(b"d").unwrap();
                        let mut buf = [0u8; 1];
                        if stream.read_exact(&mut buf).is_ok() && buf == *b"d" {
                            echoed.store(true, Ordering::Release);
                        }
                    })
                };

                while !done.load(Ordering::Acquire) {
                    park(Some(now().saturating_add(500_000)));
                }
                client.join().unwrap();
                release_dedicated_shard(shard_offset);
                assert!(
                    echoed.load(Ordering::Acquire),
                    "dedicated shard socket echo failed ({mode})"
                );
                0
            };

            if use_default_launch {
                let allowed = crate::host::sys::allowed_cpus();
                if select_core_plan(&allowed, 1, 0, None).is_ok() {
                    let status = launch_with_dedicated(
                        1,
                        1,
                        DedicatedConfig {
                            cores: 1,
                            spin_us: DEFAULT_DEDICATED_SPIN_US,
                        },
                        None,
                        64 << 20,
                        2,
                        &body,
                    );
                    assert_eq!(status, 0);
                }
            } else {
                let host = plan::HostEnvelope::observe().unwrap();
                let plan = UntiedPlan::derive_with_dedicated(
                    1,
                    1,
                    1,
                    64 << 20,
                    host,
                    plan::ReactorChoice::Readiness(hirsel_rt_reactor::Fallback::Planned),
                )
                .unwrap();
                let pollers =
                    hirsel_rt_reactor::slot_readiness_pollers(plan.total_slots(), here).unwrap();
                let core_plan = CorePlan {
                    dedicated_cpus: vec![None],
                    pool_cpus: Vec::new(),
                };
                let status = launch_planned_with_dedicated(
                    plan,
                    pollers,
                    core_plan,
                    DEFAULT_DEDICATED_SPIN_US,
                    &body,
                    0,
                )
                .unwrap();
                assert_eq!(status, 0);
            }
        };

        run_socket_case("default/io_uring", true);
        run_socket_case("readiness/epoll", false);
    });
}
