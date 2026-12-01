//! Registration owners stay on the host across contained stops. Each entry
//! belongs to the resident Execution and borrows a generation's installed table.
use super::adopted::Slot;
use super::{ContentHash, Context, Execution, Installed, c_void, installed, no_entry, runner};
use crate::entry::ServingExecution as _;
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

const AVAILABLE: u8 = 0;
const TAKEN: u8 = 1;
const TRANSFERRED: u8 = 2;

struct Registration {
    id: u64,
    installed: Arc<dyn Installed>,
    take_state: AtomicU8,
}

#[derive(Default)]
struct Registrations {
    last_id: u64,
    current: Option<Weak<Registration>>,
    other: Option<Other>,
    /// The registration of a Place that owns its process, held for its entry.
    resident: Option<Arc<Registration>>,
}

/// The generations of one Execution. Installation, staging, the cut and
/// retirement serialize on `records`. A generation is in `serving` exactly while
/// its rows may be called: from its handoff (and, for a candidate, the cut)
/// until its lease drops. Dispatch reads only `serving`.
pub(crate) struct Generations {
    records: Mutex<Registrations>,
    serving: [Slot<Registration>; 2],
}

impl Default for Generations {
    fn default() -> Self {
        Self {
            records: Mutex::default(),
            serving: [const { Slot::empty() }; 2],
        }
    }
}

impl Generations {
    fn records(&self) -> MutexGuard<'_, Registrations> {
        self.records.lock().unwrap()
    }

    /// Begin dispatch to a transferred generation. The caller holds `records`.
    fn serve(&self, record: &Registration) {
        let free = self.serving.iter().find(|slot| slot.is_free());
        free.expect("a current and a draining generation")
            .fill(record.id, record);
    }
}

enum Other {
    Staged(Weak<Registration>),
    Draining(Weak<Registration>),
}

impl Registrations {
    fn allocate(&mut self, installed: Arc<dyn Installed>) -> io::Result<Arc<Registration>> {
        let id = self.last_id.checked_add(1).ok_or(ErrorKind::StorageFull)?;
        self.last_id = id;
        Ok(Arc::new(Registration {
            id,
            installed,
            take_state: AtomicU8::new(AVAILABLE),
        }))
    }

    fn remove(&mut self, retired: &Registration) {
        let matches = |record: &Weak<Registration>| std::ptr::eq(record.as_ptr(), retired);
        if self.current.as_ref().is_some_and(matches) {
            self.current = None;
        } else if matches!(&self.other, Some(Other::Draining(r) | Other::Staged(r)) if matches(r)) {
            self.other = None;
        }
    }
}

/// The host holds this owner until every Unit using its generation retires.
pub struct RegistrationLease {
    execution: Arc<Execution>,
    record: Arc<Registration>,
}

impl Drop for RegistrationLease {
    fn drop(&mut self) {
        let generations = &runner(&self.execution).generations;
        let mut records = generations.records();
        for slot in &generations.serving {
            slot.clear(self.record.id);
        }
        records.remove(&self.record);
    }
}

