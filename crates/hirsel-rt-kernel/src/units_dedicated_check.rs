//! Model-checker cases for dedicated shards.
//!
//! Note: `units_check` runs on readiness pollers (`slot_readiness_pollers`);
//! `io_uring`-specific shard behavior is verified separately by native Linux
//! integration tests in `units_dedicated_tests.rs`.
use super::super::{
    Pool, acquire_dedicated_shard, dedicated_slot_of, maybe_yield, on_dedicated_slot, one_turn,
    pool, release_dedicated_shard, spawn_job_on_dedicated, wake_id, worker_ix,
};
use super::{
    Case, FLAG, HOME, PARAM, await_arrival, compute_until, edge, now, param, register, rel, served,
    sleep_producer, sleep_until, this_unit, unit_name, wait_flag,
};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};

/// Dedicated-shard layout `(shards, spin_us)` for model-checker cases that
/// exercise dedicated shards. Ordinary cases default to `(0, 0)`.
pub(super) fn case_dedicated(name: &str) -> (usize, u32) {
    match name {
        "dedicated_shard_l2" => (1, 1),
        "dedicated_shard_respawn_l2" => (1, 0),
        _ => (0, 0),
    }
}

pub(super) fn install_check_pool(
    case: &Case,
    dedicated_shards: usize,
    dedicated_spin_us: u32,
    pollers: std::sync::Arc<hirsel_rt_reactor::SlotPollers>,
) {
    let plan = super::super::UntiedPlan::derive_with_dedicated(
        case.units as usize,
        case.workers,
        dedicated_shards,
        0,
        super::super::plan::HostEnvelope::UNLIMITED,
        super::super::plan::ReactorChoice::Readiness(hirsel_rt_reactor::Fallback::Planned),
    )
    .unwrap();
    let dedicated_opt = (dedicated_shards > 0).then(|| {
        (
            super::super::CorePlan {
                dedicated_cpus: vec![None; dedicated_shards],
                pool_cpus: Vec::new(),
            },
            dedicated_spin_us,
        )
    });
    super::super::install_pool(
        super::super::launch::new_pool_with_dedicated(plan, pollers, dedicated_opt, 5_000, false)
            .unwrap(),
    )
    .unwrap();
}

