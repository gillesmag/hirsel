use super::*;
use hirsel_rt_kernel::units::LIVE;
use hirsel_rt_kernel::units::current;
use hirsel_rt_kernel::units::directory::SpawnErr;
use hirsel_rt_kernel::units::directory::spawn_job;
use hirsel_rt_kernel::units::here;
use hirsel_rt_kernel::units::launch;
use hirsel_rt_kernel::units::park;
use hirsel_rt_kernel::units::plan::UntiedPlan;
use hirsel_rt_kernel::units::wake;
use hirsel_rt_kernel::{host::envelope::HostEnvelope, units::plan::ReactorChoice};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::atomic::{AtomicU32, AtomicUsize};

const CAPACITY: &str = "HIRSEL_TEST_UNIT_DIRECTORY_CAPACITY";

#[test]
fn unit_ids_past_32k_and_directory_bounded() {
    for capacity in [64, 33_001] {
        let outcome = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "units::directory::tests::run_directory_case",
                "--ignored",
                "--nocapture",
            ])
            .env(CAPACITY, capacity.to_string())
            .output()
            .unwrap();
        assert!(
            outcome.status.success()
                && String::from_utf8_lossy(&outcome.stdout).contains("1 passed"),
            "{outcome:?}"
        );
    }
}

#[test]
#[ignore = "invoked in fresh pools by the directory law"]
fn run_directory_case() {
    let capacity: u32 = std::env::var(CAPACITY).unwrap().parse().unwrap();
    let mut host = HostEnvelope::UNLIMITED;
    if capacity == 64 {
        // Fit exactly 64 live units by the physical accounting formula.
        let page = host.page_bytes;
        let commit = hirsel_rt_kernel::fiber::commit_for_page(page);
        let fixed =
            2 * commit + page + 64 * 1024 + 256 * size_of::<hirsel_core_net::ready::Event>();
        // PACK-18 reserves one turn and one task stack for this root.
        // The other live records can park without holding either stack.
        let root_stacks = 2 * commit;
        let parked_unit = 2 * 1024 + size_of::<Unit>();
        host.memory_limit = Some((fixed + root_stacks + 64 * parked_unit) as u64);
    }
    let mut plan = UntiedPlan::derive(
        1,
        1,
        288,
        host,
        ReactorChoice::Readiness(hirsel_core_net::Fallback::Planned),
    )
    .unwrap();
    if capacity > 64 {
        assert!(
            plan.max_units > 33_001,
            "logical charge must not cap replay units"
        );
        // Hold only the selected number of records in the high-water case.
        plan.max_units = capacity;
    }
    assert_eq!(plan.max_units, capacity);
    let pollers = hirsel_core_net::slot_readiness_pollers(1, here).unwrap();
    let action = || {
        let owner = hirsel_rt_kernel::unit::current_key();
        let remain = Arc::new(AtomicUsize::new(capacity as usize - 1));
        let highest = Arc::new(AtomicU32::new(0));
        let directory = &pool().units;
        assert!(
            directory.chunk(1024).is_none(),
            "only the root's chunk is live"
        );
        for _ in 1..capacity {
            let remain = remain.clone();
            let highest = highest.clone();
            assert!(
                spawn_job(hirsel_rt_kernel::units::one_turn(move || {
                    highest.fetch_max(current(), Ordering::Relaxed);
                    if remain.fetch_sub(1, Ordering::AcqRel) == 1 {
                        hirsel_rt_kernel::unit::wake_key(owner);
                    }
                }))
                .is_ok()
            );
        }
        assert!(matches!(
            spawn_job(hirsel_rt_kernel::units::one_turn(|| panic!("the refused helper ran"))),
            Err(SpawnErr::Exhausted { live, max_units, physical })
                if live == capacity as usize && max_units == capacity && physical == (capacity == 64)
        ));
        assert_eq!(LIVE.load(Ordering::SeqCst), capacity as usize);
        assert!(directory.chunk(capacity).is_none());
        while remain.load(Ordering::Acquire) != 0 {
            park(None);
        }
        assert_eq!(highest.load(Ordering::Relaxed), capacity - 1);
        assert_eq!(LIVE.load(Ordering::SeqCst), 1);

        let reply = Reply::new();
        struct Pinned(*const Reply);
        // SAFETY: the root keeps the reply live across the spawn and wait.
        unsafe impl Send for Pinned {}
        let pinned = Pinned(&reply);
        assert!(
            spawn_job(hirsel_rt_kernel::units::one_turn(move || {
                let pinned = pinned;
                assert!(current() < capacity);
                // SAFETY: the root awaits this sole completion.
                unsafe { Reply::complete(pinned.0) }
            }))
            .is_ok()
        );
        reply.wait();
        if capacity > 64 {
            crate::units_lang::tests::check_published_port_reuse();
        }
        0
    };
    assert_eq!(
        launch::launch_planned(plan, pollers, &action, 0).unwrap(),
        0
    );
}
