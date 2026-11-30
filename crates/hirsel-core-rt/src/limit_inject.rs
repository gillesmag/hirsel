use crate::host_file;
use hirsel_rt_kernel::funding::AdmissionSite;
#[cfg(feature = "testing")]
fn running_context() -> &'static hirsel_rt_kernel::Context {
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

#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
extern "C" fn hirsel_core_test_sweep_handles() -> u64 {
    // SAFETY: the fixture owns the active Unit's turn and registry slot.
    let files = unsafe { running_context().host_files.existing() };
    unsafe { host_file::Files::from_handle(files).as_ref() }
        .map_or(0, |files| files.registry.owned_count() as u64)
}

/// Count one emitted admission and consult the deterministic test injector.
/// This does not debit storage; the emitted path performs the usual balance test.
/// # Safety
/// Context is the current task and its local payer is exclusively borrowed.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_inline_admission(
    context: *const hirsel_rt_kernel::Context,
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
