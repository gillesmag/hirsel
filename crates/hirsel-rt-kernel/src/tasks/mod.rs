//! Native tasks and their pinned-fiber dispatchers. Queue links, wait state and result storage
//! are prepaid at spawn. Only blocking or explicit checkpoints switch stacks.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::abi_tasks as abi;
#[cfg(feature = "prof")]
use crate::prof::{self, Kind as ProfKind, Reason, WakeSource};
use crate::tasks::clock::{HostDeadline, TimerSample};
pub use crate::{
    Context,
    block::{self, Block},
    cause::{self, Cause},
    causes::{self, Causes, Cell},
    fiber::Stack,
    limit::Capacity,
    stack,
};
use hirsel_core_layout::{abi_layout, charge};
#[cfg(feature = "unit-check")]
use std::cell::Cell as Local;
use std::{
    alloc::Layout,
    ptr::{self, NonNull},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

mod cancel;
pub(crate) use cancel::{cancel_pending_for, check_cancel_for};
pub use cancel::{check_abort, check_cancel, foreign_cancel_flag, hirsel_core_check_cancel};
pub mod continuations;
pub use continuations::TaskHandle;
pub use continuations::Waiters;
pub(crate) use continuations::{Continuations, DirectoryRef, RootRare, StandaloneDirectory};
use continuations::{MountedDirectory, TaskKey};
mod events;
#[cfg(feature = "record")]
pub use events::before_port_next_entry;
#[cfg(feature = "prof")]
pub use events::prof_current_task;
pub use events::{arc_unobserved, before_commit, before_provider_entry, event, event_in};
pub(crate) use events::{
    before_commit_for, capacity_refused, event_committed, poll_after_refund, record_refund,
};
use events::{poll_event, record_event};
#[cfg(feature = "prof")]
use events::{prof_created, prof_dispatch, prof_key, prof_state, prof_wake};
pub mod frame;
#[path = "../host_input/mod.rs"]
pub mod host_input;
mod lifecycle;
pub use lifecycle::{
    Join, Spawn, hirsel_core_cancel, hirsel_core_join, hirsel_core_join_rec, hirsel_core_spawn,
};
use lifecycle::{cancel_mounted, retire};
mod park;
pub(crate) use park::{
    ChannelDeadline, event_wake_waiters, park, park_channel, park_for, park_returning,
    returnable_waits, returned, step_checkpoint,
};
#[cfg(feature = "unit-check")]
pub use park::{channel_deadline_registered, checkpoint_at};
pub use park::{checkpoint, park_unit_alone, zero_block};
use park::{enter_task_tls, leave_task_tls, mount, start, unmount};
mod provider_op;
#[cfg(feature = "unit-check")]
pub use provider_op::{FIRST_WAITS, OS_DIRECT, OS_DIRECT_CALLS, SCHEDULER_ENTRY};
pub use provider_op::{
    ProviderDelivery, provider_operation, provider_operation_returnable, resume_returnable,
};
use provider_op::{Wake, give_back};
pub mod quiet;
pub mod stop;
pub mod storage;
use crate::tasks::timers::{Positions, Timer, TimerHeap};
pub use stop::run_root;
pub use stop::{
    UnitGroup, host_operation, on_host_stack, run_root_contained, run_root_with_unit_contained,
};
pub mod transfer;
use crate::readiness::{
    Readies, Registered,
    quiescence::{Member, RunView},
};
use frame::FrameRecord;
#[cfg(feature = "unit-check")]
pub(crate) use frame::hirsel_core_frame_record;
pub use frame::{NetHome, finish_wait, held_network, held_send, hold_send};
pub use quiet::{current_member, current_run_view, run_tag};
use storage::{ChildTask, MAX_SPARE_TASK_BYTES};
pub use storage::{HomeLayout, ResumeTarget, RootHomes, RootShape, Storage};
pub use transfer::hirsel_core_transfer;
use transfer::{Moved, ZeroBlock};

use crate::tasks::layout::{Body, TaskLayout, ValueLayout};

pub use crate::provider::operation::{Next, Operation, OperationState, Start};
pub use crate::provider::port::own_callbacks;
pub use hirsel_core_layout::event::{
    ARC_NEW, ARC_RELEASE, ARC_SHARE, ARC_UNWRAP, CANCEL, CANCELLED, CAPACITY, CHECK_CANCEL, CLOSE,
    END, JOIN, LATEST_PUBLISH, LATEST_READ, PUBLISH, RECEIVE, REFUND, SENDERS, SPAWN, TRY_RECEIVE,
    TRY_SEND,
};
/// Only no-effect polls count; effectful operations never consume this allowance.
pub const POLLS_PER_TURN: u32 = 64;
/// A live run asks the kernel for readiness at one event in this many; the
/// dispatcher still polls at every turn before timers, and idle still waits
/// in the poll. Tokio's current-thread `event_interval` default.
pub const LIVE_PROBE_INTERVAL: u32 = 61;
crate::moved_tls! { pub(crate) static CALLBACK_TASK: *mut Task = ptr::null_mut(); }

pub fn private_flow_step<R>(run: impl FnOnce() -> R) -> R {
    struct Restore(*mut crate::tasks::running::RunningTask);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: the private flow retained the suspended binding.
            unsafe { crate::tasks::running::bind(self.0) };
        }
    }
    let _restore = Restore(crate::tasks::running::unbind());
    // SAFETY: the outer task keeps its Context throughout this private step.
    unsafe { crate::funding::preserve_binding(run) }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ready,
    Running,
    Waiting,
    ChannelDeadline,
    CellChannelDeadline,
    /// Parked in a provider operation's W or I. Only that operation's own wakes
    /// (its timer, its token, a cancellation request) move it; `wake` does not.
    Provider,
    Ended,
}
impl State {
    fn channel_deadline(self) -> bool {
        matches!(self, Self::ChannelDeadline | Self::CellChannelDeadline)
    }

