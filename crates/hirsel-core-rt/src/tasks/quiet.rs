use super::{Readies, Scheduler};
use crate::host_input::{Decision, RunView};
use std::sync::Arc;

/// The running task's run view, if a task runs.
pub(crate) fn current_run_view() -> Option<Arc<RunView>> {
    let mut task = super::CURRENT.get();
    if task.is_null() {
        task = super::CALLBACK_TASK.get();
    }
    // SAFETY: a running task pins its run.
    unsafe { task.as_ref().and_then(|t| (&(*t.run).readies).run.clone()) }
}

impl Readies {
    /// A scheduler's waiter in `view`, whose activity its `Member` counts:
    /// the helper's, or one its root run holds.
    pub(super) fn in_run(view: Arc<RunView>) -> Arc<Self> {
        let mut readies = Self::for_unit(crate::units::current());
        Arc::get_mut(&mut readies).expect("new waiter").run = Some(view);
        readies
    }

    /// After a ready is published: a quiet member is active again.
    #[inline]
    pub(super) fn wake_member(&self) {
        if let Some(view) = &self.run {
            self.quiet.wake(view);
        }
    }
}

impl Scheduler {
    pub(super) fn quiet(&self) -> Decision {
        let readies = &self.readies;
        match &readies.run {
            Some(view) => readies
                .quiet
                .decide(view, self.lang_waits(), &readies.posted),
            None => Decision::Park,
        }
    }

    /// Leaving idle: this unit is active again.
    pub(super) fn active(&self) {
        if let Some(view) = &self.readies.run {
            self.readies.quiet.unquiet(view);
        }
    }

    /// A task waits on a connection: such a wait is never a deadlock. On
    /// replay, not while the unit's next frame is a take its pump makes.
    pub(super) fn lang_waits(&self) -> bool {
        // SAFETY: the run pins its unit.
        unsafe { self.lang.as_ref() }.is_some_and(|u| u.waits > 0 && !u.take_due())
    }
}
