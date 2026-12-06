//! Scheduler operations installed before a virtual cell is published.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::provider::{Provider, Request, Wait};
use std::sync::OnceLock;

/// Which waits a quiescence answers.
#[derive(Clone, Copy)]
pub enum Scope {
    /// Those of one run, by its tag.
    Run(usize),
    /// The one wait of an operation with no scheduler.
    Token(u64),
}

impl Scope {
    pub fn has(self, token: u64, run: usize) -> bool {
        match self {
            Scope::Run(r) => r == run,
            Scope::Token(t) => t == token,
        }
    }
}

pub struct SchedulerHooks {
    pub wait: unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Wait,
    pub quiesce: fn(Scope) -> bool,
    pub withdraw_limit: fn(usize) -> bool,
    pub rekey_limit: fn(usize, usize),
}

// An ordinary provider run has no cell callbacks. The first cell installs the
// hooks before publishing its provider, so a native program that constructs no
// cell does not link their wait, quiescence or cleanup paths through startup.
static SCHEDULER_HOOKS: OnceLock<SchedulerHooks> = OnceLock::new();

/// Whether any virtual cell has installed quiescence hooks in this process.
pub fn installed() -> bool {
    SCHEDULER_HOOKS.get().is_some()
}

/// Whether `provider` is a cell's. Its waits are the program's to ready, so the
/// scheduler does not count them as host work still to come (FAIL-15).
pub fn owns(provider: &Provider) -> bool {
    SCHEDULER_HOOKS
        .get()
        .is_some_and(|hooks| std::ptr::fn_addr_eq(provider.wait, hooks.wait))
}

/// The scheduler finds `scope` quiescent (FAIL-15): wake its `clock.idle`
/// waits. Returns whether it readied one; if not, the run stops with Deadlock.
pub fn quiesce(scope: Scope) -> bool {
    SCHEDULER_HOOKS
        .get()
        .is_some_and(|hooks| (hooks.quiesce)(scope))
}

/// The first cell installs limit withdrawal before publishing its designation.
pub fn withdraw_limit(payer_address: usize) -> bool {
    SCHEDULER_HOOKS
        .get()
        .is_some_and(|hooks| (hooks.withdraw_limit)(payer_address))
}

/// A union made the record at `winner` the record of the limit whose record
/// was at `loser`: that limit's cells are withdrawn under the winner.
pub fn rekey_limit(loser: usize, winner: usize) {
    if let Some(hooks) = SCHEDULER_HOOKS.get() {
        (hooks.rekey_limit)(loser, winner);
    }
}

/// # Safety
/// The wait callback identifies only providers using the cell owner's state layout.
/// Registration must precede publication of any such provider.
pub unsafe fn install(hooks: SchedulerHooks) {
    SCHEDULER_HOOKS.get_or_init(|| hooks);
}

/// Per-run state published by a virtual cell. The owner keeps its table pinned
/// until every unit has released its designations.
pub trait CellState: std::any::Any + Send + Sync {
    fn forget(&mut self);
}