    fn local_wait(self) -> bool {
        self == Self::Waiting || self.channel_deadline()
    }
}

#[cfg(feature = "record")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChannelTape {
    None,
    Parked,
    Expired,
}

/// The first byte sends Arc count operations through the runtime commit path
/// on taped replay. Another task counts inline. Its emitted code skips the init/share/release hooks
/// while the second byte is clear and its payer's domain has no posted credit.
#[repr(C)]
pub struct Task {
    pub running: crate::tasks::running::RunningTask,
    pub run: *mut Scheduler,
    pub key: TaskKey,
    pub operation: *mut Operation,
    /// The scheduler's warm list: tasks a serial run dispatched since network
    /// idle last released the stack pages below their parked frames.
    pub warm_next: *mut Task,
    pub warm_previous: *mut Task,
    pub warm: bool,
    #[cfg(feature = "record")]
    pub channel_tape: ChannelTape,
    pub state: State,
    pub stack: Option<Stack>,
    pub sp: *mut u8,
    pub body: Body,
    pub input: *mut u8,
    pub result: *mut u8,
    pub storage_layout: Layout,
    pub layout: TaskLayout,
    pub failed: u8,
    /// The spawn's source site word, which names a dropped failure's task.
    pub spawn_site: u64,
    pub record: Option<abi::ChildRecord>,
    /// The returnable form's frame record: the owned operation state and the
    /// represented frames, at one address from the first call until the end.
    pub frame: Option<FrameRecord>,
    /// Set by a returnable wait that parked: the body returned through its
    /// represented frames, and the stack holds nothing live.
    pub stackless: bool,
    /// What the body reads in place of `input` once a transfer has moved
    /// the task's job (`hirsel_core_transfer`).
    pub moved: Moved,
    /// A transfer made by the running body: its new input, body and resume
    /// glue, taken by `start` once the body has returned through its frames.
    pub transfer: Option<(ZeroBlock, Body, Option<Body>)>,
    /// The abandoning parent's cleanup frame, once the task has ended.
    pub holder: std::mem::MaybeUninit<crate::counted::Holder>,
    /// How far the result's cleanup has got.
    pub cursor: u64,
    /// Owning pins on loaded code generations promoted when this task leaves
    /// worker custody (PACK-14). Must be last so it drops after frame/result cleanup.
    pub code_pins: Vec<(u64, crate::code::CodePin)>,
    pub _recipe_pins: Box<[crate::code::ExecutionPin]>,
    pub sanitizer: hirsel_stack::sanitizer::FiberState,
}
/// A host timer with arm 0 is idle: the heap numbers arms from 1.
enum WaitTimer {
    Host(Timer),
    Cell(channel_clock::Arm),
}

