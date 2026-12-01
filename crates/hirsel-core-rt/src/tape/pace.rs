//! A tape's cell, and the pace it publishes at each unlock of its state: the
//! word a task counts an event or a take point on, and asks whether its
//! replay has a frame due, without the lock.
use super::*;
use hirsel_rt_kernel::recording::pace::Pace;
use std::sync::atomic::{AtomicU64, Ordering};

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

    /// Whether `Live::turn` is the plain FIFO event, read on the pace: a
    /// FIFO tape with slack left has no frame due at this event, and a
    /// record has nothing to replay. So a poll needs no lock.
    #[inline]
    pub(super) fn plain_fifo(&self, generation: u32) -> bool {
        let pace = self.pace.load(Ordering::Relaxed);
        (pace >> Pace::GENERATION) as u32 == generation
            && pace & Pace::FIFO != 0
            && pace >> Pace::SLACK & Pace::SPAN != 0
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
}
