use super::Scheduler;
use hirsel_rt_kernel::readiness::quiescence::{Decision, RunView};
use std::sync::Arc;

/// The running task's run view, if a task runs.
pub(crate) fn current_run_view() -> Option<Arc<RunView>> {
    let mut task = crate::tasks::current_task();
    if task.is_null() {
        task = super::CALLBACK_TASK.get();
    }
    // SAFETY: a running task pins its run.
    unsafe { task.as_ref().and_then(|t| (&(*t.run).readies).run.clone()) }
}

pub(crate) fn current_member() -> hirsel_rt_kernel::readiness::quiescence::Member {
    hirsel_rt_kernel::readiness::quiescence::Member::of(
        current_run_view()
            .unwrap_or_else(|| hirsel_rt_kernel::run_stop::stop_static(b"UnitOutsideTask")),
    )
}
pub(crate) fn run_tag() -> usize {
    current_run_view().map_or(0, |view| view.tag())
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