const _: () = assert!(size_of::<WaitTimer>() <= 40);

impl Default for WaitTimer {
    fn default() -> Self {
        Self::Host(Timer::default())
    }
}

use crate::readiness::arms::{CHANNEL_TOKEN_TAG, ReadyArm, WaitArms};
#[cfg(feature = "unit-check")]
thread_local! {
    pub static ROUTE_WAKES: Local<usize> = const { Local::new(0) };
}

#[path = "../tasks_ready.rs"]
pub mod ready;
#[cfg(feature = "unit-check")]
pub use ready::check_ready_scratch;
pub use ready::clear_alone;

#[cfg(feature = "record")]
use crate::recording::group::Group;

use crate::tasks::queue::{ReadyQueues, TestChooser};
use stop::{recycle_ended, release_idle, switch_to_idle, switch_to_idle_exit, switch_to_task};

pub struct Scheduler {
    pub share_heap: bool,
    pub runnable: ReadyQueues<TaskKey>,
    pub stacks: crate::units::Stock,
    pub spare_task: Option<Storage>,
    pub idle: *mut u8,
    /// Tasks that hold a stack. At zero the run has nothing on any stack.
    pub mounted: usize,
    /// A pooled run whose turns leave the dispatcher on a park (PACK-18).
    pub vacates: bool,
    pub timers: TimerHeap<TaskKey>,
    pub next: u64,
    /// Tasks dispatched since the last network idle, whose parked stacks may
    /// hold pages below their live frames.
    pub warm: *mut Task,
    pub test_chooser: Option<TestChooser>,
    pub provider: SchedulerProvider,
    #[cfg(any(feature = "unit-check", feature = "testing"))]
    pub script: Option<Arc<crate::schedule_script::ScheduleScript>>,
    pub readies: Readies,
    /// Cancellation requests for tasks parked in a provider operation, in
    /// request order, taken at the next scheduler turn.
    pub cancels: Vec<TaskKey>,
    #[cfg(feature = "record")]
    pub outside_cancels: Vec<TaskKey>,
    #[cfg(feature = "record")]
    pub tape: Option<Group>,
    pub net: *mut hirsel_rt_reactor::Sockets,
    /// NET-20: the run's shared receives.
    pub shared: crate::tasks::shared_receives::Slot,
    /// Events left before a live run's next in-task kernel probe.
    pub probes_left: u32,
    pub tasks: MountedDirectory,
    pub parked: WaitArms<TaskKey>,
    /// The unit beside this run (units_lang): null until the first unit
    /// operation; a helper's comes with the run and its thread owns it.
    pub lang: *mut crate::units_lang::LangUnit,
    pub lang_owned: bool,
}
const _: () =
    assert!(std::mem::offset_of!(Task, running.arc_runtime) == abi_layout::TASK_ARC_REPLAY);
const _: () = assert!(std::mem::offset_of!(Task, running.arc_hooks) == abi_layout::TASK_ARC_HOOKS);

#[cfg(feature = "unit-check")]
pub(crate) use continuations::{task_stack, task_waits_for_provider};

#[cfg(feature = "testing")]
#[repr(C)]
pub struct ReadyWaitBacking {
    readers: usize,
    stacks: usize,
    frames: usize,
}

/// Inspect the mounted stacks and frame records of readers parked in
/// recv_ready. The native fixture calls this from its serial scheduler.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_test_ready_wait_backing() -> ReadyWaitBacking {
    let current = crate::tasks::current_task();
    // SAFETY: CURRENT pins this scheduler. The serial dispatcher cannot
    // change any task or operation while the caller is running.
    unsafe {
        assert!(!current.is_null());
        let run = &*(*current).run;
        let mut backing = ReadyWaitBacking {
            readers: 0,
            stacks: 0,
            frames: 0,
        };
        let mut task = run.tasks.first_task();
        while let Some(reader) = task.as_ref() {
            if reader.state == State::Provider
                && (*(*reader.operation).request).operation == hirsel_core_ids::host_op::RECV_READY
            {
                backing.readers += 1;
                backing.stacks += usize::from(reader.stack.is_some());
                backing.frames += usize::from(reader.frame.is_some());
            }
            task = Task::older_task(task);
        }
        backing
    }
}

