//! Exercise the real custody transitions with deterministic kernel schedules.
#![expect(
    clippy::unwrap_used,
    reason = "unit-check rig: a failed step fails the check"
)]
use super::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exit {
    Before,
    AtEntry,
    During,
    EarlyNote,
    Stalled,
}

struct Kernel {
    number_owner: Cell<u64>,
    calls: RefCell<Vec<(u64, i32)>>,
}

struct Image {
    kernel: Rc<Kernel>,
    id: u64,
    schedule: Exit,
    waitable: Cell<bool>,
    errno: Cell<i32>,
}

impl ChildIdentity for Image {
    fn wait(&self, flags: i32) -> io::Result<Option<Termination>> {
        assert_ne!(flags & libc::WNOHANG, 0, "blocking wait in finalization");
        if self.kernel.number_owner.get() != self.id {
            return Err(io::Error::from_raw_os_error(libc::ECHILD));
        }
        if !self.waitable.get() {
            return Ok(None);
        }
        if flags & libc::WNOWAIT == 0 {
            self.kernel.calls.borrow_mut().push((self.id, 0));
            self.kernel.number_owner.set(self.id + 1);
        }
        Ok(Some(Termination::Exited(23)))
    }

    fn kill_direct(&self) -> io::Result<()> {
        self.kernel
            .calls
            .borrow_mut()
            .push((self.id, -libc::SIGKILL));
        Ok(())
    }

    fn signal_group(&self, signal: Signal) -> io::Result<()> {
        if self.schedule == Exit::AtEntry {
            self.waitable.set(true);
        }
        self.kernel
            .calls
            .borrow_mut()
            .push((self.kernel.number_owner.get(), signal.number()));
        if self.schedule == Exit::During {
            self.waitable.set(true);
        }
        match self.errno.get() {
            0 => Ok(()),
            e => Err(io::Error::from_raw_os_error(e)),
        }
    }
}

fn launch(kernel: &Rc<Kernel>, id: u64, schedule: Exit) -> Child<Image> {
    Child {
        identity: Image {
            kernel: kernel.clone(),
            id,
            schedule,
            waitable: Cell::new(schedule == Exit::Before),
            errno: Cell::new(0),
        },
        lease: Arc::new(Lease {
            id,
            released: AtomicBool::new(false),
        }),
        phase: Phase::Owned(None),
        exit_hint: false,
        waiter: None,
        rollback: None,
    }
}

pub fn check_custody_schedules() {
    for schedule in [
        Exit::Before,
        Exit::AtEntry,
        Exit::During,
        Exit::EarlyNote,
        Exit::Stalled,
    ] {
        let kernel = Rc::new(Kernel {
            number_owner: Cell::new(1),
            calls: RefCell::default(),
        });
        let mut old = launch(&kernel, 1, schedule);
        let _ = old.observe().unwrap();
        old.signal(Signal::Term).unwrap();
        // NOTE_EXIT or registration ESRCH is only a hint. A premature probe owes
        // a timer recheck even when there will never be another readiness event.
        old.exit_hint = darwin_watch_hint(if schedule == Exit::Stalled {
            Err(io::Error::from_raw_os_error(libc::ESRCH))
        } else {
            Ok(())
        })
        .unwrap();
        if !old.exit_hint {
            exit_event(std::slice::from_mut(&mut old), 1);
        }
        assert_eq!(
            old.advance(false).unwrap(),
            matches!(schedule, Exit::Stalled | Exit::EarlyNote)
        );
        old.identity.waitable.set(true);
        assert!(!old.advance(false).unwrap());
        for _ in 0..2 {
            assert_eq!(old.observe().unwrap(), Some(Termination::Exited(23)));
        }
        old.lease.released.store(true, Ordering::Release);
        old.advance(false).unwrap();
        assert!(matches!(old.phase, Phase::Retired));
        assert_eq!(
            *kernel.calls.borrow(),
            [(1, libc::SIGTERM), (1, libc::SIGKILL), (1, 0)]
        );
        let mut new = launch(&kernel, 2, Exit::Stalled);
        // Same numeric target, different ordinal. Late exit, release and timer
        // from the old launch cannot wake or signal the replacement.
        exit_event(std::slice::from_mut(&mut new), 1);
        assert!(!new.exit_hint);
        old.advance(true).unwrap();
        assert!(old.signal(Signal::Term).is_err());
        assert_eq!(kernel.calls.borrow().len(), 3);
        new.identity.errno.set(libc::EPERM);
        assert_eq!(
            new.signal(Signal::Term).unwrap_err().raw_os_error(),
            Some(libc::EPERM)
        );
        assert!(new.advance(true).unwrap());
        new.identity.waitable.set(true);
        assert!(!new.advance(true).unwrap());
        assert!(matches!(new.phase, Phase::Retired));
        assert_eq!(
            &kernel.calls.borrow()[3..],
            [
                (2, libc::SIGTERM),
                (2, libc::SIGKILL),
                (2, -libc::SIGKILL),
                (2, 0)
            ]
        );
    }
    let kernel = Rc::new(Kernel {
        number_owner: Cell::new(1),
        calls: RefCell::default(),
    });
    let mut pending = launch(&kernel, 1, Exit::Stalled);
    pending.phase = Phase::Pending;
    assert!(pending.advance(false).unwrap());
    assert_eq!(*kernel.calls.borrow(), [(1, -libc::SIGKILL)]);
    pending.identity.waitable.set(true);
    pending.advance(false).unwrap();
    assert_eq!(
        *kernel.calls.borrow(),
        [(1, -libc::SIGKILL), (1, libc::SIGKILL), (1, 0)]
    );
}
