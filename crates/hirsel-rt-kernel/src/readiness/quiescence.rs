//! Quiescence across the units of one run (FAIL-15, core.md Cells).
//!
//! `clock.idle` answers, and an empty `provide.next` is answered `None`, once
//! every task in every unit of the run waits on something inside the run: a
//! channel, a connection between its units, or a cell. A wait on anything
//! outside it (a host provider, a real socket, a sync's ready to come) keeps
//! its unit active. The run's view counts its active members: each unit's
//! scheduler, and each helper from its spawn until its end is published. A
//! scheduler with only inside waits counts itself quiet while it idles, and
//! the member that brings the count to zero decides for the whole run: it
//! wakes the run's idle waits, or, with none to wake and no unit waiting on a
//! connection, stops the run with Deadlock. A connection wait is never called
//! a deadlock: with one, the run is Idle, and parks unless it replays, where
//! only the stream could deliver an arrival (recording.md, "Replay
//! verdicts"). Any ready pushed to a quiet member makes it active again before
//! its scheduler wakes, so no decision is taken past an arrival.
//!
//! A replayed helper stream is a run of its own (units_lang::replay): each
//! unit replays from its own stream, where another unit's arrivals are takes.
use super::SchedulerWake;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU8, AtomicUsize, Ordering::SeqCst, fence},
};

pub struct RunView {
    /// Members not quiet.
    active: AtomicUsize,
    /// Quiet members with a task waiting on a connection.
    conn: AtomicUsize,
    /// One decision at a time; its readies are pushed before the next.
    deciding: Mutex<()>,
    /// The address of the pool execution every Unit on this view runs for.
    execution: AtomicUsize,
}

/// A member's state, on its `Readies`.
#[derive(Default)]
pub struct Quiet(AtomicU8);
const ACTIVE: u8 = 0;
const QUIET: u8 = 1;
const QUIET_CONN: u8 = 2;

pub enum Decision {
    /// Something woke or arrived: run on.
    Run,
    Park,
    Deadlock,
    /// Every member is quiet and some task waits on a connection.
    Idle,
}