impl Scheduler {
    /// Whether something beyond a task's own tape observes Arc count events:
    /// the provider's event sink or a test schedule.
    fn arc_observed(&self) -> bool {
        #[cfg(any(feature = "unit-check", feature = "testing"))]
        if self.script.is_some() {
            return true;
        }
        self.provider.event.is_some()
    }

    /// Whether `task`'s inline Arc count events must take their hook even
    /// with no posted credit: its tape records them, an open LATEST pair
    /// closes on them, or something else observes them. Readiness is not
    /// taken at an Arc count: a count is not a poll kind.
    fn arc_hooks(
        &self,
        #[cfg_attr(not(feature = "record"), allow(unused_variables))] task: &Task,
    ) -> bool {
        #[cfg(feature = "record")]
        if task.running.group.is_some() || task.running.latest_pair {
            return true;
        }
        self.arc_observed()
    }

    fn id(&mut self) -> u64 {
        let next = self.next;
        self.next = self
            .next
            .checked_add(1)
            .unwrap_or_else(|| crate::run_stop::stop_static(b"TaskIds"));
        next
    }
    unsafe fn ready(&mut self, task: *mut Task) {
        // SAFETY: the scheduler owns this unqueued task.
        unsafe {
            self.ready_with_reason(
                task,
                #[cfg(feature = "prof")]
                Reason::None,
            )
        };
    }

    #[inline(always)]
    unsafe fn ready_with_reason(
        &mut self,
        task: *mut Task,
        #[cfg(feature = "prof")] reason: Reason,
    ) {
        // SAFETY: scheduler owns task; only unqueued tasks can enter the run queue.
        unsafe {
            #[cfg(feature = "prof")]
            prof_state(task, State::Ready, reason, 0);
            (*task).state = State::Ready;
            self.runnable.push(&mut self.tasks, (*task).key, false);
        }
    }
    /// A pending request moves only its registered target, and only if the
    /// cancellation point is allowed to observe it.
    unsafe fn wake_cancelled(&mut self, task: *mut Task) {
        // SAFETY: the target's wait and context are pinned until dequeue.
        unsafe {
            if (*task).state.local_wait()
                && cancel_takes_effect(&*(*task).running.context, cancel_flag(task))
            {
                #[cfg(feature = "prof")]
                prof_wake(task, WakeSource::Cancel, ptr::null_mut(), 0);
                Waiters::remove(task);
                self.ready(task);
            }
        }
    }

    unsafe fn poll_arrivals_and_cancels(&mut self, net_timeout_ns: Option<u64>) {
        self.poll_net(net_timeout_ns);
        if !self.lang.is_null() {
            self.readies.begin_port_drain();
            // SAFETY: the run pins its unit; no task runs.
            unsafe {
                (*self.lang).pump_ready(Some(&self.tasks));
                let sockets = (*self.lang).socket_registry();
                if self.net != sockets
                    && let Some(poller) = sockets.as_ref().and_then(|s| s.active_poller())
                {
                    self.set_net(sockets, poller);
                }
            }
        }
        // SAFETY: no task is running; every parked operation's frame is pinned.
        unsafe {
            if !self.cancels.is_empty() {
                for key in std::mem::take(&mut self.cancels) {
                    let Some(task) = self.tasks.resolve(key) else {
                        continue;
                    };
                    let task = task.as_ptr();
                    if (*task).state == State::Provider {
                        self.wake_operation(task, Wake::Cancel);
                    }
                }
            }
        }
    }

    pub unsafe fn apply_ready(&mut self, ready: ReadyArm) {
        let Some(task) = self
            .parked
            .take_captured(ready)
            .and_then(|key| self.tasks.resolve(key))
        else {
            return;
        };
        // SAFETY: the captured registration and this task's generation both survived.
        unsafe {
            if ready.token() & CHANNEL_TOKEN_TAG != 0 {
                self.wake_channel_deadline(task.as_ptr());
            } else {
                self.wake_operation(task.as_ptr(), Wake::Ready);
            }
        }
    }

