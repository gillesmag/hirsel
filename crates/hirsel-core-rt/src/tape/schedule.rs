//! Semantic event coordinates, independent of task pointers and host time.
//! Like rr's Frame ticks, gaps locate inputs; Hirsel counts CONC-10 events
//! instead of instructions so both native engines use the same coordinates.
use super::{
    close_replay::{is_close, ordered_close},
    dispatch::{Hooks, issue_in},
    lifetime::{Seal, finish},
    *,
};
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_host::net::denial;
use hirsel_rt_kernel::recording::group::{Group, Operations, Turn};

impl Tape {
    pub(crate) fn group(&self) -> Group {
        Group::root(self.cell, self.generation)
    }
}

pub(super) trait TapeState {
    fn cell(self) -> &'static Cell;
    fn with<R>(self, f: impl FnOnce(&mut Live) -> R) -> Option<R>;
}

impl TapeState for Group {
    #[expect(
        clippy::expect_used,
        reason = "a tape group came from a recording cell"
    )]
    fn cell(self) -> &'static Cell {
        self.owner::<Cell>()
            .expect("tape group came from a recording cell")
    }

    fn with<R>(self, f: impl FnOnce(&mut Live) -> R) -> Option<R> {
        self.cell().with(self.generation, f)
    }
}

impl Cell {
    fn with<R>(&self, generation: u32, f: impl FnOnce(&mut Live) -> R) -> Option<R> {
        let mut state = self.lock();
        if state.generation != generation {
            return None;
        }
        state.live.as_mut().map(f)
    }
}

pub(super) struct TapeHooks;

impl Operations for Cell {
    fn pace(&self) -> &std::sync::atomic::AtomicU64 {
        &self.pace
    }

    fn reach(&self, group: Group) {
        self.with(group.generation, |live| {
            if live.replaying() || live.recording() {
                live.fresh_takes();
                live.takes.count += 1;
            }
        });
    }

    fn receive_credit(&self, group: Group, credit: format::Credit) {
        self.with(group.generation, |live| {
            if live.recording() {
                let body = format::TakeBody::encode(&format::Arrival::Refund(credit));
                live.take(
                    units::point(hirsel_rt_kernel::recording::group::binding()),
                    body,
                );
            }
        });
    }

    fn replay_credits(
        &self,
        group: Group,
        apply: &mut hirsel_rt_kernel::recording::group::ApplyCredit<'_>,
    ) {
        if !group.replaying() || !group.due_before_turn() {
            return;
        }
        while let Some((credit, frame)) = units::replay::refund_due(group) {
            // A counted refund releases only a counted charge the unit holds,
            // and a plain one only applies: equal limits and amounts of the
            // two kinds never stand in for each other.
            if credit.counted {
                match units::replay::take_counted(group, &credit) {
                    Some(charge) => drop(charge),
                    None => {
                        units::replay::refund_mismatch(
                            group,
                            &frame,
                            "a counted refund names no counted charge the unit holds",
                        );
                        return;
                    }
                }
            } else if let Err(why) = apply(credit) {
                units::replay::refund_mismatch(group, &frame, why);
                return;
            }
            if !group.due_before_turn() {
                return;
            }
        }
    }

    fn count(
        &self,
        group: Group,
        cell: std::sync::Arc<hirsel_rt_kernel::funding::charge::ChargeCell>,
    ) {
        units::replay::count(group, cell);
    }

    fn provider_state(&self) -> *mut u8 {
        self.provider.state
    }

    fn abort_corrupt(&self, group: Group) {
        self.with(group.generation, |live| {
            live.abort_replay(Fault::Corrupt, 0)
        });
    }

    fn record_retirement(&self, group: Group, stream: u32, pool: u64) {
        self.with(group.generation, |live| {
            if live.side.mode() == Mode::Record {
                live.fresh_takes();
                live.write_input(Frame::Retired {
                    gap: 0,
                    task: group.task,
                    stream,
                    pool,
                    point: units::point(hirsel_rt_kernel::recording::group::binding()),
                    count: live.takes.count,
                });
            }
        });
    }

