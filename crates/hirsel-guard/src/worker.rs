//! What an [`crate::in_order_on`] worker takes from the thread that started
//! it: a share of that thread's jobs, so a pool started inside a pool's task
//! splits the jobs with its siblings instead of each taking all of them, and
//! its output sink ([`crate::output`]), so a captured request's workers print
//! into its capture.
use std::cell::Cell;

thread_local! {
    /// This thread's share of [`crate::jobs`]; 0 on a thread no pool started.
    static SHARE: Cell<usize> = const { Cell::new(0) };
}

/// This thread's share of the jobs, when a pool started it.
pub(crate) fn share() -> Option<usize> {
    Some(SHARE.get()).filter(|&share| share > 0)
}

/// Run `work` on this thread with at most `share` jobs (at least one) for
/// nested pools, restoring the thread's previous share on exit.
pub fn with_job_share<T>(share: usize, work: impl FnOnce() -> T) -> T {
    struct Restore(usize);
    impl Drop for Restore {
        fn drop(&mut self) {
            SHARE.set(self.0);
        }
    }
    let share = share.max(1);
    let prev = SHARE.get();
    let next = if prev > 0 { prev.min(share) } else { share };
    let _restore = Restore(SHARE.replace(next));
    work()
}

/// Run an in-process compiler request on its admitted thread. Nested walks and
/// emitters reuse that thread's stack, as they do in a one-job service worker.
pub fn with_one_job<T>(work: impl FnOnce() -> T) -> T {
    with_job_share(1, work)
}

/// What the workers of a pool inherit from the thread starting it.
pub(crate) struct Inherited {
    share: usize,
    sink: Option<crate::output::Sink>,
}

impl Inherited {
    /// For `threads` workers started here: each takes an equal part of this
    /// thread's jobs, and at least one.
    pub(crate) fn here(threads: usize) -> Self {
        Self {
            share: (crate::jobs() / threads).max(1),
            sink: crate::output::sink(),
        }
    }

    /// Run `work` on a worker with what it inherits.
    pub(crate) fn enter<T>(&self, work: impl FnOnce() -> T) -> T {
        SHARE.set(self.share);
        crate::output::within(self.sink.clone(), work)
    }
}
