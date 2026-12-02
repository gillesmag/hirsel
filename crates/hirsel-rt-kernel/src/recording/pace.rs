//! A recording's event clock between two locks of its state, in one word,
//! so a task counts an event or a take point, and asks whether its replay
//! has a frame due, on the word itself: no lock and no call to its owner.
use std::sync::atomic::{AtomicU64, Ordering};

/// The state's generation, how many events were committed and take points
/// reached since the unlock, and how many more events may pass before a
/// replay's poll has to read the stream. While the state is locked the word
/// is closed: nothing counts on it and every question goes to the state.
#[derive(Clone, Copy)]
pub struct Pace(pub u64);

impl Pace {
    pub const GENERATION: u32 = 32;
    /// An event commits on the pace.
    pub const EVENTS: u64 = 1 << 31;
    /// A take point counts on the pace.
    pub const REACHES: u64 = 1 << 30;
    /// The tape's chooser is FIFO.
    pub const FIFO: u64 = 1 << 29;
    /// The replay's next frame is a `TURN` that no event has passed: until
    /// the dispatcher takes it, `turn` is the plain event or its dispatch.
    pub const TURN: u64 = 1 << 28;
    pub const SLACK: u32 = 18;
    const COMMITTED: u32 = 8;
    /// The largest slack and event count. A longer quiet stretch is
    /// published again when this much of it has passed.
    pub const SPAN: u64 = (1 << 10) - 1;
    /// The tape is a replay.
    pub const REPLAY: u64 = 1 << 7;
    const REACHED: u64 = 0x7f;
    /// What locking leaves of a pace: its generation, chooser and mode.
    pub const CLOSE: u64 = !0 << Self::GENERATION | Self::FIFO | Self::REPLAY;

    /// No tape: nothing counts and nothing is due.
    pub fn idle(generation: u32) -> Self {
        Self(u64::from(generation) << Self::GENERATION | Self::SPAN << Self::SLACK)
    }

    fn slack(self) -> u64 {
        self.0 >> Self::SLACK & Self::SPAN
    }

    pub fn events(self) -> u64 {
        self.0 >> Self::COMMITTED & Self::SPAN
    }

    /// The take points reached since the last event.
    pub fn reached(self) -> u64 {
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

    /// The pace of the tape of `generation`, if the word is still its.
    #[inline]
    fn of(word: &AtomicU64, generation: u32) -> Option<Self> {
        let pace = Self(word.load(Ordering::Relaxed));
        ((pace.0 >> Self::GENERATION) as u32 == generation).then_some(pace)
    }

    /// Take `step` on the pace of the tape of `generation`, unless the state
    /// has to see it.
    #[inline]
    fn keep(word: &AtomicU64, generation: u32, step: fn(Self) -> Option<Self>) -> bool {
        let mut now = word.load(Ordering::Relaxed);
        while (now >> Self::GENERATION) as u32 == generation
            && let Some(next) = step(Self(now))
        {
            match word.compare_exchange_weak(now, next.0, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return true,
                Err(seen) => now = seen,
            }
        }
        false
    }

    /// Count an event on the pace. False: the state commits it.
    #[inline]
    pub(super) fn keep_event(word: &AtomicU64, generation: u32) -> bool {
        Self::keep(word, generation, Self::event)
    }

    /// Count a take point on the pace. False: the state counts it.
    #[inline]
    pub(super) fn keep_reach(word: &AtomicU64, generation: u32) -> bool {
        Self::keep(word, generation, Self::reach)
    }

    #[inline]
    pub(super) fn fifo(word: &AtomicU64, generation: u32) -> bool {
        Self::of(word, generation).is_some_and(|pace| pace.0 & Self::FIFO != 0)
    }

    /// Whether `turn` is the plain FIFO event: a FIFO tape with slack left has
    /// no frame due at this event, and a record has nothing to replay.
    #[inline]
    pub(super) fn plain_fifo(word: &AtomicU64, generation: u32) -> bool {
        Self::of(word, generation).is_some_and(|pace| pace.0 & Self::FIFO != 0 && pace.slack() != 0)
    }

    /// Whether a poll of this replay has to read the stream at this event.
    /// False once the tape ended.
    #[inline]
    pub(super) fn due(word: &AtomicU64, generation: u32) -> bool {
        Self::of(word, generation).is_some_and(|pace| pace.slack() == 0)
    }

    /// `due`, for a poll that a `TURN` passes like the plain event.
    #[inline]
    pub(super) fn due_before_turn(word: &AtomicU64, generation: u32) -> bool {
        Self::of(word, generation).is_some_and(|pace| pace.slack() == 0 && pace.0 & Self::TURN == 0)
    }

    #[inline]
    pub(super) fn replay(word: &AtomicU64, generation: u32) -> bool {
        Self::of(word, generation).is_some_and(|pace| pace.0 & Self::REPLAY != 0)
    }
}