    unsafe fn wake_channel_deadline(&mut self, task: *mut Task) {
        // SAFETY: the scheduler owns the pinned task and channel queue.
        unsafe {
            #[cfg(feature = "record")]
            if (*task).channel_tape == ChannelTape::Parked {
                (*task).channel_tape = ChannelTape::Expired;
                if let Some(group) = (*task).running.group {
                    group.wake_local(hirsel_tape_format::WakeReason::Deadline);
                }
            }
            #[cfg(feature = "prof")]
            prof_wake(task, WakeSource::Timer, ptr::null_mut(), 0);
            Waiters::remove(task);
            self.ready(task);
        }
    }

    unsafe fn take_timers_at(&mut self, sample: TimerSample) {
        // SAFETY: this turn owns the timer heap and pinned operation frames.
        unsafe {
            let count = self.timers.capture_due(&mut self.tasks, sample);
            for i in 0..count {
                let (key, arm) = self.timers.captured(i);
                let Some(task) = self.tasks.take_timer(key, arm) else {
                    continue;
                };
                let task = task.as_ptr();
                if (*task).state.channel_deadline() {
                    self.wake_channel_deadline(task);
                } else if (*task).state == State::Provider {
                    self.wake_operation(task, Wake::Timer);
                }
            }
        }
    }

    #[expect(clippy::unreachable, reason = "the arm matched a cell timer")]
    unsafe fn disarm(&mut self, task: *mut Task) {
        // SAFETY: the serial dispatcher controls all registrations in the run.
        unsafe {
            match Task::armed(task) {
                Some(WaitTimer::Host(_)) => self.timers.remove(&mut self.tasks, (*task).key),
                Some(WaitTimer::Cell(_)) => {
                    let WaitTimer::Cell(arm) = Task::disarm_timer(task) else {
                        unreachable!()
                    };
                    self.parked.remove(arm.token);
                    arm.retire(&self.readies);
                }
                _ => {}
            }
        }
    }

    unsafe fn take_timers(&mut self) {
        if self.timers.deadline().is_some() {
            // SAFETY: the scheduler owns the timer heap during this turn.
            unsafe { self.take_timers_at(TimerSample::now()) };
        }
    }

    /// A wait on something outside the run: a sync's ready still to come or a host provider's.
    fn has_outside_wait(&self) -> bool {
        #[cfg(feature = "record")]
        {
            self.readies.outside()
                // A replayed wake comes from the stream.
                || (self.shared.waits() && !self.tape.is_some_and(|group| group.replaying()))
                // SAFETY: each entry points to its pinned provider operation.
                || self.parked.providers().filter_map(|&key| self.tasks.resolve(key)).any(|task| unsafe {
                    let task = task.as_ptr();
                    let op = &*(*task).operation;
                    !op.provider.is_served()
                        && !(*task).running.group
                            .is_some_and(|group| op.provider.driven_by(group))
                        && !op.provider.waits_on_local_cell(&*op.request)
                })
        }
        #[cfg(not(feature = "record"))]
        {
            self.readies.outside()
                || self.shared.waits()
                // SAFETY: each entry points to its pinned provider operation.
                || self.parked.providers().filter_map(|&key| self.tasks.resolve(key)).any(|task| unsafe {
                    let task = task.as_ptr();
                    !(*(*task).operation).provider.is_served()
                })
        }
    }

    fn stop_quiescent(&mut self) {
        #[cfg(feature = "record")]
        self.seal_quiescent();
        stop::record_static(b"Deadlock");
    }

    fn set_net(
        &mut self,
        sockets: *mut hirsel_rt_reactor::Sockets,
        poller: Arc<hirsel_rt_reactor::Poller>,
    ) {
        self.net = sockets;
        self.readies.set_thread_poller(Some(poller));
    }

    fn net_idle_wait(&self, timeout_ns: Option<u64>) -> (Option<u64>, Option<u64>) {
        if timeout_ns != Some(0) {
            crate::code::worker_park();
        }
        crate::task_heap::executing::idle_wait(
            timeout_ns,
            self.stacks.has_warm_kept() || !self.warm.is_null(),
        )
    }