    unsafe fn replay_retirements(
        &self,
        group: Group,
        payer: std::ptr::NonNull<hirsel_rt_kernel::limit::LimitRecord>,
    ) {
        // SAFETY: the owner pins this canonical limit until the refunds are delivered.
        let payer = unsafe { hirsel_rt_kernel::funding::Payer::from_current(payer.as_ptr()) };
        let refunds = self
            .with(group.generation, |live| {
                live.replay_retirements(group.task, payer)
            })
            .unwrap_or_default();
        for (surv_payer, bytes) in refunds {
            surv_payer.refund(bytes);
        }
    }

    #[expect(clippy::unwrap_used, reason = "a deadlocked group is live")]
    fn seal_deadlock(&self, group: Group) -> Result<(), (String, Fault)> {
        let unit = self
            .with(group.generation, |live| live.unit().to_owned())
            .unwrap();
        finish(group.cell(), group.generation, Seal::Deadlock)
            .map(|_| ())
            .map_err(|fault| (unit, fault))
    }

    fn check(&self, group: Group) -> Result<(), Fault> {
        self.with(group.generation, |live| live.fault.map_or(Ok(()), Err))
            .unwrap_or(Err(Fault::Ended))
    }
    fn cancel_wait(&self, group: Group, request: *mut Request) {
        self.with(group.generation, |live| {
            live.waiting.remove(&(request as usize));
        });
    }
    fn child(&self, group: Group) -> Group {
        let task = self
            .with(group.generation, |live| {
                let task = live.schedule.next_task;
                live.schedule.next_task += 1;
                task
            })
            .unwrap_or(0);
        group.with_task(task)
    }
    fn event(&self, group: Group, index: &dyn Fn() -> u64, ended: bool) {
        self.with(group.generation, |live| {
            live.commit(group.task, index);
            if ended {
                live.schedule.previous = None;
            }
        });
    }
    /// Only the active replay dispatcher asks for a turn. WAIT and GRANT
    /// are consumed at their own call sites, after the named fiber reaches them.
    fn turn(&self, group: Group) -> Turn {
        self.with(group.generation, Live::turn)
            .unwrap_or(Turn::Fifo)
    }
    fn dispatch(&self, group: Group) {
        self.with(group.generation, |live| {
            if live.side.mode() == Mode::Record {
                let slice = std::mem::take(&mut live.schedule.sliced);
                live.write_input(Frame::Turn {
                    gap: 0,
                    task: group.task,
                    slice,
                });
            }
        });
    }
    fn slice(&self, group: Group) {
        self.with(group.generation, |live| live.schedule.sliced = true);
    }
    #[expect(
        clippy::unwrap_used,
        reason = "a replaying run holds its replayer and the peeked frame"
    )]
    fn take_turn(&self, group: Group, ready: bool, select: &mut dyn FnMut(u64) -> bool) -> bool {
        self.with(group.generation, |live| {
            if live.side.mode() != Mode::Replay || live.fault.is_some() {
                return false;
            }
            match live.turn() {
                Turn::Dispatch(task) if select(task) => {
                    if let Some(rep) = live.side.replay() {
                        rep.next().unwrap();
                    }
                    live.schedule.sliced = false;
                    live.schedule.last = live.schedule.events;
                    live.schedule.dispatched_at = live.schedule.events;
                    return true;
                }
                Turn::Dispatch(_) => live.schedule_fault(None),
                _ if ready => live.schedule_fault(None),
                _ => {}
            }
            false
        })
        .unwrap_or(false)
    }
    fn fail(&self, group: Group, ready: Option<usize>) {
        self.with(group.generation, |live| live.schedule_fault(ready));
    }
    fn idle(&self, group: Group) {
        self.with(group.generation, Live::idle_fault);
    }
    fn wake(&self, group: Group, request: *mut Request, reason: format::WakeReason) {
        self.with(group.generation, |live| {
            if live.side.mode() == Mode::Record
                && live.waiting.remove(&(request as usize)).is_some()
            {
                live.write_input(Frame::Wake {
                    gap: 0,
                    task: group.task,
                    reason,
                });
            }
        });
    }
    #[expect(
        clippy::unwrap_used,
        reason = "a replaying run holds its replayer and the peeked frame"
    )]
    fn wake_local(&self, group: Group, reason: format::WakeReason) {
        self.with(group.generation, |live| {
            if live.side.mode() == Mode::Record {
                live.write_input(Frame::Wake {
                    gap: 0,
                    task: group.task,
                    reason,
                });
            } else if matches!(live.turn(), Turn::Wake { task, reason: expected, .. } if task == group.task && expected == reason) {
                if let Some(rep) = live.side.replay() {
                    rep.next().unwrap();
                }
                live.schedule.last = live.schedule.events;
            } else {
                live.schedule_fault(None);
            }
        });
    }
    /// An external request is an input. Replay obtains it from CANCEL instead.
    fn cancel(&self, group: Group, source: Option<Group>) -> bool {
        if source.is_some_and(|s| s.same(group)) {
            return true;
        }
        self.with(group.generation, |live| {
            if live.side.mode() == Mode::Replay {
                return false;
            }
            live.write_input(Frame::Cancel {
                gap: 0,
                task: group.task,
            });
            true
        })
        .unwrap_or(true)
    }
    #[expect(
        clippy::unwrap_used,
        reason = "a replaying run holds its replayer and the peeked frame"
    )]
    fn consume_input(&self, group: Group) {
        self.with(group.generation, |live| {
            let Some(rep) = live.side.replay() else {
                return;
            };
            if matches!(rep.next().unwrap(), Frame::Turn { .. }) {
                live.schedule.sliced = false;
            }
            live.schedule.last = live.schedule.events;
        });
    }
}