impl RegistrationLease {
    /// Install the cold factory's one-shot registration on `execution`.
    ///
    /// # Safety
    /// Keep the lease and its table on the host until the root and helpers
    /// retire, including Units draining after a later publication.
    pub unsafe fn install(
        execution: &Arc<Execution>,
        installed: Arc<dyn Installed>,
    ) -> io::Result<RegistrationLease> {
        execution.serving_startup().ok_or(ErrorKind::NotFound)?;
        let mut records = runner(execution).generations.records();
        if records.last_id != 0 {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let record = records.allocate(installed)?;
        records.current = Some(Arc::downgrade(&record));
        Ok(RegistrationLease {
            execution: execution.clone(),
            record,
        })
    }
}

/// Install the one registration of a Place hosted in its own process. Its
/// Execution is the process's root, which no lease can share, so the record
/// holds the registration until `retire_resident`. A restart replaces it.
pub(super) fn install_resident(
    execution: &Execution,
    installed: Arc<dyn Installed>,
) -> io::Result<()> {
    execution.serving_startup().ok_or(ErrorKind::NotFound)?;
    let mut records = runner(execution).generations.records();
    if records.last_id != 0 {
        return Err(ErrorKind::AlreadyExists.into());
    }
    let record = records.allocate(installed)?;
    records.current = Some(Arc::downgrade(&record));
    records.resident = Some(record);
    Ok(())
}

/// End dispatch to the resident registration. Its factory has returned.
pub(super) fn retire_resident(execution: &Execution) {
    let generations = &runner(execution).generations;
    let mut records = generations.records();
    if let Some(record) = records.resident.take() {
        for slot in &generations.serving {
            slot.clear(record.id);
        }
        records.remove(&record);
    }
}

/// A candidate's typed owners can move to the resident Runner for validation,
/// but dispatch cannot find it until the host commits the checkout and routes.
/// Dropping it abandons the candidate and leaves the current generation alone.
pub struct StagedRegistration(RegistrationLease);

impl StagedRegistration {
    /// Reserve the other slot for a checked candidate on this resident head.
    /// `NotFound` means no Runner on this Execution ever took a registration.
    ///
    /// # Safety
    /// The candidate table and its image stay pinned through the staging Unit
    /// and, if published, through the retirement of its final user.
    pub unsafe fn stage(
        execution: &Arc<Execution>,
        installed: Arc<dyn Installed>,
    ) -> io::Result<StagedRegistration> {
        let mut records = runner(execution).generations.records();
        if records.last_id == 0 {
            return Err(ErrorKind::NotFound.into());
        }
        let Some(current) = records.current.as_ref().and_then(Weak::upgrade) else {
            return Err(ErrorKind::InvalidInput.into());
        };
        if current.take_state.load(Ordering::Acquire) != TRANSFERRED {
            return Err(ErrorKind::InvalidInput.into());
        }
        if records.other.is_some() {
            return Err(ErrorKind::WouldBlock.into());
        }
        if current.installed.handoff().1 != installed.handoff().1 {
            return Err(ErrorKind::InvalidData.into());
        }
        let record = records.allocate(installed)?;
        records.other = Some(Other::Staged(Arc::downgrade(&record)));
        Ok(StagedRegistration(RegistrationLease {
            execution: execution.clone(),
            record,
        }))
    }
}

impl StagedRegistration {
    /// Commit after the writer acknowledges durable activation. The caller's
    /// cut lock covers route and checkout publication and this dispatch switch.
    /// An untaken candidate is refused: Runner never checked it.
    pub fn publish<T, E>(
        self,
        publish_checkout_and_routes: impl FnOnce() -> Result<T, E>,
    ) -> Result<(T, RegistrationLease), E>
    where
        E: From<io::Error>,
    {
        let generations = &runner(&self.0.execution).generations;
        let mut records = generations.records();
        if !matches!(&records.other, Some(Other::Staged(r)) if std::ptr::eq(r.as_ptr(), &*self.0.record))
            || records.current.is_none()
            || self.0.record.take_state.load(Ordering::Acquire) != TRANSFERRED
        {
            return Err(io::Error::from(ErrorKind::InvalidInput).into());
        }
        let result = publish_checkout_and_routes()?;
        generations.serve(&self.0.record);
        records.other = records
            .current
            .replace(Arc::downgrade(&self.0.record))
            .map(Other::Draining);
        drop(records);
        Ok((result, self.0))
    }
}

impl Registration {
    unsafe fn take(&self, context: *mut Context, out: *mut c_void) -> u8 {
        if self
            .take_state
            .compare_exchange(AVAILABLE, TAKEN, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return unsafe { no_entry(context) };
        }
        let status = unsafe { self.installed.take(context, out, self.id) };
        if status == 0 {
            self.take_state.store(TRANSFERRED, Ordering::Release);
        }
        status
    }
}

/// The one take of a registration's typed owners. A cold root takes the
/// current registration. Afterwards only a staged candidate can be taken, once.
/// The root and generation retirement owners pin returned pointers. No strong
/// reference or mutex guard may be abandoned on a stopped guest stack.
pub(super) unsafe fn take(
    execution: &Execution,
    context: *mut Context,
    out: *mut c_void,
    witness: (usize, ContentHash),
) -> u8 {
    let generations = installed(execution).map(|runner| &runner.generations);
    // The resident Runner's witness names its own image's handoff descriptor. A
    // candidate lives in another image, so it is admitted by the closed result
    // type alone, which staging already matched against the current one.
    let record = generations.and_then(|generations| {
        let records = generations.records();
        let current = records.current.as_ref().map(Weak::as_ptr)?;
        // SAFETY: a listed record is alive until its lease removes it under this lock.
        if unsafe { &*current }.take_state.load(Ordering::Acquire) == AVAILABLE {
            return Some((current, false));
        }
        match &records.other {
            Some(Other::Staged(staged)) => Some((staged.as_ptr(), true)),
            _ => None,
        }
    });
    if let (Some(generations), Some((record, staged))) = (generations, record) {
        let record = unsafe { &*record };
        let admitted = if staged {
            record.installed.handoff().1 == witness.1
        } else {
            record.installed.admits(witness)
        };
        if admitted {
            let status = unsafe { record.take(context, out) };
            // The handoff has returned, so no guard is left on a guest stack. A
            // candidate waits for its cut.
            let records = generations.records();
            let current = records.current.as_ref().map(Weak::as_ptr);
            if status == 0 && current == Some(std::ptr::from_ref(record)) {
                generations.serve(record);
            }
            return status;
        }
    }
    unsafe { no_entry(context) }
}

/// The transferred current or draining generation `id` names. The lease's owner
/// keeps it until every Unit of that generation retires, which pins the result
/// for the call. This takes no lock and writes no shared line.
#[inline]
pub(super) fn dispatch(execution: &Execution, id: u64) -> Option<*const dyn Installed> {
    let generations = &installed(execution)?.generations;
    let record = generations.serving.iter().find_map(|slot| slot.find(id))?;
    // SAFETY: the pin above.
    Some(Arc::as_ptr(unsafe { &(*record).installed }))
}

#[cfg(test)]
mod laws {
    use super::*;
    use crate::entry::ServingExecution as _;
    use crate::runner_bindings::RunnerOperands;
    use std::os::unix::net::UnixStream;
    use std::ptr::null_mut;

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

