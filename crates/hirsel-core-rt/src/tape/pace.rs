//! A tape's cell, and its event clock between two locks of its state, in
//! one word, so a task counts an event or a take point, and asks whether its
//! replay has a frame due, without the lock.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// The state's generation, how many events were committed and take points
/// reached since the unlock, and how many more events may pass before a
/// replay's poll has to read the stream. While the state is locked the word
/// is closed: nothing counts on it and every question goes to the state.
#[derive(Clone, Copy)]
pub(super) struct Pace(u64);

impl Pace {
    const GENERATION: u32 = 32;
    /// An event commits on the pace.
    const EVENTS: u64 = 1 << 31;
    /// A take point counts on the pace.
    const REACHES: u64 = 1 << 30;
    /// The tape's chooser is FIFO.
    const FIFO: u64 = 1 << 29;
    /// The replay's next frame is a `TURN` that no event has passed: until
    /// the dispatcher takes it, `turn` is the plain event or its dispatch.
    const TURN: u64 = 1 << 28;
    const SLACK: u32 = 18;
    const COMMITTED: u32 = 8;
    /// The largest slack and event count. A longer quiet stretch is
    /// published again when this much of it has passed.
    const SPAN: u64 = (1 << 10) - 1;
    /// The tape is a replay.
    const REPLAY: u64 = 1 << 7;
    const REACHED: u64 = 0x7f;
    /// What locking leaves of a pace: its generation, chooser and mode.
    const CLOSE: u64 = !0 << Self::GENERATION | Self::FIFO | Self::REPLAY;

    /// No tape: nothing counts and nothing is due.
    fn idle(generation: u32) -> Self {
        Self(u64::from(generation) << Self::GENERATION | Self::SPAN << Self::SLACK)
    }

    fn generation(self) -> u32 {
        (self.0 >> Self::GENERATION) as u32
    }

    fn slack(self) -> u64 {
        self.0 >> Self::SLACK & Self::SPAN
    }

    fn events(self) -> u64 {
        self.0 >> Self::COMMITTED & Self::SPAN
    }

    /// The take points reached since the last event.
    fn reached(self) -> u64 {
        self.0 & Self::REACHED
    }

    /// One more event, which starts a new take-point count.
    fn event(self) -> Option<Self> {
        (self.0 & Self::EVENTS != 0 && self.slack() != 0)
            .then(|| Self((self.0 & !Self::REACHED) - (1 << Self::SLACK) + (1 << Self::COMMITTED)))
    }

    fn reach(self) -> Option<Self> {
        (self.0 & Self::REACHES != 0 && self.reached() != Self::REACHED).then(|| Self(self.0 + 1))
    }
}

impl Live {
    /// The pace a task keeps until this state is next locked. An event
    /// commits there when `commit` would only count it; a take point counts
    /// there when the tape records or replays.
    fn pace(&self, generation: u32) -> Pace {
        let events = self.fault.is_none() && self.schedule.chooser() != format::CHOOSER_COMMIT;
        let reaches = self.recording() || self.replaying();
        let fifo = self.schedule.chooser() == format::CHOOSER_FIFO;
        let replay = self.mode == Mode::Replay;
        Pace(
            u64::from(generation) << Pace::GENERATION
                | u64::from(events) * Pace::EVENTS
                | u64::from(reaches) * Pace::REACHES
                | u64::from(fifo) * Pace::FIFO
                | u64::from(self.turn_ahead()) * Pace::TURN
                | u64::from(replay) * Pace::REPLAY
                | self.slack().min(Pace::SPAN) << Pace::SLACK,
        )
    }

    /// Whether this replay's next frame is a `TURN` at or after this event.
    fn turn_ahead(&self) -> bool {
        self.replaying()
            && matches!(
                self.replayer.as_ref().unwrap().lookahead,
                Some(Frame::Turn { gap, .. })
                    if self.schedule.last.checked_add(gap).is_some_and(|at| at >= self.schedule.events)
            )
    }

    /// The events and take points a pace counted, as `commit` and `reach`
    /// count them one by one.
    fn fold(&mut self, pace: Pace) {
        self.schedule.events += pace.events();
        if pace.reached() != 0 {
            self.fresh_takes();
            self.takes.count += pace.reached();
        }
    }

