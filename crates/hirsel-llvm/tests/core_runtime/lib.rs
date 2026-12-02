//! C executable fixtures inspect the real runtime, with no shadow implementation.
// The kernel reaches its providers through hooks the runtime crate defines,
// so the archive must carry the runtime even though no fixture names it.
use hirsel_core_rt as _;

/// # Safety
/// Context is live and borrowed for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_available(
    context: *const hirsel_rt_kernel::Context,
) -> u64 {
    // SAFETY: native fixture passes its live task context.
    unsafe { (&*context).available() }
}

/// Read the completed fixture's allowance after retiring its root's virtual cells.
/// # Safety
/// The fixture owns this root context and all of its guest tasks have finished.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_run_available(
    context: *const hirsel_rt_kernel::Context,
) -> u64 {
    // SAFETY: the fixture owns the context and pins its funding record.
    let context = unsafe { &*context };
    // SAFETY: the preceding borrow pins the payer through withdrawal.
    let payer = unsafe { context.current.payer() };
    hirsel_rt_kernel::cell::withdraw_limit(payer.address());
    context.current.drain();
    context.available()
}
// Keep the actual native runtime entry points in this staticlib.
#[used]
static CONTEXT: extern "C" fn(u64) -> *mut hirsel_rt_kernel::Context =
    hirsel_rt_kernel::abi::hirsel_core_context_new;

#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_test_context_new(bytes: u64) -> *mut hirsel_rt_kernel::Context {
    let mut context = hirsel_rt_kernel::context::new(288);
    hirsel_rt_kernel::causes::task_start(&mut context).expect("fixture startup allowance");
    // Keep the payer domain registered by task_start while exposing the
    // requested fixture allowance, including u64::MAX rows.
    context.set_test_available(bytes);
    Box::into_raw(Box::new(context))
}

#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_test_context_new_map_vectors(
    bytes: u64,
) -> *mut hirsel_rt_kernel::Context {
    let context = hirsel_core_test_context_new(bytes);
    // SAFETY: the new context belongs to this test caller until it is returned.
    unsafe { hirsel_core_test_set_map_vectors_key(context) };
    context
}

/// # Safety
/// Context is live and exclusively borrowed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_set_map_vectors_key(
    context: *mut hirsel_rt_kernel::Context,
) {
    // SAFETY: fixture passes its exclusive context.
    unsafe { (*context).set_test_map_key(&std::array::from_fn(|i| i as u8)) };
}
/// # Safety
/// Context is live and exclusively borrowed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_inject(
    context: *mut hirsel_rt_kernel::Context,
    n: usize,
    later: bool,
) {
    // SAFETY: fixture exclusively owns its live context.
    unsafe { (&mut *context).inject_admission(n, later) }
}
/// # Safety
/// Context is live and borrowed for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_attempts(
    context: *const hirsel_rt_kernel::Context,
) -> usize {
    // SAFETY: fixture exclusively owns its live context.
    unsafe { (&*context).admission_attempts() }
}

/// Advance the real test injector once, restoring the empty reservation before
/// emitted admission mutates the balances itself.
/// # Safety
/// The fixture exclusively borrows its live context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_probe_admission(
    context: *mut hirsel_rt_kernel::Context,
    charge: u64,
) -> bool {
    // SAFETY: fixture owns this live context for the duration of the call.
    let context = unsafe { &mut *context };
    if context.limit_enter(charge).is_err() {
        return false;
    }
    context.limit_exit();
    true
}

/// Launch a generated fixture that spawns language units on the real worker pool.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_test_launch_units(run: extern "C" fn() -> i32) -> i32 {
    hirsel_rt_kernel::units::launch(1, 2, 0, 2, &|| {
        u8::try_from(run()).expect("fixture exit status")
    })
    .into()
}

/// Execute native fixtures on the real cooperative root and child stacks.
/// # Safety
/// The context, body, argument and result storage stay pinned through completion.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_run(
    context: *mut hirsel_rt_kernel::Context,
    body: hirsel_rt_kernel::tasks::layout::Body,
    input: *mut u8,
    output: *mut u8,
    input_bytes: usize,
    output_bytes: usize,
) -> u8 {
    // SAFETY: the fixture supplies the exact initialized input/result carriers.
    unsafe {
        hirsel_rt_kernel::tasks::run_root(
            context,
            body,
            input,
            output,
            input_bytes,
            output_bytes,
            Default::default(),
        )
    }
}

/// Execute a fixture with an explicit event recorder on the cooperative root.
/// # Safety
/// All operands and provider callback state stay pinned through completion;
/// callbacks neither suspend nor re-enter the runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_run_events(
    context: *mut hirsel_rt_kernel::Context,
    body: hirsel_rt_kernel::tasks::layout::Body,
    input: *mut u8,
    output: *mut u8,
    input_bytes: usize,
    output_bytes: usize,
    provider: hirsel_rt_kernel::tasks::SchedulerProvider,
) -> u8 {
    // SAFETY: the caller supplies initialized carriers and a bounded recorder.
    unsafe {
        hirsel_rt_kernel::tasks::run_root(
            context,
            body,
            input,
            output,
            input_bytes,
            output_bytes,
            provider,
        )
    }
}

/// Set a process fixture's allowance after real task startup, preserving the
/// payer domain and its owner inbox.
/// # Safety
/// Context is live and exclusively owned by the fixture entry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_reset_limit(
    context: *mut hirsel_rt_kernel::Context,
    bytes: u64,
) {
    // SAFETY: the process entry exclusively borrows this live context.
    unsafe {
        let context = &mut *context;
        context.set_test_available(bytes);
        // Admission indices in the sample exclude process startup. Index zero
        // never fires, and an injected case replaces it before its first admit.
        context.inject_admission(0, false);
    }
}

/// # Safety
/// Context is this fixture's empty root, exclusively owned by the worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_observe_begin(
    context: *const hirsel_rt_kernel::Context,
) -> *mut hirsel_rt_kernel::peak::Run {
    // SAFETY: fixture pins its root for the whole observation.
    Box::into_raw(Box::new(hirsel_rt_kernel::peak::Run::start_test_interval(
        unsafe { &*context },
    )))
}
/// # Safety
/// Observation is the live unique result of test_observe_begin on this worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_observe_end(
    observation: *mut hirsel_rt_kernel::peak::Run,
) -> u64 {
    // SAFETY: fixture ends and consumes exactly its own guard.
    drop(unsafe { Box::from_raw(observation) });
    hirsel_rt_kernel::abi::hirsel_core_peak_charge()
}

/// # Safety
/// A fixture transfers a fresh owned fd while executing inside the run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_socket_adopt(
    context: *mut hirsel_rt_kernel::Context,
    fd: i32,
) -> u64 {
    use std::os::fd::FromRawFd;
    unsafe { (*context).adopt_fixture_socket(std::os::fd::OwnedFd::from_raw_fd(fd)) }
}
