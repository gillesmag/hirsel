use crate::process::hirsel_core_run;
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_host::{
    abi_host::{hirsel_core_host_op, hirsel_core_host_sleep_until},
    os::OsProvider,
    provider::MONO_NS,
};
use hirsel_rt_kernel::Joined;
use hirsel_rt_kernel::{
    Context,
    entry::Grant,
    host::envelope::HostEnvelope,
    process::{Config, MainResult},
    units::{
        here,
        launch::launch_planned,
        plan::{ReactorChoice, UntiedPlan},
    },
};
use std::{
    fs::File,
    ptr,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

/// Spec bound (docs/spec/core.md): live deadline wakeup median overshoot on an
/// idle host is well below 1 ms (500 µs = 10× Linux's default 50 µs timer slack).
const SUBMS_SPEC_MEDIAN_BOUND_NS: u64 = 500_000;

struct SubmsState {
    with_poller: bool,
    step_ns: u64,
    rounds: usize,
    observed: Vec<u64>,
}

unsafe extern "C" fn diagnostic(_: *mut u8, _: *const u8, _: usize) {}

unsafe extern "C" fn entry(ctx: *mut Context, cfg: *const Config, _: *mut MainResult) -> u8 {
    // SAFETY: `hirsel_core_run` pins `cfg` and its `SubmsState` for the run.
    unsafe {
        let state = &mut *(*cfg).state.cast::<SubmsState>();
        if state.with_poller {
            let files = (*ctx).host_files.open();
            let poller = (*files).poller().unwrap();
            hirsel_rt_kernel::tasks::attach_net(files, poller);
        }
        for _ in 0..state.rounds {
            let before = hirsel_core_host_op(ctx, MONO_NS, 1, ptr::null_mut(), 0, 129);
            let deadline = before.value.saturating_add(state.step_ns);
            let out = hirsel_core_host_sleep_until(ctx, 1, deadline, 130);
            assert_eq!(out.status, 0);
            let after = hirsel_core_host_op(ctx, MONO_NS, 1, ptr::null_mut(), 0, 131);
            assert!(
                after.value >= deadline,
                "sleep_until returned early: {} < {deadline}",
                after.value
            );
            state.observed.push(after.value - deadline);
        }
        0
    }
}

fn run_subms(with_poller: bool, step_ns: u64, rounds: usize) -> Vec<u64> {
    let stdout: std::os::fd::OwnedFd = File::open("/dev/null").unwrap().into();
    let stderr: std::os::fd::OwnedFd = File::open("/dev/null").unwrap().into();
    let mut os = Box::new(OsProvider::new(stdout, stderr));
    let provider = os.provider();
    let mut state = Box::new(SubmsState {
        with_poller,
        step_ns,
        rounds,
        observed: Vec::with_capacity(rounds),
    });
    let grants = [Grant {
        kind: GrantKind::Clock as u8,
        provider: &provider,
        handle: 0,
        terminal: false,
    }];
    let config = Config {
        launch: ptr::null(),
        describe_output: None,
        root_limit: 4096,
        args: ptr::null(),
        args_len: 0,
        grants: ptr::null(),
        grants_len: 0,
        provider: &provider,
        state: (&mut *state as *mut SubmsState).cast(),
        diagnostic,
        describe: None,
        scheduler: Default::default(),
        stop_fd: 0,
        capabilities: grants.as_ptr(),
        capabilities_len: grants.len(),
        close_grants: None,
    };
    // SAFETY: `os`, `provider`, `grants`, and `state` outlive the synchronous run.
    let status = unsafe { hirsel_core_run(&config, entry) };
    assert_eq!(status, 0);
    drop(os);
    state.observed
}

fn check_subms_errors(label: &str, mut errors: Vec<u64>) {
    assert!(!errors.is_empty(), "{label}: no samples");
    errors.sort_unstable();
    let median = errors[errors.len() / 2];
    assert!(
        median < SUBMS_SPEC_MEDIAN_BOUND_NS,
        "{label}: median wake overshoot {median} ns >= {SUBMS_SPEC_MEDIAN_BOUND_NS} ns (samples: {errors:?})"
    );
}

fn assert_child_passes(name: &str) {
    let output = hirsel_test_platform::process::command()
        .args([
            "--ignored",
            "--exact",
            name,
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{name}: {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn live_sleep_until_subms_law() {
    assert_child_passes("sleep_subms_tests::live_sleep_until_subms_poller_child");
    assert_child_passes("sleep_subms_tests::live_sleep_until_subms_park_child");
    assert_child_passes("sleep_subms_tests::live_sleep_until_subms_untied_readiness_child");
    assert_child_passes("sleep_subms_tests::live_idle_without_deadlines_does_not_wake_child");
}

#[test]
#[ignore = "sub-ms deadline sleep law with attached poller, invoked by parent"]
fn live_sleep_until_subms_poller_child() {
    crate::openat2_required::require();
    check_subms_errors("tied+poller", run_subms(true, 200_000, 32));
}

#[test]
#[ignore = "sub-ms deadline sleep law without poller, invoked by parent"]
fn live_sleep_until_subms_park_child() {
    crate::openat2_required::require();
    check_subms_errors("tied+park", run_subms(false, 200_000, 32));
}

#[test]
#[ignore = "sub-ms deadline sleep law on untied readiness pool, invoked by parent"]
fn live_sleep_until_subms_untied_readiness_child() {
    crate::openat2_required::require();
    let plan = UntiedPlan::derive(
        1,
        1,
        64 << 20,
        HostEnvelope::UNLIMITED,
        ReactorChoice::Readiness(hirsel_rt_reactor::Fallback::Planned),
    )
    .unwrap();
    let pollers = hirsel_rt_reactor::slot_readiness_pollers(1, here).unwrap();
    let status = launch_planned(
        plan,
        pollers,
        &|| {
            check_subms_errors("untied+readiness", run_subms(true, 200_000, 32));
            0
        },
        0,
    )
    .unwrap();
    assert_eq!(status, 0);
}

#[test]
#[ignore = "idle runtime with no deadlines must not wake, invoked by parent"]
fn live_idle_without_deadlines_does_not_wake_child() {
    // SAFETY: single-threaded child before any reactor or xstats initialization.
    unsafe { std::env::set_var("HIRSEL_XSTATS", "1") };
    assert!(hirsel_rt_reactor::xstats_enabled());
    let mut sockets = hirsel_rt_reactor::Sockets::default();
    let poller = sockets.poller().unwrap();
    let wake_poller = poller.clone();
    let before = hirsel_rt_reactor::EPOLL_WAITS.load(Ordering::Relaxed);
    let waker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        wake_poller.wake();
    });
    let started = Instant::now();
    // Wait with no deadline; should block once until the thread wakes it at 60 ms.
    let mut count = 0usize;
    while started.elapsed() < Duration::from_millis(45) {
        let _ = poller.poll(None).unwrap();
        count += 1;
        if count > 10 {
            break;
        }
    }
    waker.joined();
    let after = hirsel_rt_reactor::EPOLL_WAITS.load(Ordering::Relaxed);
    assert!(
        started.elapsed() >= Duration::from_millis(45),
        "idle wait returned early without a deadline: {:?}",
        started.elapsed()
    );
    assert!(
        after - before <= 2,
        "idle runtime woke {} times without a deadline",
        after - before
    );
}