impl Hooks for TapeHooks {
    fn source(&self, cell: &Cell, handle: u64) -> Option<(Provider, u64)> {
        let state = cell.lock();
        if state.generation != generation_of(handle) {
            return None;
        }
        let inner = state.live.as_ref()?.objects[ordinal_of(handle) - 1].inner?;
        Some((inner.provider, inner.handle))
    }

    #[expect(clippy::unwrap_used, reason = "an armed tape holds its live state")]
    fn net_rules(&self, cell: &Cell, handle: u64) -> u64 {
        let state = cell.lock();
        let live = state.live.as_ref().unwrap();
        let ordinal = ordinal_of(handle);
        match live.objects[ordinal - 1].inner {
            Some(inner) => inner.handle,
            None => live.replay_net_rules[&ordinal],
        }
    }

    fn exec_rules(
        &self,
        cell: &Cell,
        key: u64,
    ) -> Option<std::sync::Arc<hirsel_core_net::exec::ExecRules>> {
        let state = cell.lock();
        if state.generation != generation_of(key) {
            return None;
        }
        state
            .live
            .as_ref()?
            .exec_rules
            .get(&ordinal_of(key))
            .cloned()
    }

    #[expect(clippy::unwrap_used, reason = "an armed tape holds its live state")]
    fn narrow_exec(
        &self,
        cell: &'static Cell,
        parent: u64,
        inner: Option<u64>,
        rules: hirsel_core_net::exec::ExecRules,
    ) -> u64 {
        hirsel_rt_kernel::tasks::before_commit();
        let mut state = cell.lock();
        let generation = state.generation;
        let live = state.live.as_mut().unwrap();
        live.commit(
            super::schedule::task(cell),
            hirsel_rt_kernel::tasks::group_index,
        );
        let inner =
            live.objects[ordinal_of(parent) - 1]
                .inner
                .zip(inner)
                .map(|(source, handle)| Inner {
                    provider: source.provider,
                    handle,
                });
        let ordinal = live.objects.len() + 1;
        live.objects.push(Object {
            inner,
            open_resource: false,
        });
        live.exec_rules.insert(ordinal, std::sync::Arc::new(rules));
        handle(generation, ordinal)
    }

