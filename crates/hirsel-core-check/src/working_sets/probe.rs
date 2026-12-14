use super::*;
use std::sync::atomic::AtomicBool;

static PROBING: AtomicBool = AtomicBool::new(false);

pub(crate) fn probing() -> bool {
    PROBING.load(Ordering::Relaxed)
}

/// The fix worker and editor run one check at a time, including their body workers.
pub(crate) fn probe<T>(run: impl FnOnce() -> T) -> T {
    assert!(!workspace() && !building_dev() && !probing());
    struct Probe {
        prior: (SetId, u64),
        id: SetId,
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            release(&|owner, _| owner == self.id);
            ACTIVE.store(self.prior.0.0, Ordering::Relaxed);
            REQUEST.store(self.prior.1, Ordering::Relaxed);
            PROBING.store(false, Ordering::Relaxed);
        }
    }

    let prior = current();
    let id = {
        let mut sets = sets();
        sets.next += 1;
        SetId(sets.next)
    };
    let _probe = Probe { prior, id };
    PROBING.store(true, Ordering::Relaxed);
    ACTIVE.store(id.0, Ordering::Relaxed);
    REQUEST.store(prior.1, Ordering::Relaxed);
    with_mode(Mode::Resident, run)
}