impl RunView {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            active: AtomicUsize::new(0),
            conn: AtomicUsize::new(0),
            deciding: Mutex::new(()),
            execution: AtomicUsize::new(0),
        })
    }

    /// A pool Unit joins this view. A helper inherits both its spawner's
    /// view and its execution, so all members name the same one.
    pub fn adopt(&self, execution: usize) {
        let previous = self
            .execution
            .swap(execution, std::sync::atomic::Ordering::Relaxed);
        debug_assert!(previous == 0 || previous == execution);
    }

    pub fn execution(&self) -> usize {
        self.execution.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn tag(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    fn leave(&self) {
        // The last active member leaves while the rest are quiet: wake them
        // all, so the last to quiet again decides (token 0 is no operation's).
        if self.active.fetch_sub(1, SeqCst) == 1 {
            super::wake_run_view(self);
        }
    }
}

/// An active member of a run that is not a scheduler: a helper from its
/// spawn until its end is published.
pub struct Member(Arc<RunView>);
impl Member {
    pub fn of(view: Arc<RunView>) -> Self {
        view.active.fetch_add(1, SeqCst);
        Self(view)
    }
    pub fn view(&self) -> Arc<RunView> {
        self.0.clone()
    }

    /// Transfer the active count to a helper ledger that pins this same view.
    pub(super) fn hand_over(self, view: &RunView) {
        debug_assert!(std::ptr::eq(&*self.0, view));
        let member = std::mem::ManuallyDrop::new(self);
        // SAFETY: the suppressed destructor is the only other reader. This
        // releases the pin and leaves the active count with the ledger.
        drop(unsafe { std::ptr::read(&member.0) });
    }

    pub(super) fn from_helper(view: Arc<RunView>) -> Self {
        Self(view)
    }
}
impl Drop for Member {
    fn drop(&mut self) {
        self.0.leave();
    }
}

impl Quiet {
    #[inline]
    pub fn wake(&self, view: &RunView) {
        fence(SeqCst);
        if self.0.load(SeqCst) != ACTIVE {
            self.unquiet(view);
        }
    }

    pub fn unquiet(&self, view: &RunView) {
        if self.0.load(SeqCst) == ACTIVE {
            return;
        }
        // Count the member active BEFORE publishing ACTIVE so a concurrent
        // `decide` or waking scheduler can never observe ACTIVE and subtract
        // this member's count before the increment lands.
        view.active.fetch_add(1, SeqCst);
        match self.0.swap(ACTIVE, SeqCst) {
            ACTIVE => view.leave(),
            QUIET_CONN => {
                view.conn.fetch_sub(1, SeqCst);
            }
            _ => {}
        }
    }

    /// Decide while this scheduler has only inside waits. Check for a posted
    /// arrival after publishing quiet and before leaving the active count: a
    /// member that has work never counts itself out, so no other member can
    /// be last while it runs on.
    pub fn decide(&self, view: &RunView, conn: bool, posted: &SchedulerWake) -> Decision {
        if conn {
            view.conn.fetch_add(1, SeqCst);
        }
        self.0.store(if conn { QUIET_CONN } else { QUIET }, SeqCst);
        fence(SeqCst);
        if posted.has_pending() {
            // Take the quiet back. A publisher that saw it already added
            // to `view.active` before swapping to ACTIVE; drop that second count.
            match self.0.swap(ACTIVE, SeqCst) {
                ACTIVE => {
                    view.active.fetch_sub(1, SeqCst);
                }
                QUIET_CONN => {
                    view.conn.fetch_sub(1, SeqCst);
                }
                _ => {}
            }
            return Decision::Run;
        }
        let last = view.active.fetch_sub(1, SeqCst) == 1;
        if !last {
            return Decision::Park;
        }
        let _one = view.deciding.lock().unwrap_or_else(|e| e.into_inner());
        if self.0.load(SeqCst) == ACTIVE
            || view.active.load(SeqCst) != 0
            || posted.has_pending()
            || super::any_pending_in_view(view)
        {
            return Decision::Run;
        }
        if crate::cell::quiesce(crate::cell::Scope::Run(view.tag())) {
            Decision::Run
        } else if view.conn.load(SeqCst) == 0 {
            Decision::Deadlock
        } else {
            Decision::Idle
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Joined;
    use crate::readiness::Readies;
    use crate::unit::UnitKey;

    /// A member that finds a ready already posted runs on without ever
    /// leaving the active count, so the next member to go quiet is not the
    /// last one and never stops the run as a deadlock.
    #[test]
    fn a_member_with_a_posted_ready_keeps_the_run_out_of_deadlock() {
        let view = RunView::new();
        let members = [Member::of(view.clone()), Member::of(view.clone())];
        let a = Readies::standalone(UnitKey::NONE, Some(view.clone()));
        let b = Readies::standalone(UnitKey::NONE, Some(view.clone()));
        // B posts to A while A is still active; then each goes idle in turn.
        a.push(1);
        assert!(matches!(a.quiet.decide(&view, false, &a), Decision::Run));
        assert!(matches!(b.quiet.decide(&view, false, &b), Decision::Park));
        // B stays quiet: its member's count is already given up.
        std::mem::forget(members);
    }

    /// An outside publisher that has already posted a ready to a quiet member
    /// but has not yet incremented the run's active count (delayed between
    /// `Quiet::wake`'s load and `unquiet`'s count) must not let the last
    /// active member stop the run as a deadlock.
    #[test]
    fn an_outside_publisher_in_flight_keeps_the_run_out_of_deadlock() {
        let view = RunView::new();
        let members = [Member::of(view.clone()), Member::of(view.clone())];
        let a = crate::readiness::Registered::new(Readies::standalone(
            UnitKey::NONE,
            Some(view.clone()),
        ));
        let b = crate::readiness::Registered::new(Readies::standalone(
            UnitKey::NONE,
            Some(view.clone()),
        ));
        assert!(matches!(
            a.waiter().quiet.decide(&view, false, a.waiter()),
            Decision::Park
        ));
        // Outside publisher posts a ready to A and is delayed before `unquiet`.
        a.waiter().enqueue(1);
        assert!(matches!(
            b.waiter().quiet.decide(&view, false, b.waiter()),
            Decision::Run
        ));
        b.waiter().quiet.unquiet(&view);
        a.waiter().quiet.unquiet(&view);
        drop(members);
    }

    /// While another active member publishes to A, A's decide must never
    /// observe active == 0 (which would falsely quiesce served ports or
    /// declare Deadlock), and active/conn counts stay exact afterwards.
    #[test]
    #[expect(clippy::panic, reason = "a test fails by panicking")]
    fn concurrent_publisher_never_lets_decide_see_zero_active() {
        use std::sync::atomic::{AtomicBool, Ordering};
        for conn in [false, true] {
            let view = RunView::new();
            let _m_a = Member::of(view.clone());
            let _m_b = Member::of(view.clone());
            let a = Readies::standalone(UnitKey::NONE, Some(view.clone()));
            let done = Arc::new(AtomicBool::new(false));
            let a_pub = a.clone();
            let done_pub = done.clone();
            let publisher = std::thread::spawn(move || {
                while !done_pub.load(Ordering::Relaxed) {
                    a_pub.publish_port_ready(true);
                }
            });
            for _ in 0..500_000 {
                a.begin_port_drain();
                match a.quiet.decide(&view, conn, &a) {
                    Decision::Run | Decision::Park => a.quiet.unquiet(&view),
                    Decision::Deadlock => {
                        done.store(true, Ordering::Relaxed);
                        #[expect(
                            clippy::disallowed_methods,
                            reason = "the test fails on the line below either way"
                        )]
                        let _ = publisher.join();
                        panic!("false Deadlock while second member is active (conn={conn})");
                    }
                    Decision::Idle => {
                        done.store(true, Ordering::Relaxed);
                        #[expect(
                            clippy::disallowed_methods,
                            reason = "the test fails on the line below either way"
                        )]
                        let _ = publisher.join();
                        panic!("false Idle while second member is active (conn={conn})");
                    }
                }
            }
            done.store(true, Ordering::Relaxed);
            publisher.joined();
            a.quiet.unquiet(&view);
            assert_eq!(
                view.active.load(SeqCst),
                2,
                "active count drifted (conn={conn})"
            );
            assert_eq!(
                view.conn.load(SeqCst),
                0,
                "conn count drifted (conn={conn})"
            );
        }
    }
}
