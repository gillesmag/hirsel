//! Registration owners stay on the host across contained stops. Each entry
//! belongs to the resident Execution and borrows a generation's installed table.
use super::adopted::Slot;
use super::{ContentHash, Context, Execution, Installed, c_void, installed, no_entry, runner};
use crate::entry::ServingExecution as _;
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

const AVAILABLE: u8 = 0;
const TAKEN: u8 = 1;
const TRANSFERRED: u8 = 2;

pub struct Registration {
    pub id: u64,
    installed: Arc<dyn Installed>,
    take_state: AtomicU8,
    /// Runner retired this generation: no task of it can call its rows again.
    retired: AtomicBool,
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
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Begin dispatch to a transferred generation. The caller holds `records`.
    fn serve(&self, record: &Registration) {
        let free = self.serving.iter().find(|slot| slot.is_free());
        #[expect(
            clippy::expect_used,
            reason = "at most a serving and a draining generation hold the two slots"
        )]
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
            retired: AtomicBool::new(false),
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

/// The host holds this owner while its generation serves. A replaced generation
/// drains, and the resident Runner retires it once every task that could call
/// it has ended (`retire`); the host then drops the lease and frees its table.
pub struct RegistrationLease {
    execution: Arc<Execution>,
    pub record: Arc<Registration>,
}

impl RegistrationLease {
    /// Whether the resident Runner retired this generation. No call can enter
    /// its rows any more, so the host may drop the lease and finish its table.
    pub fn retired(&self) -> bool {
        self.record.retired.load(Ordering::Acquire)
    }
}

/// Why a candidate cannot be staged on a resident head.
#[derive(Debug, Eq, PartialEq)]
pub enum StageRefusal {
    /// The generation with this handle still drains: Runner has not retired it.
    Draining(u64),
    /// `NotFound`: no Runner on this Execution ever took a registration.
    /// `InvalidInput`: the current generation was never taken. `InvalidData`: the
    /// candidate's handoff output differs. `WouldBlock`: a candidate is already staged.
    Refused(ErrorKind),
}

impl From<ErrorKind> for StageRefusal {
    fn from(kind: ErrorKind) -> Self {
        Self::Refused(kind)
    }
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
pub struct StagedRegistration(pub RegistrationLease);

impl StagedRegistration {
    /// Reserve the other slot for a checked candidate on this resident head. A
    /// head holds at most a serving and a draining generation, so a candidate
    /// waits until Runner retired the one before.
    ///
    /// # Safety
    /// The candidate table and its image stay pinned through the staging Unit
    /// and, if published, until Runner retires it or its root retires.
    pub unsafe fn stage(
        execution: &Arc<Execution>,
        installed: Arc<dyn Installed>,
    ) -> Result<StagedRegistration, StageRefusal> {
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
        match &records.other {
            // SAFETY: a listed record is alive until its lease removes it under this lock.
            Some(Other::Draining(draining)) => {
                return Err(StageRefusal::Draining(unsafe { &*draining.as_ptr() }.id));
            }
            Some(Other::Staged(_)) => return Err(ErrorKind::WouldBlock.into()),
            None => {}
        }
        if current.installed.handoff().1 != installed.handoff().1 {
            return Err(ErrorKind::InvalidData.into());
        }
        let record = records
            .allocate(installed)
            .map_err(|error| StageRefusal::Refused(error.kind()))?;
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
pub unsafe fn take(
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

/// Retire the draining generation `id` names. Runner calls this once every task
/// that could call it has ended: the head, the publisher and the sessions moved
/// to the next generation, and every session of the old one closed. Dispatch
/// stops finding it, a next candidate may stage, and its lease reports
/// `retired` to the host. Any other handle is ignored.
pub fn retire(execution: &Execution, id: u64) {
    let Some(runner) = installed(execution) else {
        return;
    };
    let generations = &runner.generations;
    let mut records = generations.records();
    let Some(Other::Draining(draining)) = &records.other else {
        return;
    };
    // SAFETY: a listed record is alive until its lease removes it under this lock.
    let record = unsafe { &*draining.as_ptr() };
    if record.id != id {
        return;
    }
    for slot in &generations.serving {
        slot.clear(id);
    }
    record.retired.store(true, Ordering::Release);
    records.other = None;
    if records.resident.as_ref().is_some_and(|r| r.id == id) {
        records.resident = None;
    }
}

/// The transferred current or draining generation `id` names. The lease's owner
/// keeps it until every Unit of that generation retires, which pins the result
/// for the call. This takes no lock and writes no shared line.
#[inline]
pub fn dispatch(execution: &Execution, id: u64) -> Option<*const dyn Installed> {
    let generations = &installed(execution)?.generations;
    let record = generations.serving.iter().find_map(|slot| slot.find(id))?;
    // SAFETY: the pin above.
    Some(Arc::as_ptr(unsafe { &(*record).installed }))
}
