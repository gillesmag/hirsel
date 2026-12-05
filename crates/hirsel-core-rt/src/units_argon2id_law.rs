use super::*;
use hirsel_rt_host::argon2id::hirsel_core_argon2id;
use hirsel_rt_kernel::{
    Context, context,
    provider::Buffer,
    run_stop::{EndReason, Execution, current_execution},
    tasks,
    unit::{UnitKey, current_key, ledger::charge::Held, wake_key},
    units::{launch::launch_executions, off_slot_charged, pool},
};
use std::sync::{Condvar, Mutex, OnceLock};

static CASE: OnceLock<String> = OnceLock::new();
const ROOT_LIMIT: u64 = 1 << 20;
const WORKING: u64 = 256 << 10;
const EXPECTED: &str = "6d093c501fd5999645e0ea3bf620d7b8be7fd2db59c20d9fff9539da2bf57037";

#[test]
fn raw_argon2id_pool_admission_and_cancellation() {
    for case in [
        "normal",
        "both-full",
        "stackful-full",
        "helpers-full",
        "cancel-before",
        "cancel-queued",
        "cancel-running",
    ] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "units::host_calls::tests::argon2id_law::run_raw_argon2id_pool_case",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD, case)
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{case}: {output:?}"
        );
    }
}

#[test]
#[ignore = "invoked by the raw Argon2id pool law in a fresh process"]
fn run_raw_argon2id_pool_case() {
    let case = std::env::var(CHILD).unwrap();
    CASE.set(case.clone()).unwrap();
    let units = match case.as_str() {
        "cancel-queued" => 3,
        "cancel-running" => 2,
        _ => 1,
    };
    let mut plan = UntiedPlan::derive(
        units,
        1,
        64 << 20,
        HostEnvelope::UNLIMITED,
        ReactorChoice::Readiness(hirsel_core_net::Fallback::Planned),
    )
    .unwrap();
    plan.max_host_threads = 1;
    plan.reserved_system_threads = 0;
    plan.host_thread_capacity = usize::from(!matches!(case.as_str(), "both-full" | "helpers-full"));
    if matches!(case.as_str(), "both-full" | "stackful-full") {
        plan.stackful_units = 1;
    }
    let pollers = hirsel_core_net::slot_readiness_pollers(1, here).unwrap();
    let hash: &'static Execution = Box::leak(Box::new(Execution::for_units(&run_raw)));
    let blocker = Execution::for_units(&block_bounded_lane);
    let controller = Execution::for_units(&cancel_queued_hash);
    let running: &'static Execution = Box::leak(Box::new(Execution::for_units(&run_started_call)));
    let running_controller = Execution::for_units(&cancel_started_call);
    match case.as_str() {
        "cancel-queued" => {
            TARGET.set(hash).ok().unwrap();
            launch_executions(plan, pollers, &[hash, &blocker, &controller], 0).unwrap();
        }
        "cancel-running" => {
            TARGET.set(running).ok().unwrap();
            launch_executions(plan, pollers, &[running, &running_controller], 0).unwrap();
        }
        _ => launch_executions(plan, pollers, &[hash], 0).unwrap(),
    }
    assert_eq!(RETURNED.load(Ordering::Acquire), 1);
}

static TARGET: OnceLock<&Execution> = OnceLock::new();
static STARTED: AtomicUsize = AtomicUsize::new(0);
static RAW_ENTERED: AtomicUsize = AtomicUsize::new(0);
static RAW_UNIT: OnceLock<UnitKey> = OnceLock::new();
static RETURNED: AtomicUsize = AtomicUsize::new(0);
static RELEASE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

fn hold_helper() {
    STARTED.store(1, Ordering::Release);
    if let Some(&key) = RAW_UNIT.get() {
        wake_key(key);
    }
    let lock = RELEASE.0.lock().unwrap();
    drop(RELEASE.1.wait_while(lock, |released| !*released).unwrap());
}

fn release_helper() {
    *RELEASE.0.lock().unwrap() = true;
    RELEASE.1.notify_one();
}

fn block_bounded_lane() -> u8 {
    until(|| RAW_ENTERED.load(Ordering::Acquire) == 1);
    off_slot(HostCall::Bounded, hold_helper);
    0
}

fn cancel_queued_hash() -> u8 {
    until(|| {
        STARTED.load(Ordering::Acquire) == 1 && pool().helpers.state.lock().unwrap().queued() == 1
    });
    assert!(TARGET.get().unwrap().request_host_stop());
    until(|| RETURNED.load(Ordering::Acquire) == 1);
    assert_eq!(pool().helpers.state.lock().unwrap().queued(), 0);
    release_helper();
    0
}

