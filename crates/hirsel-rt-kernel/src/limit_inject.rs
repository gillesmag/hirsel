#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::funding::AdmissionSite;
#[cfg(feature = "testing")]
#[expect(clippy::expect_used, reason = "a fixture runs in a task")]
fn running_context() -> &'static crate::Context {
    let context = crate::tasks::current_context();
    // SAFETY: the fixture calls each entry synchronously on the active task.
    unsafe { context.as_ref() }.expect("admission sweep requires a running task")
}

#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
extern "C" fn hirsel_core_test_sweep_begin(ordinal: u64, persistent: u64) -> u64 {
    let context = running_context();
    unsafe { context.current.payer() }.sweep_begin(ordinal, persistent != 0);
    context.available()
}

#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
extern "C" fn hirsel_core_test_sweep_end() -> u64 {
    unsafe { running_context().current.payer() }.sweep_end()
}

#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
extern "C" fn hirsel_core_test_sweep_room() -> u64 {
    running_context().available()
}

/// Count one emitted admission and consult the deterministic test injector.
/// This does not debit storage; the emitted path performs the usual balance test.
/// # Safety
/// Context is the current task and its local payer is exclusively borrowed.
#[cfg(any(feature = "testing", feature = "charge-observation"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_inline_admission(
    context: *const crate::Context,
    charge: u64,
    site: u64,
    emit_refusal: bool,
) -> bool {
    // SAFETY: the test object runs under the same task/payer discipline as alloc.
    let context = unsafe { &*context };
    let available = context.available();
    let injected = unsafe { context.current.payer() }.injected(
        AdmissionSite::Inline(site),
        Some(charge),
        available,
    );
    if injected && emit_refusal {
        let _ = crate::tasks::capacity_refused(charge, available);
    }
    injected
}

/// LLVM's probe returns whether the inline admission may proceed.
/// # Safety
/// Context is the running task's, borrowed for the probe.
#[cfg(any(feature = "charge-observation", feature = "testing"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_probe_admission(
    context: *const crate::Context,
    charge: u64,
) -> bool {
    // SAFETY: forwarded caller contract. The emitted code performs the debit.
    !unsafe { hirsel_core_test_inline_admission(context, charge, 0, true) }
}