    #[expect(clippy::unwrap_used, reason = "an armed tape holds its live state")]
    fn narrow_net(&self, cell: &'static Cell, parent: u64, rules: u64) -> (u64, Group) {
        hirsel_rt_kernel::tasks::before_commit();
        let mut state = cell.lock();
        let generation = state.generation;
        let live = state.live.as_mut().unwrap();
        let task = super::schedule::task(cell);
        live.commit(task, hirsel_rt_kernel::tasks::group_index);
        let inner = live.objects[ordinal_of(parent) - 1]
            .inner
            .map(|source| Inner {
                provider: source.provider,
                handle: rules,
            });
        let ordinal = live.objects.len() + 1;
        if inner.is_none() {
            live.replay_net_rules.insert(ordinal, rules);
        }
        // A narrowed Net is a Net grant of its own: a value that carries it
        // snapshots its rules (docs/recording.md, "Snapshots"), on replay as
        // when recorded.
        let net = super::units::item_grants::CrossGrant::granted(GrantKind::Net as u8, vec![]);
        live.grants.insert(ordinal, net);
        live.objects.push(Object {
            inner,
            open_resource: false,
        });
        (handle(generation, ordinal), Group::root(cell, generation))
    }

    unsafe fn issue(&self, cell: &Cell, request: *mut Request, token: u64) -> Step {
        // SAFETY: the driver pins the request for this call.
        unsafe { issue_in(cell, &mut *request, token) }
    }
}

pub(super) struct Schedule {
    pub events: u64,
    pub last: u64,
    dispatched_at: u64,
    next_task: u64,
    chooser: format::Chooser,
    previous: Option<u64>,
    /// The running task ended a slice since the last dispatch. A recording
    /// writes it on the next `TURN`; a replay must arrive at that `TURN` the
    /// same way.
    sliced: bool,
}
impl Schedule {
    pub(super) fn chooser(&self) -> format::Chooser {
        self.chooser
    }
    pub fn new(chooser: format::Chooser) -> Self {
        Self {
            events: 0,
            last: 0,
            dispatched_at: 0,
            next_task: 1,
            chooser,
            previous: Some(0),
            sliced: false,
        }
    }

    pub fn at(&self, gap: u64) -> bool {
        self.last.checked_add(gap) == Some(self.events)
    }
}
impl Live {
    pub(super) fn schedule_fault(&mut self, ready: Option<usize>) {
        if self.fault.is_none() {
            let at = self.side.replay().map_or(1, |r| {
                if let Some(ready) = ready {
                    r.note_next(format_args!("choice unavailable, ready_tasks={ready}"));
                } else {
                    r.note_next(format_args!(
                        "scheduler cannot take frame at event {}",
                        self.schedule.events
                    ));
                }
                r.taken + 1
            });
            let f = Fault::Diverged(Divergence {
                at,
                kind: Mismatch::Schedule,
            });
            self.fault = Some(refuse(f));
            self.abort_replay(f, 0);
        }
    }

    /// The run is quiet with only connection waits and no take due: the
    /// next frame cannot be delivered (recording.md, "Replay verdicts").
    pub(super) fn idle_fault(&mut self) {
        if self.side.mode() != Mode::Replay || self.fault.is_some() {
            return;
        }
        let Some(rep) = self.side.replay() else {
            return;
        };
        let f = match rep.peek() {
            Ok(_) => {
                rep.note_next(format_args!(
                    "idle at event {}, every task waits on a connection",
                    self.schedule.events
                ));
                rep.diverged_next(Mismatch::Idle)
            }
            Err(stop) => stop,
        };
        self.fault = Some(refuse(f));
        self.abort_replay(f, 0);
    }