    /// Record a serial dispatch: until the next network idle, the task's
    /// stack may grow below wherever it parks.
    ///
    /// # Safety
    /// The serial dispatcher has exclusive custody of `task`, which is live.
    #[inline]
    unsafe fn mark_warm(&mut self, task: *mut Task) {
        // SAFETY: per the contract; the warm list holds only live tasks.
        unsafe {
            if (*task).warm {
                return;
            }
            (*task).warm = true;
            (*task).warm_previous = ptr::null_mut();
            (*task).warm_next = self.warm;
            if !self.warm.is_null() {
                (*self.warm).warm_previous = task;
            }
            self.warm = task;
        }
    }

    /// # Safety
    /// `task` is live and owned by this scheduler's dispatcher.
    unsafe fn unmark_warm(&mut self, task: *mut Task) {
        // SAFETY: per the contract; warm neighbours are live tasks.
        unsafe {
            if !(*task).warm {
                return;
            }
            let (previous, next) = ((*task).warm_previous, (*task).warm_next);
            if previous.is_null() {
                self.warm = next;
            } else {
                (*previous).warm_next = next;
            }
            if !next.is_null() {
                (*next).warm_previous = previous;
            }
            (*task).warm = false;
        }
    }

    /// Release the pages below each parked frame of every task that ran since
    /// the last network idle, however deep it went while running.
    fn cool_warm(&mut self) {
        let mut task = std::mem::replace(&mut self.warm, ptr::null_mut());
        // SAFETY: the serial dispatcher has exclusive custody of these tasks.
        // A waiting stack's saved SP begins the switch frame, below the
        // caller's live frames and any caller red zone.
        unsafe {
            while !task.is_null() {
                if ((*task).state.local_wait() || (*task).state == State::Provider)
                    && let Some(stack) = &(*task).stack
                {
                    stack.discard_below((*task).sp.addr());
                }
                (*task).warm = false;
                task = (*task).warm_next;
            }
        }
    }

    /// Wait for something to run. With `vacate`, a pooled run that holds no
    /// stack returns its park deadline instead of parking here: the caller
    /// leaves the dispatcher and [`Scheduler::after_idle_park`] runs when the
    /// Unit is next entered.
    ///
    /// # Safety
    /// The idle dispatcher has exclusive custody of the pinned root and its heap.
    unsafe fn idle(&mut self, root: *mut Task, vacate: bool) -> Option<Option<u64>> {
        if crate::run_stop::is_ended()
            || self.readies.has_pending()
            || !self.cancels.is_empty()
            || (!self.net.is_null() && crate::units::on_unit() && crate::units::has_xready())
        {
            return None;
        }
        let deadline = self.timers.deadline();
        if deadline.is_none() && !self.has_outside_wait() {
            match self.quiet() {
                crate::readiness::quiescence::Decision::Run => {
                    self.active();
                    return None;
                }
                crate::readiness::quiescence::Decision::Deadlock => {
                    self.stop_quiescent();
                    return None;
                }
                crate::readiness::quiescence::Decision::Idle =>
                {
                    #[cfg(feature = "record")]
                    if self.replay_idle() {
                        return None;
                    }
                }
                crate::readiness::quiescence::Decision::Park => {}
            }
        }
        if crate::units::on_unit() {
            if vacate && self.mounted == 0 {
                return Some(deadline);
            }
            crate::units::park(deadline);
            self.after_idle_park();
            return None;
        }
        crate::code::worker_park();
        // The scheduler thread waits here, never in a provider: readiness from
        // any thread unparks it (hirsel_core_ready).
        let release = if !self.net.is_null() {
            let (timeout, release) = self.net_idle_wait(HostDeadline::poll_timeout(deadline));
            self.poll_net(timeout);
            release.is_some_and(HostDeadline::expired)
        } else {
            // SAFETY: the serial dispatcher is about to park.
            unsafe { release_idle(self, root) };
            crate::host::park::park(deadline);
            false
        };
        self.active();
        if release && !self.readies.has_pending() {
            // SAFETY: no task has resumed since the dispatcher entered idle.
            unsafe { self.release_net_idle(root) };
        }
        None
    }

    /// The pooled Unit was entered again after its run parked idle.
    fn after_idle_park(&mut self) {
        self.active();
        if !self.net.is_null() {
            self.poll_net(Some(0));
        }
    }
}

/// # Safety
/// A live task pins this flag.
unsafe fn cancel_flag<'a>(task: *const Task) -> &'a AtomicBool {
    // SAFETY: the caller pins the task and requests never borrow its Context.
    unsafe { &(*(*task).running.context).cancel_requested }
}