    /// The 10:00Z lease ruling: one current and one staged generation, no dispatch to
    /// the candidate before the cut, and an abandoned candidate leaves OLD serving.
    #[test]
    fn staged_generation_dispatches_only_after_publication() {
        let (front, _front) = UnixStream::pair().unwrap();
        let (control, _control) = UnixStream::pair().unwrap();
        let execution = Arc::new(Execution::contained());
        execution
            .install_serving_startup(Arc::new(
                crate::entry::ServingStartup::new(
                    front,
                    control,
                    std::num::NonZeroU64::new(1).unwrap(),
                    &hirsel_core_ids::launch::Metadata::source("test", 1, false),
                )
                .unwrap(),
            ))
            .unwrap();
        let old: Arc<dyn Installed> = Arc::new(Table(1));
        let new: Arc<dyn Installed> = Arc::new(Table(1));
        let stage = |table: &Arc<dyn Installed>| unsafe {
            StagedRegistration::stage(&execution, table.clone())
        };
        let refusal = |table: &Arc<dyn Installed>| stage(table).err().unwrap().kind();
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
        assert_eq!(refusal(&new), ErrorKind::WouldBlock);
        drop(cold);
        assert!(dispatch(&execution, 1).is_none() && serves(&execution, id, &new));
        drop(stage(&old).unwrap());
        drop(current);
    }
}