    pub(super) fn turn(&mut self) -> Turn {
        let Some(rep) = self.side.replay().filter(|_| self.fault.is_none()) else {
            return Turn::Fifo;
        };
        let event = if self.schedule.chooser == format::Chooser::Commit {
            Turn::Event(self.schedule.previous)
        } else {
            Turn::Fifo
        };
        let (gap, turn) = match rep.peek() {
            Ok(frame) => match *frame {
                Frame::Wait { gap, task } => (gap, Turn::Wait(task)),
                Frame::Turn { gap, task, slice } => {
                    if self.schedule.at(gap) && slice != self.schedule.sliced {
                        self.schedule_fault(None);
                        return Turn::Fifo;
                    }
                    (gap, Turn::Dispatch(task))
                }
                Frame::Grant { gap, .. } => (gap, Turn::Grant),
                Frame::End { gap, ref ending } => {
                    let turn = if matches!(ending, Ending::Deadlock { .. }) {
                        Turn::Deadlock
                    } else {
                        Turn::Finish
                    };
                    (gap, turn)
                }
                Frame::Wake { gap, task, reason } => (
                    gap,
                    Turn::Wake {
                        task,
                        reason,
                        before_event: self.schedule.events == self.schedule.dispatched_at,
                    },
                ),
                Frame::Cancel { gap, task } => (gap, Turn::Cancel(task)),
                Frame::Retired { gap, task, .. } => (gap, Turn::Retired(task)),
                Frame::Done { gap, task, .. } => (gap, Turn::Done(task)),
                Frame::Observe {
                    gap,
                    task,
                    phase,
                    point: format::TakePoint::Pump,
                    ..
                } => (gap, Turn::Observe(task, phase)),
                Frame::Take {
                    gap,
                    point: format::TakePoint::Pump,
                    ..
                } => (gap, Turn::Take),
                Frame::Choose { .. } if self.schedule.chooser == format::Chooser::Commit => {
                    return Turn::Event(None);
                }
                Frame::Choose { .. } => {
                    self.schedule_fault(None);
                    return Turn::Fifo;
                }
                _ => return event,
            },
            Err(f) => {
                self.fault = Some(refuse(f));
                self.abort_replay(f, 0);
                return Turn::Fifo;
            }
        };
        match self.schedule.last.checked_add(gap) {
            Some(position) if position > self.schedule.events => event,
            Some(position) if position == self.schedule.events => turn,
            None => {
                self.fault = Some(refuse(Fault::Corrupt));
                self.abort_replay(Fault::Corrupt, 0);
                Turn::Fifo
            }
            Some(_) => {
                self.schedule_fault(None);
                Turn::Fifo
            }
        }
    }

    /// An ISSUE shares exactly the same committer identity as a language event.
    /// A synchronous outcome then consumes one more position in the same turn.
    #[expect(
        clippy::unwrap_used,
        reason = "a replaying run holds its replayer and the peeked frame"
    )]
    pub(super) fn commit(&mut self, task: u64, index: impl FnOnce() -> u64) {
        if self.fault.is_some() {
            return;
        }
        if self.schedule.chooser == format::Chooser::Commit && self.schedule.previous != Some(task)
        {
            let index = index();
            if self.side.mode() == Mode::Record {
                self.write_input(Frame::Choose { gap: 0, index });
            } else {
                let Some(rep) = self.side.replay() else {
                    return;
                };
                match rep.peek() {
                    Ok(Frame::Choose {
                        gap,
                        index: recorded,
                    }) if self.schedule.at(*gap) && *recorded == index => {
                        rep.next().unwrap();
                        self.schedule.last = self.schedule.events;
                    }
                    Err(fault) => {
                        self.stop_replay(fault);
                        return;
                    }
                    _ => {
                        self.schedule_fault(None);
                        return;
                    }
                }
            }
            self.schedule.previous = Some(task);
        }
        self.schedule.events += 1;
    }

    pub(super) fn delivery(&mut self, task: u64) {
        self.schedule.events += 1;
        self.schedule.previous = Some(task);
    }

    #[expect(clippy::unreachable, reason = "a recording run holds its recorder")]
    pub(super) fn write_input(&mut self, mut frame: Frame) {
        if self.fault.is_some() {
            return;
        }
        let gap = self.schedule.events - self.schedule.last;
        match &mut frame {
            Frame::Wait { gap: g, .. }
            | Frame::Turn { gap: g, .. }
            | Frame::Grant { gap: g, .. }
            | Frame::Wake { gap: g, .. }
            | Frame::Cancel { gap: g, .. }
            | Frame::Retired { gap: g, .. }
            | Frame::Choose { gap: g, .. }
            | Frame::Done { gap: g, .. }
            | Frame::Observe { gap: g, .. } => *g = gap,
            _ => unreachable!(),
        }
        self.schedule.last = self.schedule.events;
        if let Some(rec) = self.side.record() {
            let _ = rec.frame(&frame);
        }
    }
}

pub(super) fn task(cell: &Cell) -> u64 {
    hirsel_rt_kernel::tasks::provider_group()
        .filter(|g| ptr::eq(g.cell(), cell))
        .map_or(0, |g| g.task)
}
pub(super) fn task_from_live() -> u64 {
    hirsel_rt_kernel::tasks::provider_group().map_or(0, |g| g.task)
}