/// Whether the operation `token`, parked in the running task's run, has a
/// cancellation request it observes that the scheduler has not applied yet. A
/// served port's reply loses to it (CONC-7; provide NOTES 16), so the outcome
/// does not depend on whether the server yielded after `task.cancel`.
pub fn call_cancelled(token: u64) -> bool {
    let task = crate::tasks::current_task();
    if task.is_null() {
        return false;
    }
    // SAFETY: the running task pins its run; a parked task pins its operation.
    unsafe {
        let run = &*(*task).run;
        let Some(caller) = run
            .parked
            .get(token)
            .and_then(|key| run.tasks.resolve(*key))
        else {
            return false;
        };
        let caller = caller.as_ptr();
        let op = (*caller).operation;
        !op.is_null() && (*op).observes_cancel && cancel_flag(caller).load(Ordering::Acquire)
    }
}

/// The running task's context, for a provider's `deliver`.
pub fn current_context() -> *mut Context {
    let task = crate::tasks::current_task();
    if task.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: the running task pins its context.
    unsafe { (*task).running.context }
}

/// Whether a cancellation request takes effect on this task now. A finalizer
/// and a shielded region observe none (CONC-7, tasks.md:129; FAIL-11,
/// failure.md:173; CONC-8, tasks.md:140): under either the request stays
/// pending and changes nothing, and it takes effect at the first cancellation
/// point after both end. A deadline is not cancellation and is not shielded.
#[inline(always)]
fn cancel_takes_effect(context: &Context, requested: &AtomicBool) -> bool {
    requested.load(Ordering::Acquire) && context.finalizing == 0 && context.cancel_shield == 0
}

pub fn operation_token() -> u64 {
    crate::readiness::next_token_seq()
}
/// A scheduler-less wait belongs to its Unit, or to this thread when tied.
pub(crate) struct Alone {
    readies: Readies,
    depth: std::cell::Cell<usize>,
}

thread_local! {
    static ALONE: Alone = Alone::new(crate::unit::UnitKey::NONE);
}

impl Alone {
    pub(crate) fn new(unit: crate::unit::UnitKey) -> Self {
        Self {
            readies: Readies::for_unit(unit),
            depth: Default::default(),
        }
    }

    fn with<R>(visit: impl Fn(&Self) -> R) -> R {
        crate::units::with_alone(&visit).unwrap_or_else(|| ALONE.with(visit))
    }
}

struct AloneWait(Readies);
impl AloneWait {
    fn enter() -> Self {
        Alone::with(|waiter| {
            if waiter.depth.get() == 0 {
                crate::readiness::register(&waiter.readies);
            }
            waiter.depth.set(waiter.depth.get() + 1);
            Self(waiter.readies.clone())
        })
    }
}
impl Drop for AloneWait {
    fn drop(&mut self) {
        Alone::with(|waiter| {
            waiter.depth.set(waiter.depth.get() - 1);
            if waiter.depth.get() == 0 {
                crate::readiness::unregister(&self.0);
            }
        });
    }
}

fn alone_waiter() -> Readies {
    Alone::with(|waiter| waiter.readies.clone())
}

/// Host work whose ready its issuer's waiter still awaits: the running task's
/// run, or this thread's scheduler-less waiter. While one is held that waiter
/// does not declare quiescence; drop it only after the ready is pushed. Each
/// run counts only its own, so one run's sync never holds another's verdict.
pub struct Outside(Readies);
impl Outside {
    pub fn begin() -> Self {
        let mut task = crate::tasks::current_task();
        if task.is_null() {
            task = CALLBACK_TASK.get();
        }
        let readies = if task.is_null() {
            alone_waiter()
        } else {
            // SAFETY: the issuing task pins its run for this call.
            unsafe { (*(*task).run).readies.clone() }
        };
        readies.begin_outside();
        Self(readies)
    }

    /// Publish to the issuing waiter before releasing its outside work.
    pub fn complete(self, token: u64) {
        self.ready(token);
    }

    pub fn ready(&self, token: u64) {
        self.0.push(token);
    }