fn cancel_started_call() -> u8 {
    until(|| STARTED.load(Ordering::Acquire) == 1);
    assert!(TARGET.get().unwrap().request_host_stop());
    assert_eq!(RETURNED.load(Ordering::Acquire), 0);
    release_helper();
    0
}

fn run_started_call() -> u8 {
    let context = context::new(ROOT_LIMIT);
    let charge = Held::admit(&context, WORKING).unwrap();
    let mut completed = false;
    assert_eq!(
        off_slot_charged(charge, || {
            hold_helper();
            completed = true;
        }),
        Ok(None)
    );
    assert!(completed);
    assert_eq!(context.available(), ROOT_LIMIT);
    RETURNED.store(1, Ordering::Release);
    0
}

fn run_raw() -> u8 {
    let case = CASE.get().unwrap().as_str();
    let mut context = context::new(ROOT_LIMIT);
    let mut data = [0x73; 33];
    let mut output = Buffer {
        data: data.as_mut_ptr(),
        len: 1,
        capacity: data.len(),
    };
    let mut carrier = &raw mut output;
    // SAFETY: the live root pins the output descriptor and its spare bytes.
    let ended = unsafe {
        tasks::run_root_contained(
            &mut context,
            raw_body,
            (&raw mut carrier).cast(),
            std::ptr::null_mut(),
            size_of::<*mut Buffer>(),
            0,
            Default::default(),
        )
    };
    assert_eq!(RAW_ENTERED.load(Ordering::Acquire), 1);
    if matches!(case, "both-full" | "stackful-full") {
        pool().memory.release_stackful();
    }
    if case == "normal" {
        assert_eq!(ended, Ok(0));
        assert!(pool().helpers.state.lock().unwrap().lanes[0].live > 0);
        assert_eq!(output.len, 33);
        assert_eq!(data[0], 0x73);
        assert_eq!(hirsel_core_ids::hex::encode(&data[1..]), EXPECTED);
    } else {
        match case {
            "both-full" | "stackful-full" => assert!(
                matches!(ended, Err(EndReason::RunStop(stop)) if stop.name() == "StackfulUnits")
            ),
            "helpers-full" => assert!(
                matches!(ended, Err(EndReason::RunStop(stop)) if stop.name() == "HostThreads")
            ),
            _ => assert_eq!(ended, Err(EndReason::HostStop)),
        }
        assert_eq!(output.len, 1);
        assert_eq!(data, [0x73; 33]);
    }
    assert_eq!(context.available(), ROOT_LIMIT);
    RETURNED.store(1, Ordering::Release);
    0
}

unsafe extern "C" fn raw_body(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    let case = CASE.get().unwrap().as_str();
    if case == "cancel-queued" {
        RAW_UNIT.set(current_key()).unwrap();
    }
    RAW_ENTERED.store(1, Ordering::Release);
    if matches!(case, "both-full" | "stackful-full") {
        // Root-stack setup can park. Occupy the sole seat after that setup
        // so the raw operation itself must attempt a new admission.
        if running().unwrap().active_turn().stackful.replace(false) {
            pool().memory.release_stackful();
        }
        assert!(pool().memory.admit_stackful(false));
    }
    if case == "cancel-before" {
        assert!(current_execution().unwrap().request_host_stop());
    }
    if case == "cancel-queued" {
        let started = || STARTED.load(Ordering::Acquire) == 1;
        while !started() {
            // SAFETY: this is the only guest in its Unit. The helper wakes
            // this Unit after publishing STARTED.
            assert!(unsafe { tasks::park_unit_alone(tasks::current_task(), false, started) });
        }
    }
    let password = b"password";
    let salt = b"somesalt";
    // SAFETY: the root's carrier and its spare bytes are live and exclusive.
    let output = unsafe { input.cast::<*mut Buffer>().read() };
    unsafe {
        hirsel_core_argon2id(
            context,
            password.as_ptr(),
            password.len() as u64,
            salt.as_ptr(),
            salt.len() as u64,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            256,
            2,
            2,
            32,
            output,
            0,
        );
    }
    // A successful hash is the only case in which its caller resumes.
    assert_eq!(CASE.get().unwrap(), "normal");
    assert_eq!(unsafe { (*output).len }, 33);
    0
}
