use super::*;
use hirsel_core_ids::ContentHash;
use hirsel_rt_host::entry::ServingExecution as _;
use hirsel_rt_host::runner_bindings::Installed;
use hirsel_rt_host::runner_bindings::RunnerOperands;
use hirsel_rt_kernel::Context;
use hirsel_rt_kernel::run_stop::Execution;
use std::ffi::c_void;
use std::io;
use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::ptr::null_mut;
use std::sync::Arc;

struct Table(u8);

impl Installed for Table {
    fn handoff(&self) -> (usize, ContentHash) {
        (0, ContentHash([self.0; 32]))
    }

    unsafe fn take(&self, _: *mut Context, _: *mut c_void, _: u64) -> u8 {
        0
    }

    unsafe fn invoke(
        &self,
        _: &Execution,
        _: *mut Context,
        _: *mut c_void,
        _: u64,
        _: RunnerOperands,
    ) -> u8 {
        unreachable!()
    }
}

fn serves(execution: &Execution, id: u64, table: &Arc<dyn Installed>) -> bool {
    dispatch(execution, id).is_some_and(|found| std::ptr::addr_eq(found, Arc::as_ptr(table)))
}

/// A contained serving Execution and the peer ends of its front and control sockets.
fn serving() -> (Arc<Execution>, [UnixStream; 2]) {
    let (front, front_peer) = UnixStream::pair().unwrap();
    let (control, control_peer) = UnixStream::pair().unwrap();
    let execution = Arc::new(Execution::contained());
    execution
        .install_serving_startup(Arc::new(
            hirsel_rt_host::entry::ServingStartup::new(
                front,
                control,
                std::num::NonZeroU64::new(1).unwrap(),
                &hirsel_core_ids::launch::Metadata::source("test", 1, false),
            )
            .unwrap(),
        ))
        .unwrap();
    (execution, [front_peer, control_peer])
}

/// The 10:00Z lease ruling: one current and one staged generation, no dispatch to
/// the candidate before the cut, and an abandoned candidate leaves OLD serving.
#[test]
fn staged_generation_dispatches_only_after_publication() {
    let (execution, _peers) = serving();
    let old: Arc<dyn Installed> = Arc::new(Table(1));
    let new: Arc<dyn Installed> = Arc::new(Table(1));
    let stage = |table: &Arc<dyn Installed>| unsafe {
        StagedRegistration::stage(&execution, table.clone())
    };
    let refusal = |table: &Arc<dyn Installed>| match stage(table).err().unwrap() {
        StageRefusal::Refused(kind) => kind,
        draining => panic!("{draining:?}"),
    };
    let take_next = || unsafe { take(&execution, null_mut(), null_mut(), old.handoff()) };
    assert_eq!(refusal(&new), ErrorKind::NotFound);
    let cold = unsafe { RegistrationLease::install(&execution, old.clone()) }.unwrap();
    assert!(
        !serves(&execution, 1, &old),
        "untaken registration dispatched"
    );
    assert_eq!(refusal(&new), ErrorKind::InvalidInput);
    assert_eq!(take_next(), 0);
    assert!(serves(&execution, 1, &old));
    let other_output: Arc<dyn Installed> = Arc::new(Table(2));
    assert_eq!(refusal(&other_output), ErrorKind::InvalidData);

    let candidate = stage(&new).unwrap();
    assert_eq!(refusal(&new), ErrorKind::WouldBlock);
    assert_eq!(take_next(), 0);
    assert!(dispatch(&execution, candidate.0.record.id).is_none());
    drop(candidate);
    assert!(
        serves(&execution, 1, &old),
        "abandoned candidate disturbed OLD"
    );

    let refused = stage(&new).unwrap();
    let id = refused.0.record.id;
    assert_eq!(take_next(), 0);
    let cut: io::Result<((), _)> = refused.publish(|| Err(ErrorKind::Other.into()));
    assert!(cut.is_err());
    assert!(serves(&execution, 1, &old) && dispatch(&execution, id).is_none());

    let cut: io::Result<((), _)> = stage(&new).unwrap().publish(|| Ok(()));
    assert!(cut.is_err(), "published a candidate Runner never checked");

    let staged = stage(&new).unwrap();
    let id = staged.0.record.id;
    assert_eq!(take_next(), 0);
    let ((), current) = staged.publish(|| io::Result::Ok(())).unwrap();
    assert!(serves(&execution, id, &new));
    assert!(
        serves(&execution, 1, &old),
        "OLD's draining Units lost dispatch"
    );
    // PACK-17 custody: a handle names its own Execution's generation. An
    // unrelated Execution whose own first registration reuses id 1 neither
    // dispatches these generations nor retires the draining one.
    let (unrelated, _unrelated_peers) = serving();
    let theirs: Arc<dyn Installed> = Arc::new(Table(1));
    let their_cold = unsafe { RegistrationLease::install(&unrelated, theirs.clone()) }.unwrap();
    assert_eq!(
        unsafe { take(&unrelated, null_mut(), null_mut(), theirs.handoff()) },
        0
    );
    assert!(
        dispatch(&unrelated, id).is_none(),
        "redeemed another generation"
    );
    assert!(serves(&unrelated, 1, &theirs) && !serves(&unrelated, 1, &old));
    retire(&unrelated, 1);
    assert!(!cold.retired() && serves(&execution, 1, &old));
    drop(their_cold);
    assert_eq!(
        stage(&new).err(),
        Some(StageRefusal::Draining(1)),
        "a third generation staged while OLD drains"
    );
    retire(&execution, id);
    assert!(!current.retired(), "retired the serving generation");
    retire(&execution, 1);
    assert!(cold.retired());
    assert!(dispatch(&execution, 1).is_none() && serves(&execution, id, &new));
    drop(cold);
    assert!(serves(&execution, id, &new));
    drop(stage(&old).unwrap());
    drop(current);
}
