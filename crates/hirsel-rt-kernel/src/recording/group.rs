//! The scheduler's recording coordinate and per-recording operations.
use super::{RecordingId, Retirement, fault::Fault, pace::Pace};
use crate::{
    limit::LimitRecord,
    provider::{Provider, Request},
};
use std::{any::Any, ptr::NonNull, sync::atomic::AtomicU64};

pub type ApplyCredit<'a> = dyn FnMut(hirsel_tape_format::Credit) -> Result<(), &'static str> + 'a;

type Deadlock = (String, Fault);

/// The pinned owner checks its generation before accessing a live recording.
pub trait Operations: Any + Sync {
    /// The recording's pace word, which its group reads and counts on.
    fn pace(&self) -> &AtomicU64;
    /// A take point its pace did not count.
    fn reach(&self, group: Group);
    fn receive_credit(&self, group: Group, credit: hirsel_tape_format::Credit);
    /// Replay: apply each `refund` take due now. A counted one releases the
    /// charge a counted cell of the unit holds, and ends the replay
    /// `Diverged(Take)` when none does; a plain one goes to `apply`.
    fn replay_credits(&self, group: Group, apply: &mut ApplyCredit<'_>);
    /// Replay: keep a counted charge's cell until a `refund` take names it.
    fn count(&self, group: Group, cell: std::sync::Arc<crate::funding::charge::ChargeCell>);
    fn provider_state(&self) -> *mut u8;
    fn abort_corrupt(&self, group: Group);
    fn seal_deadlock(&self, group: Group) -> Result<(), Deadlock>;
    fn check(&self, group: Group) -> Result<(), Fault>;
    fn cancel_wait(&self, group: Group, request: *mut Request);
    fn child(&self, group: Group) -> Group;
    /// An event its pace did not commit.
    fn event(&self, group: Group, index: &dyn Fn() -> u64, ended: bool);
    fn turn(&self, group: Group) -> Turn;
    /// A replay's dispatch, in one read: take the `TURN` due now if `select`
    /// accepts its task. The replay fails on a `TURN` it refuses, and on a
    /// `ready` task with no `TURN` due. False: no `TURN` was taken.
    fn take_turn(&self, group: Group, ready: bool, select: &mut dyn FnMut(u64) -> bool) -> bool;
    fn dispatch(&self, group: Group);
    /// The running task of `group` reached a slice end (MEM-30).
    fn slice(&self, group: Group);
    fn fail(&self, group: Group, ready: Option<usize>);
    /// A replaying run went quiet with only connection waits and no take
    /// due: it ends `Diverged(Idle)` at the next frame, or with the
    /// stream's own stop when it has none.
    fn idle(&self, group: Group);
    fn wake(&self, group: Group, request: *mut Request, reason: hirsel_tape_format::WakeReason);
    fn wake_local(&self, group: Group, reason: hirsel_tape_format::WakeReason);
    fn cancel(&self, group: Group, source: Option<Group>) -> bool;
    fn consume_input(&self, group: Group);
    fn record_retirement(&self, group: Group, stream: u32, pool: u64);
    /// # Safety
    /// The running owner pins its canonical payer record through this operation.
    unsafe fn replay_retirements(&self, group: Group, payer: NonNull<LimitRecord>);
}

#[derive(Clone, Copy)]
pub struct Group {
    owner: &'static dyn Operations,
    pace: &'static AtomicU64,
    pub generation: u32,
    pub task: u64,
}

impl Group {
    pub fn root(owner: &'static dyn Operations, generation: u32) -> Self {
        Self {
            owner,
            pace: owner.pace(),
            generation,
            task: 0,
        }
    }

    pub fn owner<T: Any>(self) -> Option<&'static T> {
        (self.owner as &dyn Any).downcast_ref()
    }

    pub fn with_task(self, task: u64) -> Self {
        Self { task, ..self }
    }

    #[inline]
    pub fn fifo(self) -> bool {
        Pace::fifo(self.pace, self.generation)
    }

    /// Whether `turn` is the plain FIFO event without taking the tape lock.
    #[inline]
    pub fn plain_fifo(self) -> bool {
        Pace::plain_fifo(self.pace, self.generation)
    }

    /// Whether a replay's poll has to read the stream at this event: until
    /// then `turn` is the plain event and no credit or retirement is due.
    #[inline]
    pub fn due(self) -> bool {
        Pace::due(self.pace, self.generation)
    }

    /// `due`, for a poll that passes a `TURN` like the plain event: false
    /// too while the next frame is the `TURN` of a dispatch still to come.
    #[inline]
    pub fn due_before_turn(self) -> bool {
        Pace::due_before_turn(self.pace, self.generation)
    }

    pub fn abort_corrupt(self) {
        self.owner.abort_corrupt(self);
    }

    pub fn poster_address(self) -> usize {
        std::ptr::from_ref(self.owner).cast::<()>().addr()
    }