    /// How many events a replay can commit before a poll has to read the
    /// stream. Until then `turn` returns its plain event, and no refund
    /// `TAKE` or `RETIRED` is due. Zero while the next frame is unread, so
    /// the first poll after a frame is taken reads the next one.
    fn slack(&self) -> u64 {
        if !self.replaying() {
            return u64::MAX;
        }
        let gap = match self.replayer.as_ref().unwrap().lookahead {
            None => return 0,
            Some(
                Frame::Wait { gap, .. }
                | Frame::Turn { gap, .. }
                | Frame::Grant { gap, .. }
                | Frame::End { gap, .. }
                | Frame::Wake { gap, .. }
                | Frame::Cancel { gap, .. }
                | Frame::Retired { gap, .. }
                | Frame::Done { gap, .. }
                | Frame::Observe { gap, .. }
                | Frame::Take { gap, .. },
            ) => gap,
            Some(Frame::Choose { .. }) if self.schedule.chooser() != format::CHOOSER_COMMIT => {
                return 0;
            }
            Some(_) => return u64::MAX,
        };
        self.schedule
            .last
            .checked_add(gap)
            .map_or(0, |position| position.saturating_sub(self.schedule.events))
    }
}

/// One slot of the table. Cells are never freed; a reused cell has a new
/// generation, so a handle from its earlier tape stays ended.
pub struct Cell {
    pub(super) state: Mutex<State>,
    /// The tape's `Pace` since the state's last unlock.
    pub(super) pace: AtomicU64,
    pub(super) provider: Provider,
    pub(super) hooks: &'static dyn dispatch::Hooks,
}

// SAFETY: the cell's mutable state is behind its mutex; the provider's state
// pointer is the cell itself and its callbacks are plain functions.
unsafe impl Sync for Cell {}
unsafe impl Send for Cell {}

/// The cell's state, locked. Locking closes the cell's pace and folds what
/// it counted into the state; unlocking publishes a new pace. So the state
/// is exact whenever it is read, and no change to it leaves the pace stale.
pub(super) struct Locked<'a> {
    pace: &'a AtomicU64,
    state: std::sync::MutexGuard<'a, State>,
}

impl std::ops::Deref for Locked<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        &self.state
    }
}

impl std::ops::DerefMut for Locked<'_> {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.state
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        let generation = self.state.generation;
        let pace = match &self.state.live {
            Some(live) => live.pace(generation),
            None => Pace::idle(generation),
        };
        self.pace.store(pace.0, Ordering::Relaxed);
    }
}

impl Cell {
    pub(super) fn new_pace() -> AtomicU64 {
        AtomicU64::new(Pace::idle(0).0)
    }

    pub(super) fn lock(&self) -> Locked<'_> {
        let mut state = self.state.lock().unwrap();
        let pace = Pace(self.pace.fetch_and(Pace::CLOSE, Ordering::Relaxed));
        if let Some(live) = state.live.as_mut() {
            live.fold(pace);
        }
        Locked {
            pace: &self.pace,
            state,
        }
    }

    fn pace_of(&self, generation: u32) -> Option<Pace> {
        let pace = Pace(self.pace.load(Ordering::Relaxed));
        (pace.generation() == generation).then_some(pace)
    }

    /// Take `step` on the pace of the tape of `generation`, unless the state
    /// has to see it.
    fn keep_pace(&self, generation: u32, step: fn(Pace) -> Option<Pace>) -> bool {
        let mut now = self.pace.load(Ordering::Relaxed);
        while Pace(now).generation() == generation
            && let Some(next) = step(Pace(now))
        {
            match self
                .pace
                .compare_exchange_weak(now, next.0, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return true,
                Err(seen) => now = seen,
            }
        }
        false
    }

    /// Count an event on the pace. False: `commit` takes it.
    pub(super) fn pace_event(&self, generation: u32) -> bool {
        self.keep_pace(generation, Pace::event)
    }

    /// Count a take point on the pace. False: the state counts it.
    pub(super) fn pace_reach(&self, generation: u32) -> bool {
        self.keep_pace(generation, Pace::reach)
    }

    pub(super) fn pace_fifo(&self, generation: u32) -> bool {
        self.pace_of(generation)
            .is_some_and(|pace| pace.0 & Pace::FIFO != 0)
    }

    /// Whether a poll of this replay has to read the stream at this event.
    /// False once the tape ended.
    pub(super) fn pace_due(&self, generation: u32) -> bool {
        self.pace_of(generation)
            .is_some_and(|pace| pace.slack() == 0)
    }

    /// `pace_due`, for a poll that a `TURN` passes like the plain event.
    pub(super) fn pace_due_before_turn(&self, generation: u32) -> bool {
        self.pace_of(generation)
            .is_some_and(|pace| pace.slack() == 0 && pace.0 & Pace::TURN == 0)
    }

    pub(super) fn pace_replay(&self, generation: u32) -> bool {
        self.pace_of(generation)
            .is_some_and(|pace| pace.0 & Pace::REPLAY != 0)
    }
}
