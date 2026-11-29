//! Scheduler operations installed before a virtual cell is published.
use super::*;

struct SchedulerHooks {
    wait: unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Wait,
    quiesce: fn(Scope) -> bool,
    forget: fn(&mut Cells),
    withdraw_limit: fn(crate::limit::Payer) -> bool,
    drop_cells: fn(&mut Cells),
}

// An ordinary provider run has no cell callbacks. The first cell installs the
// hooks before publishing its provider, so a native program that constructs no
// cell does not link their wait, quiescence or cleanup paths through startup.
static SCHEDULER_HOOKS: OnceLock<SchedulerHooks> = OnceLock::new();

/// Whether `provider` is a cell's. Its waits are the program's to ready, so the
/// scheduler does not count them as host work still to come (FAIL-15).
pub(crate) fn owns(provider: &Provider) -> bool {
    SCHEDULER_HOOKS
        .get()
        .is_some_and(|hooks| std::ptr::fn_addr_eq(provider.wait, hooks.wait))
}

pub(super) fn install_hooks() {
    SCHEDULER_HOOKS.get_or_init(|| SchedulerHooks {
        wait: PROVIDER.wait,
        quiesce: quiet::wake_quiescent,
        forget: cells::forget_cells,
        withdraw_limit: cells::withdraw_limit,
        drop_cells: cells::drop_cells,
    });
}

/// The scheduler finds `scope` quiescent (FAIL-15): wake its `clock.idle`
/// waits. Returns whether it readied one; if not, the run stops with Deadlock.
pub(crate) fn quiesce(scope: Scope) -> bool {
    SCHEDULER_HOOKS
        .get()
        .is_some_and(|hooks| (hooks.quiesce)(scope))
}

/// The first cell installs limit withdrawal before publishing its designation.
pub(crate) fn withdraw_limit(payer: crate::limit::Payer) -> bool {
    SCHEDULER_HOOKS
        .get()
        .is_some_and(|hooks| (hooks.withdraw_limit)(payer))
}

/// Run teardown: forget the run's idle waits, free its cells and refund
/// their charges.
pub(crate) fn forget(cells: &mut Cells) {
    if let Some(hooks) = SCHEDULER_HOOKS.get() {
        (hooks.forget)(cells);
    }
}

pub(super) fn drop_cells(cells: &mut Cells) {
    if let Some(hooks) = SCHEDULER_HOOKS.get() {
        (hooks.drop_cells)(cells);
    }
}
