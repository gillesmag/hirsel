use crate::readiness::arms::ReadyArm;
use crate::tasks::{
    Scheduler,
    ready::{ready_scratch_bytes, release_ready_scratch},
};
use std::cell::Cell;

thread_local! {
    // Each dispatch returns both buffers empty after applying this run's captured tokens.
    static TOKENS: Cell<Vec<u64>> = const { Cell::new(Vec::new()) };
    static ARMS: Cell<Vec<ReadyArm>> = const { Cell::new(Vec::new()) };
}

#[cfg(feature = "record")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WakePhase {
    Cancellation,
    Readiness,
}

impl Scheduler {
    /// One scheduler turn's wakes, before any pop: cancellation requests, then
    /// readiness, then expired timers.
    ///
    /// A cancellation request takes effect at its CANCEL event, which the
    /// requesting task emitted before this turn. A ready takes effect at the
    /// turn that takes it: that is the wake's moment (REPLAY-SPEC section 3,
    /// step 3), wherever and whenever `hirsel_core_ready` was called. So every
    /// request recorded before the turn precedes every ready taken at it, and a
    /// cancel and a ready pending together (with or without events between
    /// them) resolve to the cancellation: W fails Cancelled with no issue, I
    /// aborts with Cancel. The order is a function of the recorded events and
    /// the turn, so replay reproduces it. A ready taken at an earlier turn has
    /// already woken the operation, and a later request applies at the task's
    /// next cancellation point (CONC-7). Readiness before timers is the network
    /// rule that readiness wins a tie with a deadline.
    /// # Safety
    /// Called by the run's dispatcher while no task runs; the scheduler owns its tasks and their
    /// parked operation frames for the turn.
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub unsafe fn take_wakes(&mut self, net_timeout_ns: Option<u64>) {
        // SAFETY: this scheduler owns its tasks and their parked operation frames for the turn.
        unsafe {
            #[cfg(feature = "record")]
            self.take_tape_inputs(WakePhase::Cancellation);
            self.poll_arrivals_and_cancels(net_timeout_ns);
            #[cfg(feature = "record")]
            self.take_tape_inputs(WakePhase::Readiness);
            // NET-20: a shared receive's note is published here, after the
            // poll and before this turn's wakes. A replay applies the notes
            // the stream holds at this position, then the inputs after them.
            let shared = &raw mut self.shared;
            #[cfg(feature = "record")]
            while (*shared).publish(self.tape) && self.tape.is_some_and(|group| group.replaying()) {
                self.take_tape_inputs(WakePhase::Readiness);
            }
            #[cfg(not(feature = "record"))]
            (*shared).publish();
            if let Some(mut tokens) = self.readies.capture(|| TOKENS.take()) {
                let mut captured = ARMS.take();
                self.parked.capture(tokens.drain(..), &mut captured);
                for ready in captured.drain(..) {
                    #[cfg(any(feature = "unit-check", feature = "testing"))]
                    if let Some(script) = &self.script {
                        script.pause(crate::schedule_script::PausePoint::ReadinessTaken {
                            token: ready.token(),
                        });
                    }
                    self.apply_ready(ready);
                }
                let budget = ready_scratch_bytes();
                release_ready_scratch(&mut tokens, budget / 2);
                release_ready_scratch(&mut captured, budget);
                TOKENS.set(tokens);
                ARMS.set(captured);
            }
            self.take_timers();
        }
    }
}