    #[inline]
    pub fn reach(group: Option<Self>) {
        if let Some(group) = group
            && !Pace::keep_reach(group.pace, group.generation)
        {
            group.owner.reach(group);
        }
    }

    pub fn receive_credit(self, from: usize, credit: hirsel_tape_format::Credit) {
        if self.poster_address() != from {
            self.owner.receive_credit(self, credit);
        }
    }

    /// A counted release this unit pays, refunded at its own drop: its
    /// `refund` take, at the take point the drop reached.
    pub fn take_refund(self, credit: hirsel_tape_format::Credit) {
        self.owner.receive_credit(self, credit);
    }

    pub fn replay_credits(self, apply: &mut ApplyCredit<'_>) {
        self.owner.replay_credits(self, apply);
    }

    pub fn count(self, cell: std::sync::Arc<crate::funding::charge::ChargeCell>) {
        self.owner.count(self, cell);
    }

    /// Replay of a counted drop: each `refund` take at this take point is
    /// counted and releases a charge a counted cell of the unit holds. A
    /// plain one, which only a drain takes, ends the replay `Diverged(Take)`.
    pub fn replay_counted(self) {
        self.replay_credits(&mut |_| Err("a plain refund at a counted drop"));
    }

    pub fn recording(self) -> RecordingId {
        RecordingId::new(self.owner, self.generation)
    }

    pub fn same(self, other: Self) -> bool {
        self.recording() == other.recording()
    }

    pub fn drives_replay(self, provider: Provider) -> bool {
        self.owns_provider(&provider) && self.replaying()
    }

    pub(crate) fn owns_provider(self, provider: &Provider) -> bool {
        provider.state == self.owner.provider_state()
    }

    pub fn seal_deadlock(self) -> Result<(), Deadlock> {
        self.owner.seal_deadlock(self)
    }
    pub fn check(self) -> Result<(), Fault> {
        self.owner.check(self)
    }
    pub fn cancel_wait(self, request: *mut Request) {
        self.owner.cancel_wait(self, request);
    }
    pub fn child(self) -> Self {
        self.owner.child(self)
    }
    #[inline]
    pub fn event(self, index: impl Fn() -> u64, ended: bool) {
        if ended || !Pace::keep_event(self.pace, self.generation) {
            self.owner.event(self, &index, ended);
        }
    }
    #[inline]
    pub fn turn(self) -> Turn {
        if Pace::plain_fifo(self.pace, self.generation) {
            return Turn::Fifo;
        }
        self.owner.turn(self)
    }
    pub fn take_turn(self, ready: bool, select: &mut dyn FnMut(u64) -> bool) -> bool {
        self.owner.take_turn(self, ready, select)
    }
    /// Record the dispatch of this task.
    pub fn dispatch(self) {
        self.owner.dispatch(self);
    }
    /// Mark the next dispatch as following this task's slice end.
    pub fn slice(self) {
        self.owner.slice(self);
    }
    #[inline]
    pub fn replaying(self) -> bool {
        Pace::replay(self.pace, self.generation)
    }
    pub fn fail(self) {
        self.owner.fail(self, None);
    }
    pub fn idle(self) {
        self.owner.idle(self);
    }
    pub fn wake(self, request: *mut Request, reason: hirsel_tape_format::WakeReason) {
        self.owner.wake(self, request, reason);
    }
    pub fn wake_local(self, reason: hirsel_tape_format::WakeReason) {
        self.owner.wake_local(self, reason);
    }
    pub fn cancel(self, source: Option<Self>) -> bool {
        self.owner.cancel(self, source)
    }
    pub fn record_retirement(self, event: Retirement) {
        if self.recording() == event.owner {
            self.owner.record_retirement(self, event.stream, event.pool);
        }
    }
    /// # Safety
    /// The caller pins the running owner's canonical payer until delivery finishes.
    pub unsafe fn replay_retirements(self, payer: NonNull<LimitRecord>) {
        unsafe { self.owner.replay_retirements(self, payer) };
    }
    pub fn consume_input(self) {
        self.owner.consume_input(self);
    }
}

#[derive(Clone, Copy)]
pub enum Turn {
    Fifo,
    Event(Option<u64>),
    Wait(u64),
    Grant,
    Finish,
    Deadlock,
    Wake {
        task: u64,
        reason: hirsel_tape_format::WakeReason,
        before_event: bool,
    },
    Cancel(u64),
    Retired(u64),
    Done(u64),
    Observe(u64, hirsel_tape_format::Phase),
    /// A unit's `TAKE` at a scheduler pump (point kind 1) is due: the
    /// scheduler pumps the unit instead of waiting.
    Take,
    /// The next dispatch selects this task.
    Dispatch(u64),
}

thread_local! {
    /// Set while the scheduler binds a task: its drain is a pump's (kind 1).
    static BINDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run the scheduler's drain at a task's bind, whose takes are kind 1.
pub fn at_bind(drain: impl FnOnce()) {
    BINDING.set(true);
    drain();
    BINDING.set(false);
}

pub fn binding() -> bool {
    BINDING.get()
}