pub(super) fn thread_label(
    i: usize,
    w: usize,
    total_slots: usize,
    producers: &[(&'static str, fn())],
) -> (String, bool) {
    if i < w {
        (format!("w{i}"), false)
    } else if i < total_slots {
        (format!("d{}", i - w), false)
    } else {
        (producers[i - total_slots].0.to_string(), true)
    }
}

pub(super) fn run_worker(is_dedicated: bool, ix: usize) {
    crate::fiber::arm();
    let _alternate = crate::fiber::Alternate::install().unwrap();
    if is_dedicated {
        super::super::dedicated_worker_main_check(&pool(), ix);
    } else {
        super::super::worker_main(&pool(), ix);
    }
}

pub(super) fn dump_dedicated(p: &Pool, s: &mut String) {
    for offset in 0..p.dedicated.len() {
        let ix = p.w + offset;
        let shard = &p.dedicated.shards[offset];
        let _ = writeln!(
            s,
            "  shard {offset} (slot {ix}): pending {}, leased {}, parked {}, next timer {}, last poll {}, timers {:?}",
            unit_name(shard.pending.raw() as usize),
            shard.leased.raw(),
            shard.parked.raw(),
            rel(p.slots[ix].next_timer.raw()),
            rel(p.slots[ix].last_poll.raw()),
            p.slots[ix]
                .timers
                .peek(|entries| super::super::timers::snapshot(entries, rel))
        );
    }
}

static L2_HELPER_ID: AtomicU32 = AtomicU32::new(u32::MAX);

fn dedicated_shard_l2_body(id: u32) -> u8 {
    let w = pool().w;
    match id {
        0 => {
            assert!(
                worker_ix() < w && !on_dedicated_slot(),
                "general root unit 0 ran on dedicated slot {}",
                worker_ix()
            );
            let shard_offset = acquire_dedicated_shard().expect("acquire shard 0");
            assert!(
                acquire_dedicated_shard().is_none(),
                "single shard must be exclusively leased"
            );
            let shard_slot = dedicated_slot_of(shard_offset).expect("shard slot");
            assert_eq!(shard_slot, w);

            spawn_job_on_dedicated(
                one_turn(move || {
                    assert_eq!(worker_ix(), shard_slot, "H1 must start on dedicated shard");
                    assert!(on_dedicated_slot(), "H1 must observe dedicated slot");
                    // CONC-14: run_beside must return false on dedicated shards.
                    let mut ran = false;
                    let mut job = || {
                        ran = true;
                    };
                    let mut jobs: [&mut dyn FnMut(); 1] = [&mut job];
                    // SAFETY: trivial non-parking inline closure.
                    let offloaded = unsafe { crate::tasks::run_beside(&mut jobs) };
                    assert!(
                        !offloaded && !ran,
                        "run_beside must return false without offloading on a dedicated shard"
                    );

                    register();
                    let h1_id = this_unit();
                    assert_eq!(
                        HOME[h1_id as usize].load(Ordering::Relaxed),
                        shard_slot,
                        "H1 socket must home on dedicated shard"
                    );
                    L2_HELPER_ID.store(h1_id, Ordering::Release);
                    FLAG[0].store(true, Ordering::SeqCst);
                    wake_id(1);

                    maybe_yield();
                    assert_eq!(
                        worker_ix(),
                        shard_slot,
                        "H1 must stay on dedicated shard across maybe_yield"
                    );

                    await_arrival(7);
                    assert_eq!(
                        worker_ix(),
                        shard_slot,
                        "H1 must resume on dedicated shard after socket wake"
                    );
                    FLAG[1].store(true, Ordering::SeqCst);
                    wake_id(0);
                }),
                shard_offset,
            )
            .expect("spawn H1 on dedicated shard");

            wait_flag(1);
            assert!(
                worker_ix() < w,
                "general root unit 0 must stay off dedicated shard"
            );
            release_dedicated_shard(shard_offset);
            let shard_offset2 = acquire_dedicated_shard().expect("immediate re-acquire shard");
            assert_eq!(shard_offset2, shard_offset);

            spawn_job_on_dedicated(
                one_turn(move || {
                    assert_eq!(worker_ix(), shard_slot, "H2 must start on dedicated shard");
                    sleep_until(now() + param(1));
                    assert_eq!(
                        worker_ix(),
                        shard_slot,
                        "H2 must resume on dedicated shard after timer"
                    );
                    FLAG[2].store(true, Ordering::SeqCst);
                    wake_id(0);
                }),
                shard_offset2,
            )
            .expect("spawn H2 on dedicated shard");

            wait_flag(2);
            release_dedicated_shard(shard_offset2);
            let check = acquire_dedicated_shard().expect("shard reclaimed");
            release_dedicated_shard(check);
            served(0, "dedicated shard H1->H2 lifecycle and reclaim verified");
        }
        _ => {
            wait_flag(0);
            assert!(
                worker_ix() < w && !on_dedicated_slot(),
                "general unit 1 must never run on dedicated shard"
            );
            compute_until(now() + param(2));
            assert!(
                worker_ix() < w,
                "general unit 1 must stay on general workers across yields"
            );
            served(
                1,
                "general unit 1 woke from dedicated shard without stealing",
            );
        }
    }
    0
}

fn dedicated_shard_respawn_l2_body(id: u32) -> u8 {
    let w = pool().w;
    match id {
        0 => {
            let shard_slot = w;
            for round in 0..3u32 {
                let offset = acquire_dedicated_shard().expect("acquire shard");
                assert_eq!(dedicated_slot_of(offset), Some(shard_slot));
                let flag_ix = round as usize;
                FLAG[flag_ix].store(false, Ordering::SeqCst);
                let wake_general = round == 0;
                spawn_job_on_dedicated(
                    one_turn(move || {
                        assert_eq!(worker_ix(), shard_slot);
                        if wake_general {
                            FLAG[3].store(true, Ordering::SeqCst);
                            wake_id(1);
                        }
                        sleep_until(now() + param(0));
                        assert_eq!(worker_ix(), shard_slot);
                        FLAG[flag_ix].store(true, Ordering::SeqCst);
                        wake_id(0);
                    }),
                    offset,
                )
                .expect("spawn dedicated helper");
                wait_flag(flag_ix);
                assert!(worker_ix() < w);
                release_dedicated_shard(offset);
            }
            served(0, "3 immediate H1->H2->H3 respawns with spin_us=0 verified");
        }
        _ => {
            wait_flag(3);
            assert!(worker_ix() < w && !on_dedicated_slot());
            compute_until(now() + param(1));
            assert!(worker_ix() < w);
            served(1, "general unit 1 stayed strictly on general pool");
        }
    }
    0
}

pub(super) const CASE_L2: Case = Case {
    name: "dedicated_shard_l2",
    workers: 2,
    units: 2,
    body: dedicated_shard_l2_body,
    producers: &[("client", || {
        while !FLAG[0].load(Ordering::SeqCst) {
            sleep_producer(now() + 200);
        }
        sleep_producer(now() + param(0));
        let h1_id = L2_HELPER_ID.load(Ordering::Acquire);
        edge(h1_id, 7);
    })],
    goals: 0b11,
    params: |r| {
        PARAM[0].store(r(0, 3_000), Ordering::Relaxed);
        PARAM[1].store(r(200, 2_000), Ordering::Relaxed);
        PARAM[2].store(r(200, 2_000), Ordering::Relaxed);
    },
    pct: None,
};

pub(super) const CASE_RESPAWN_L2: Case = Case {
    name: "dedicated_shard_respawn_l2",
    workers: 2,
    units: 2,
    body: dedicated_shard_respawn_l2_body,
    producers: &[],
    goals: 0b11,
    params: |r| {
        PARAM[0].store(r(100, 1_500), Ordering::Relaxed);
        PARAM[1].store(r(200, 2_000), Ordering::Relaxed);
    },
    pct: None,
};

#[cfg(test)]
mod l2_tests {
    use super::super::{CASES, run_one};

    fn check_l2(case: &str) {
        if std::env::var("HIRSEL_CHECK_CHILD").as_deref() == Ok(case) {
            let seed = std::env::var("HIRSEL_CHECK_SEED").unwrap().parse().unwrap();
            let out = std::env::var("HIRSEL_CHECK_OUT").unwrap();
            run_one(
                CASES.iter().find(|c| c.name == case).unwrap(),
                seed,
                &out,
                |_| {},
            );
        }
        let env = |k: &str, d: u64| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(d)
        };
        let first = env("HIRSEL_CHECK_FROM", 0);
        let count = env("HIRSEL_CHECK_SEEDS", 2000);
        let jobs = env("HIRSEL_CHECK_JOBS", 2).max(1) as usize;
        let exe = std::env::current_exe().unwrap();
        let test = format!("units::check::dedicated::l2_tests::{case}");
        let pid = std::process::id();
        let mut seed = first;
        let mut running: Vec<(u64, std::process::Child, std::path::PathBuf)> = Vec::new();
        let mut completed = 0u64;
        while seed < first + count || !running.is_empty() {
            while running.len() < jobs && seed < first + count {
                let out = std::env::temp_dir().join(format!("hirsel-l2-{pid}-{case}-{seed}.txt"));
                let child = std::process::Command::new(&exe)
                    .args(["--exact", &test, "--nocapture", "--test-threads=1", "-q"])
                    .env("HIRSEL_CHECK_CHILD", case)
                    .env("HIRSEL_CHECK_SEED", seed.to_string())
                    .env("HIRSEL_CHECK_OUT", &out)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                running.push((seed, child, out));
                seed += 1;
            }
            let (s, mut child, out) = running.remove(0);
            let status = child.wait().unwrap();
            let text = std::fs::read_to_string(&out).unwrap_or_default();
            let _ = std::fs::remove_file(&out);
            match status.code() {
                Some(0) => completed += 1,
                Some(2) => {}
                code => {
                    for (_, mut c, p) in running {
                        let _ = c.kill();
                        let _ = c.wait();
                        let _ = std::fs::remove_file(&p);
                    }
                    panic!("{case}: law violated at seed {s} (exit {code:?})\n{text}");
                }
            }
        }
        assert!(completed > 0, "{case}: zero schedules completed");
    }

    #[test]
    fn dedicated_shard_l2() {
        check_l2("dedicated_shard_l2");
    }

    #[test]
    fn dedicated_shard_respawn_l2() {
        check_l2("dedicated_shard_respawn_l2");
    }
}
