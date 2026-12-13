use std::cell::Cell;

thread_local! {
    static SHARE: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn share() -> Option<usize> {
    Some(SHARE.get()).filter(|&share| share > 0)
}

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

pub fn with_one_job<T>(work: impl FnOnce() -> T) -> T {
    with_job_share(1, work)
}

pub(crate) struct Inherited {
    share: usize,
    sink: Option<crate::output::Sink>,
}

impl Inherited {
    pub(crate) fn here(threads: usize) -> Self {
        Self {
            share: (crate::jobs() / threads).max(1),
            sink: crate::output::sink(),
        }
    }

    pub(crate) fn enter<T>(&self, work: impl FnOnce() -> T) -> T {
        SHARE.set(self.share);
        crate::output::within(self.sink.clone(), work)
    }
}

/// New workers belong to the same scope as their parents. The scope joins
/// them even if the worker that released them has already finished.
pub(crate) fn start<'s>(
    scope: &'s std::thread::Scope<'s, '_>,
    stack: usize,
    work: &'s (impl Fn(&dyn Fn() -> std::io::Result<()>) + Sync),
) -> std::io::Result<std::thread::ScopedJoinHandle<'s, ()>> {
    std::thread::Builder::new()
        .name("hirsel-job".into())
        .stack_size(stack)
        .spawn_scoped(scope, move || work(&|| start(scope, stack, work).map(drop)))
        .inspect_err(|error| {
            if super::spawn_hit_limit(stack, error) {
                super::exhausted(stack);
            }
        })
}
