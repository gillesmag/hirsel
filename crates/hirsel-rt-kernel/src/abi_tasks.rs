//! Native task/channel ABI and the shared memory lane's custody hooks.
//! Typed FORM rows bind the concrete layouts/drop callbacks declared here.
use crate::context;
use crate::{Context, block::Block};

/// The one cross-task memory path. Spawn has admitted record + cell + result +
/// reservation as one charge. Neither attaching nor hand-over admits again.
pub(crate) fn task_child(
    parent: *mut Context,
    record: &mut crate::block::Block,
    bytes: u64,
    task: u64,
    share_heap: bool,
) -> Context {
    #[cfg(feature = "testing")]
    // SAFETY: the active spawner holds its payer under the scheduler commit.
    unsafe {
        (*parent).current.payer().sweep_inherit(task)
    };
    let reservation = unsafe { record.partition(bytes) }.prepaid(bytes);
    reservation.task_owner(task);
    let primary = unsafe { record.partition(hirsel_core_layout::charge::CAUSE_CELL) };
    // SAFETY: the immutable key was set before the parent started.
    let keys = unsafe { (*parent).map_keys() };
    let mut context = context::with_funding(reservation, keys);
    if share_heap {
        // SAFETY: the serial dispatcher runs both tasks, and the spawn
        // record has already initialized their heap in the parent.
        #[expect(clippy::unwrap_used, reason = "the spawn record made the heap")]
        let heap = unsafe { (*parent).existing_heap().unwrap() };
        unsafe { context.share_heap(heap.clone()) };
    }
    context.primary = Some(crate::causes::Cell::prepaid(primary));
    // SAFETY: the running parent owns its step accounts (MEM-30: shared).
    crate::steps::share(&mut context, unsafe { &mut *parent });
    // SAFETY: spawner and child share the same run-owned provider configuration.
    context.run = unsafe { (*parent).run };
    // SAFETY: child inherits recording; spawn replaces the pointer before publication.
    context.events = unsafe { (*parent).events };
    // SAFETY: every task borrows the root run's provider-file registry.
    context.host_files = unsafe { (*parent).host_files };
    // SAFETY: the same run pins its foreign state until the last child ends.
    context.foreign = unsafe { (*parent).foreign };
    context
}
pub struct ChildRecord {
    _allocation: Block,
    handover: unsafe fn(*mut Context),
}

impl ChildRecord {
    pub(crate) fn new(allocation: Block) -> Self {
        Self {
            _allocation: allocation,
            handover: task_handover,
        }
    }

    /// # Safety
    /// The child and its cleanup completed. This is its only funding handover.
    pub(crate) unsafe fn handover(&self, context: *mut Context) {
        // SAFETY: the spawning task installed the handover for this child.
        unsafe { (self.handover)(context) };
    }
}

/// # Safety
/// Child body/cleanup completed, all bound scopes exited, and this is its only end.
unsafe fn task_handover(context: *mut Context) {
    // SAFETY: child's remaining funding forwards to its live spawner without a value walk.
    unsafe {
        (*context)
            .current
            .handover(crate::tasks::running::current_id());
    }
}
/// Rebind task custody without making foreign refunds visible. Only the
/// owning task's semantic events drain its prepaid refund mailboxes (MEM-20).
#[inline(always)]
pub(crate) fn task_resume(context: *mut Context) {
    // SAFETY: the cooperative scheduler owns this task's exclusive execution.
    unsafe {
        (*context).current.bind();
        (*context).current.normalize();
    }
}

pub use crate::channel::{
    hirsel_core_channel_depth, hirsel_core_channel_new, hirsel_core_channel_sender,
    hirsel_core_receive, hirsel_core_receiver_drop, hirsel_core_send, hirsel_core_sender_drop,
    hirsel_core_try_receive, hirsel_core_try_send,
};
pub use crate::latest::{
    hirsel_core_latest_drop, hirsel_core_latest_handle, hirsel_core_latest_new,
    hirsel_core_latest_publish, hirsel_core_latest_read,
};
pub use crate::shared::{
    hirsel_core_shared_new, hirsel_core_shared_release, hirsel_core_shared_share,
};
pub use crate::tasks::{
    hirsel_core_cancel, hirsel_core_check_cancel, hirsel_core_give_back, hirsel_core_join,
    hirsel_core_spawn, hirsel_core_task_drop, hirsel_core_try_join, hirsel_core_widen,
};

/// Poll events: CHECK_CANCEL and CAPACITY. A Capacity
/// snapshot is recorded before the scheduling turn, admits nothing and observes
/// no cancellation. The cold hook is shared by normal and scope admission.
/// Owning-task events alone publish foreign refunds (MEM-20); task_resume only
/// rebinds custody. abi_layout.rs and the context's frozen offsets are unchanged.
pub use crate::tasks::{CAPACITY, CHECK_CANCEL};