pub(super) fn member(cell: &Cell, generation: u32) -> bool {
    match hirsel_rt_kernel::tasks::provider_group() {
        Some(group) => ptr::eq(group.cell(), cell) && group.generation == generation,
        None => !hirsel_rt_kernel::tasks::has_provider_task(),
    }
}

#[expect(
    clippy::unwrap_used,
    reason = "a replaying run holds its replayer and the peeked frame"
)]
pub(super) unsafe extern "C" fn wait(state: *mut u8, r: *mut Request, token: u64) -> Wait {
    // TLS sinks have only immediate frames in both modes.
    if secret::inline_sink(unsafe { (*r).operation }).is_some() {
        return Wait::default();
    }
    let cell = cell_of(state);
    // SAFETY: the driver pins this request for the entire operation.
    let h = unsafe { (*r).handle };
    let key = r as usize;
    let mut s = cell.lock();
    if s.generation != generation_of(h) {
        return Wait::default();
    }
    if unsafe { (*r).operation } == CLOSE_CALL {
        return Wait::default();
    }
    let generation = s.generation;
    let Some(live) = s.live.as_mut() else {
        return Wait::default();
    };
    if live.fault.is_some() {
        return Wait::default();
    }
    if !schedule::member(cell, generation) {
        let live = s.live.as_mut().unwrap();
        live.fault = Some(refuse(Fault::Diverged(Divergence {
            at: live.side.replay_ref().map_or(1, |r| r.taken + 1),
            kind: Mismatch::Schedule,
        })));
        return Wait::default();
    }
    let live = s.live.as_mut().unwrap();
    let task = schedule::task(cell);
    if live.side.mode() == Mode::Replay {
        if unsafe { is_close((*r).operation) && !ordered_close(&*r) } {
            return Wait::default();
        }
        if live.waiting.contains_key(&key) {
            return Wait {
                kind: WAIT_PARK,
                deadline_ns: 0,
            };
        }
        let Some(rep) = live.side.replay() else {
            return Wait::default();
        };
        let result = match rep.peek() {
            Ok(Frame::Wait { gap, task: t }) if *t == task && live.schedule.at(*gap) => {
                rep.next().unwrap();
                live.schedule.last = live.schedule.events;
                live.waiting.insert(key, task);
                return Wait {
                    kind: WAIT_PARK,
                    deadline_ns: 0,
                };
            }
            Ok(Frame::Choose { gap, .. })
                if live.schedule.chooser() == format::Chooser::Commit && live.schedule.at(*gap) =>
            {
                // This choice is checked by the issue's commit, after WAIT is ready.
                return Wait::default();
            }
            Ok(Frame::Observe {
                task: t,
                point: format::TakePoint::Operation,
                ..
            }) if *t == task => {
                return Wait::default();
            }
            Ok(Frame::Op { task: t, .. } | Frame::Issue { task: t, .. }) if *t == task => {
                return Wait::default();
            }
            Ok(_) => {
                rep.note_next(format_args!("WAIT task={task}"));
                rep.diverged_next(Mismatch::Schedule)
            }
            Err(f) => f,
        };
        live.fault = Some(refuse(result));
        live.abort_replay(result, unsafe { (*r).site });
        return Wait::default();
    }
    let inner = live.objects[ordinal_of(h) - 1].inner.unwrap();
    drop(s);
    // SAFETY: forward with the source's handle and restore the pinned request.
    let w = unsafe {
        (*r).handle = source_handle(&*r, inner);
        let w = if denial(&*r).is_some() {
            Wait::default()
        } else {
            (inner.provider.wait)(inner.provider.state, r, token)
        };
        (*r).handle = h;
        w
    };
    if w.kind != WAIT_READY {
        let mut s = cell.lock();
        let live = s.live.as_mut().unwrap();
        if live.waiting.insert(key, task).is_none() {
            live.write_input(Frame::Wait { gap: 0, task });
            if live.fault.is_some() {
                return Wait::default();
            }
        }
    }
    w
}