    #[cfg(feature = "unit-check")]
    pub(crate) fn for_readies(readies: Readies) -> Self {
        readies.begin_outside();
        Self(readies)
    }
}
impl Drop for Outside {
    fn drop(&mut self) {
        // The waiter may have taken this work's ready and parked while the
        // count was still one: with no other wake to come it would wait for
        // ever instead of deciding quiescence (FAIL-15).
        self.0.finish_outside();
    }
}

/// mc-units-untied: at a park, this worker's thread-locals hold the idle
/// values every unit sees at its park point, so none is carried across. One
/// call reads each in place: nothing in it crosses a stack switch, so it
/// needs no `Moved` accessor.
#[inline(never)]
pub(crate) fn check_idle_tls() {
    if !crate::tasks::running::current_here().is_null() || !CALLBACK_TASK.get_here().is_null() {
        crate::run_stop::stop_static(b"UntiedParkWithTask");
    }
    crate::funding::check_unbound();
}

#[cfg(feature = "record")]
#[path = "../tasks_tape.rs"]
pub mod tape_tasks;
#[cfg(feature = "record")]
pub use tape_tasks::{
    ParkedPortNext, attach_tape, before_tape_frame, detach_tape, group_index, promote_port_nexts,
    provider_group, provider_pump,
};
#[cfg(feature = "record")]
use tape_tasks::{ReplayBoundary, live_index, replay_boundary, replay_boundary_for};

struct CallbackTask(*mut Task);
impl CallbackTask {
    fn new(task: *mut Task) -> Self {
        Self(CALLBACK_TASK.replace(task))
    }
}
impl Drop for CallbackTask {
    fn drop(&mut self) {
        CALLBACK_TASK.set(self.0);
    }
}
pub fn has_provider_task() -> bool {
    !crate::tasks::current_task().is_null() || !CALLBACK_TASK.get().is_null()
}
pub mod net_hooks;
pub use net_hooks::*;

#[cfg(any(feature = "unit-check", feature = "testing"))]
pub fn flow_script() -> Option<(Arc<crate::schedule_script::ScheduleScript>, u64)> {
    use crate::schedule_script::{UNTAPED, installed};
    let task = crate::tasks::current_task();
    // SAFETY: CURRENT pins the running owner. The test control is read at an
    // owner's operation boundary, outside the dispatcher.
    let Some(task) = (unsafe { task.as_ref() }) else {
        return installed().map(|script| (script, UNTAPED));
    };
    let script = unsafe { (*task.run).script.clone()? };
    #[cfg(feature = "record")]
    if task.running.group.is_some() {
        return Some((script, 0));
    }
    Some((script, UNTAPED))
}
/// Whether a task is running on this thread (tests assert where callbacks run).
#[cfg(feature = "unit-check")]
pub fn request_flow_fixture_cancel() {
    // SAFETY: the test hook is on the owner's active stack.
    unsafe { cancel_flag(crate::tasks::current_task()).store(true, Ordering::Release) };
}

pub fn in_task() -> bool {
    !crate::tasks::current_task().is_null()
}
pub(crate) fn identity() -> u64 {
    // SAFETY: channel/task creation occurs in an active run.
    let task = crate::tasks::current_task();
    if task.is_null() {
        return 0;
    }
    unsafe { (*(*task).run).id() }
}

#[path = "../tasks_beside.rs"]
pub mod beside;
pub use beside::run_beside;

pub fn current_task() -> *mut Task {
    crate::tasks::running::current().cast()
}

pub mod root_run;
use root_run::run_root_scheduler;
pub(crate) use root_run::{
    FirstTurn, OwnThread, RootBindings, RootRun, Turn, cancel_root, lang_unit, lang_unit_for,
};

pub mod channel_clock;
pub mod dropped;
pub use dropped::{abandon, hirsel_core_task_drop, hirsel_core_task_release};
mod try_join;
use try_join::joined;
pub use try_join::{TryJoin, hirsel_core_try_join};
mod widen;
pub use widen::{
    Resize, give_back_unit_root, hirsel_core_give_back, hirsel_core_widen, widen_unit_root,
};
pub mod event;
pub use event::{Event, SchedulerProvider};
pub mod layout;
pub mod running;
pub mod shared_receives;
pub mod timers;
pub mod wait_queue;

pub mod clock;
pub mod queue;
