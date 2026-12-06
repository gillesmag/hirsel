//! A failed task whose handle is dropped unjoined writes its causes to the
//! run's stop log, one line naming its spawn site, as Rust and Tokio print a
//! panic nobody joins. The drop is the program's own discard, so the run goes
//! on; a failure that the drop's own cancel caused stays quiet. A replay
//! re-runs the drop but the line was the recorded run's: its stderr carries
//! only the replay's verdict.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::JOIN;
use super::{State, Task, TaskHandle, before_commit, event, hirsel_core_cancel, park, retire};
#[cfg(feature = "prof")]
use crate::prof::Reason;
use crate::{Context, cause::CANCELLED, cause_data::CauseData, causes::Causes, process::Config};

unsafe extern "Rust" {
    /// Formats the whole line, newline included, against the run's sources. The
    /// host runtime defines it because it owns source binding; only an image that
    /// drops a task handle links it.
    /// # Safety
    /// `run` and `site_owner` are the dropping task's; every cell pins its owner.
    #[link_name = "hirsel_rt_tasks_format_dropped"]
    unsafe fn format(
        run: *const Config,
        site_owner: *const CauseData,
        spawn_site: u64,
        causes: &Causes,
    ) -> String;
}

/// # Safety
/// `context` is the dropping task's; `causes` is the ended child's chain.
#[cold]
unsafe fn report(context: *mut Context, spawn_site: u64, causes: &Causes) {
    if causes
        .iter()
        .next()
        .is_none_or(|cause| cause.kind() == CANCELLED)
    {
        return;
    }
    #[cfg(feature = "record")]
    {
        let dropper = super::current_task();
        // SAFETY: CURRENT pins the dropping task through its cleanup.
        if !dropper.is_null() && unsafe { (*dropper).running.replay } {
            return;
        }
    }
    // SAFETY: the dropper's run and site owner are live through its cleanup.
    let line = unsafe { format((*context).run, (*context).site_owner, spawn_site, causes) };
    crate::process::diagnostic(crate::process::stop_fd(), line.as_bytes());
}
/// Cancel the task and wait for it to end, under shielding; its result (if it
/// succeeded) is then this cleanup's alone.
unsafe fn abandon_begin(
    context: *mut Context,
    handle: *mut TaskHandle,
) -> *mut crate::counted::Holder {
    // SAFETY: the parent retains task while blocked; cancellation shielding is lexical.
    unsafe {
        (*context).cancel_shield += 1;
        hirsel_core_cancel(context, handle);
        let task = loop {
            before_commit();
            let task = TaskHandle::mounted(handle);
            if (*task).state == State::Ended {
                break task;
            }
            park(
                Task::joiners(task),
                #[cfg(feature = "prof")]
                (Reason::Join, (*task).running.id),
            );
        };
        event(JOIN, (*task).running.id, 2);
        let task = TaskHandle::mounted(handle);
        (*task).cursor = 0;
        (*task).holder.as_mut_ptr()
    }
}
/// Clean the result, if any, then drop the child's cause chain and retire it.
unsafe fn abandon_step(
    context: *mut Context,
    holder: *mut crate::counted::Holder,
    list: *mut crate::counted::Worklist,
) -> bool {
    // SAFETY: the frame is the ended task's, whose sole handle is being consumed.
    unsafe {
        let task = holder
            .cast::<u8>()
            .sub(std::mem::offset_of!(Task, holder))
            .cast::<Task>();
        if (*task).failed == 0
            && let Some(clean) = (*task).layout.result.clean
            && !clean(context, (*task).result, &mut (*task).cursor, list)
        {
            return false;
        }
        let causes: Causes = std::mem::take(&mut (*(*task).running.context).causes);
        if (*task).failed != 0 {
            report(context, (*task).spawn_site, &causes);
        }
        drop(causes);
        retire(task);
        (*context).cancel_shield -= 1;
        true
    }
}
/// # Safety
/// Transfer the sole live handle. This cleanup shields cancellation, cancels and
/// waits, then cleans any result or drops its complete cause chain, without admission.
pub unsafe fn abandon(context: *mut Context, task: *mut TaskHandle) -> u8 {
    if crate::units_lang::is_helper(task) {
        // SAFETY: the caller transfers the helper's handle.
        return unsafe { crate::units_lang::abandon(context, task) };
    }
    // SAFETY: as abandon_begin; the drain runs the cleanup to its end.
    unsafe {
        let holder = abandon_begin(context, task);
        u8::from(crate::counted::drain_holder(
            context,
            holder,
            abandon_step,
            0,
        ))
    }
}
/// # Safety
/// Same ownership contract as abandon.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_task_drop(context: *mut Context, task: *mut TaskHandle) -> u8 {
    // SAFETY: emitter transfers one unjoined handle for structured cleanup.
    unsafe { abandon(context, task) }
}
/// Abandon the task inside a running drain: wait for it to end, then hand its
/// cleanup over at `point`. Always stages, so always returns true.
/// # Safety
/// As abandon; `list` is the running drain's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_task_release(
    context: *mut Context,
    task: *mut TaskHandle,
    list: *mut crate::counted::Worklist,
    point: u64,
) -> bool {
    if crate::units_lang::is_helper(task) {
        // SAFETY: as abandon; a helper's result owns no cleanup to stage.
        unsafe { crate::units_lang::abandon(context, task) };
        return true;
    }
    // SAFETY: as abandon.
    unsafe {
        let holder = abandon_begin(context, task);
        (*list).stage_holder(holder, abandon_step, point);
        true
    }
}
