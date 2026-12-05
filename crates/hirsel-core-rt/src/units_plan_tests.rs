use super::*;
use hirsel_rt_kernel::units::plan::KIB;
use hirsel_rt_kernel::units::plan::MIB;
use hirsel_rt_kernel::units::plan::ReactorChoice;
use hirsel_rt_kernel::units::plan::UntiedPlan;

#[test]
fn plan_derivation_and_envelope_refusal() {
    let unbounded = HostEnvelope::UNLIMITED;
    let derive = |host, choice| UntiedPlan::derive(1, 4, 64 * MIB as u64, host, choice);
    let plan = derive(unbounded, ReactorChoice::IoUring).unwrap();
    assert_eq!(plan.max_units, 0xff_ffff);
    assert_eq!(plan.logical_units_hint, 233_017);
    assert_eq!(plan.fixed_threads, 17);
    assert_eq!(plan.max_host_threads, 32);
    // Four workers: 36 KiB of rings, a 4 KiB buffer ring and 256 buffers of
    // 4 KiB each.
    assert_eq!(plan.pinned_ring_bytes, 4 * (36 + 4 + 1024) * KIB);
    assert_eq!(plan.retained_bytes, 8 * MIB);
    assert_eq!(plan.reclaim_bytes, 2 * MIB);

    let constrained = HostEnvelope {
        page_bytes: 16 * KIB,
        address_space_limit: Some(32 * MIB as u64),
        thread_limit: Some(24),
        memlock_limit: Some(768 * KIB as u64),
        ..unbounded
    };
    assert!(
        derive(constrained, ReactorChoice::IoUring)
            .unwrap_err()
            .contains("RLIMIT_MEMLOCK")
    );
    let constrained = HostEnvelope {
        memlock_limit: Some(1280 * KIB as u64),
        ..constrained
    };
    let plan = derive(constrained, ReactorChoice::IoUring).unwrap();
    assert_eq!(plan.fixed_threads, 13);
    assert!(plan.fixed_threads + 4 + plan.max_host_threads <= 24);
    assert_eq!(plan.reactor.iowq_bounded, 1);
    assert_eq!(plan.reactor.iowq_unbounded, 1);
    // With 16 KiB pages: 144 KiB of rings, a 16 KiB buffer ring and 1 MiB of
    // buffers for each worker; half the lock limit holds the first two.
    assert_eq!(plan.pinned_ring_bytes, 4 * (144 + 16 + 1024) * KIB);
    for bytes in [
        plan.worker_stack_bytes,
        plan.host_stack_bytes,
        plan.memory_stack_bytes,
        plan.unit_stack_bytes,
    ] {
        assert_eq!(bytes % (16 * KIB), 0);
    }

    let no_ring = HostEnvelope {
        memlock_limit: Some(32 * KIB as u64),
        ..unbounded
    };
    let fallback = derive(no_ring, ReactorChoice::Auto).unwrap();
    assert_eq!(
        fallback.reactor.readiness,
        Some(hirsel_core_net::Fallback::Memlock)
    );
    assert_eq!(fallback.fixed_threads, 5);
    assert_eq!(fallback.pinned_ring_bytes, 0);
    assert!(
        derive(no_ring, ReactorChoice::IoUring)
            .unwrap_err()
            .contains("RLIMIT_MEMLOCK")
    );

    for (host, reason) in [
        (
            HostEnvelope {
                thread_limit: Some(9),
                ..unbounded
            },
            "pids.max/RLIMIT_NPROC",
        ),
        (
            HostEnvelope {
                memory_limit: Some(128 * KIB as u64),
                ..unbounded
            },
            "memory.max/RLIMIT_DATA",
        ),
        (
            HostEnvelope {
                address_space_limit: Some(MIB as u64),
                ..unbounded
            },
            "RLIMIT_AS",
        ),
    ] {
        assert!(
            derive(host, ReactorChoice::Auto)
                .unwrap_err()
                .contains(reason)
        );
    }

    let outcome = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "units::plan::tests::refuse_tight_nproc",
            "--ignored",
        ])
        .env_remove("HIRSEL_NETWORK_SETTINGS")
        .output()
        .unwrap();
    assert_eq!(
        outcome.status.code(),
        Some(i32::from(hirsel_rt_kernel::process::NOT_STARTED)),
        "{outcome:?}"
    );
    assert!(String::from_utf8_lossy(&outcome.stderr).contains("pids.max/RLIMIT_NPROC"));
}

#[test]
#[ignore = "runs with a private process limit under plan_derivation_and_envelope_refusal"]
fn refuse_tight_nproc() {
    // SAFETY: setrlimit reads the initialized pair. This is a subprocess.
    let limit = libc::rlimit {
        rlim_cur: 16,
        rlim_max: 16,
    };
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &limit) }, 0);
    // Startup must refuse the thread budget before the root runs.
    std::process::exit(i32::from(hirsel_rt_kernel::units::launch(
        1,
        16,
        64 * MIB as u64,
        2,
        &|| panic!("a root ran under an impossible startup envelope"),
    )));
}

const DERIVED_CPUS: &str = "HIRSEL_TEST_DERIVED_CPUS";
const DERIVED_LANES: &str = "HIRSEL_TEST_DERIVED_LANES";

/// Derived count follows the CPUs the process may use (CONC-15):
/// a child confined to `c` CPUs with `p` pinned lanes starts `max(1, c - p)`
/// workers and reports that count in its pool receipt.
#[test]
fn derived_count_follows_allowed_cpus() {
    assert_eq!(hirsel_rt_kernel::units::resolve_workers(8, 0), 8);
    assert_eq!(hirsel_rt_kernel::units::resolve_workers(8, 3), 8);
    use hirsel_rt_kernel::host::sys::{AFFINITY, allowed_cpu_count};
    let available = allowed_cpu_count();
    assert!(available >= 1);
    let cases: &[(usize, usize)] = if AFFINITY {
        &[(1, 0), (4, 0), (4, 1), (1, 1)]
    } else {
        &[(available, 0), (available, 1), (available, available)]
    };
    for &(cpus, lanes) in cases {
        if AFFINITY && cpus > available {
            continue;
        }
        let expected = cpus.saturating_sub(lanes).max(1);
        let outcome = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "units::plan::tests::derived_count_child",
                "--ignored",
                "--nocapture",
            ])
            .env(DERIVED_CPUS, cpus.to_string())
            .env(DERIVED_LANES, lanes.to_string())
            .env("HIRSEL_XSTATS", "1")
            .env_remove("HIRSEL_NETWORK_SETTINGS")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&outcome.stderr);
        assert!(
            outcome.status.success(),
            "({cpus}, {lanes}): {:?}\n{stderr}",
            outcome.status
        );
        let receipt = format!("untied-stats workers={expected} ");
        assert!(
            stderr.lines().any(|line| line.starts_with(&receipt)),
            "({cpus}, {lanes}) expected `{receipt}` in:\n{stderr}"
        );
    }
}

#[test]
#[ignore = "runs confined to a CPU subset under derived_count_follows_allowed_cpus"]
fn derived_count_child() {
    let cpus: usize = std::env::var(DERIVED_CPUS).unwrap().parse().unwrap();
    let lanes: usize = std::env::var(DERIVED_LANES).unwrap().parse().unwrap();
    hirsel_rt_kernel::host::sys::confine_to_cpus(cpus);
    let workers = hirsel_rt_kernel::units::resolve_workers(0, lanes);
    let status = hirsel_rt_kernel::units::launch(1, workers, 64 * MIB as u64, 2, &|| 0);
    assert_eq!(status, 0);
}
