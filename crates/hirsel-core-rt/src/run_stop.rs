//! Contained FAIL-15 run stops and per-generation stop handoff (EMB-3).
//!
//! Every runtime stop site returns or raises a [`Stop`] value instead of
//! diverging via `process::stop`. Inside a contained generation, the first stop
//! wins atomically, abandons the current fiber back to its worker's host stack
//! (with all Rust lock guards already dropped), wakes peer workers, and returns
//! the stop to the entry. Only the standalone entry translates a returned stop
//! into `process::stop` (exit status 102 + `run stop: <Name>\n`).
use hirsel_rt_kernel::run_stop::{EndReason, RunEnd, Stop};
use hirsel_rt_kernel::worker_fault::current_slot;
use std::sync::atomic::AtomicU8;

/// What a pool run starts each unit with: the program's entry and the
/// configuration every unit of the execution begins from.
pub(crate) struct Launch {
    pub(crate) run: &'static (dyn Fn(&crate::entry::OsConfig) -> u8 + Sync),
    pub(crate) base: crate::entry::OsConfig,
}
// SAFETY: the launcher pins the entry and the configuration for the whole run.
unsafe impl Send for Launch {}
// SAFETY: as above; both are read-only once set.
unsafe impl Sync for Launch {}

pub(crate) struct PinTable {
    slots: Vec<Option<crate::code::CodePin>>,
    free: Vec<u32>,
}

impl PinTable {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }
}

/// One Place execution (PACK-13): its stop domain, and for a pool run its
/// entry, base configuration and worst unit status. A task's `Context` names
/// its execution at the frozen offset `CONTEXT_EXECUTION`.
///
/// The stop state is an async-signal-safe, lock-free, allocation-free
/// first-stop-wins handoff (EMB-3).
#[repr(C)]
pub struct Execution {
    // Worker fault handling reads this prefix through a pointer to the pinned execution.
    end: RunEnd,
    /// Only a Unit pool owns launch configuration. Synchronous Places use worker stock.
    pub(crate) launch: Option<Box<Launch>>,
    /// The worst status any unit of a pool run has returned.
    pub(crate) worst: AtomicU8,
    /// Contained workers can abandon guest storage when they stop.
    custody: Option<&'static AllocationCustody>,
    /// The first hardware fault in loaded code (PACK-9).
    pub(crate) code_fault: crate::code::Record,
    /// Normal drops return their own slots. Abandoned pins stay here until
    /// the host drops the generation after joining its workers and closing admission.
    pins: std::sync::OnceLock<Box<std::sync::Mutex<PinTable>>>,
    pool: std::sync::OnceLock<u64>,
    pub(crate) raw_storage:
        std::sync::OnceLock<std::sync::Arc<dyn hirsel_rt_kernel::custody::Ledger>>,
    pub(crate) guest_owners: crate::code::custody::GuestOwners,
}

const _: () = assert!(std::mem::offset_of!(Execution, end) == 0);

/// Attachment of a pinned execution to the current worker.
pub struct ExecutionScope {
    _binding: hirsel_rt_kernel::worker_fault::GenerationScope,
}
impl ExecutionScope {
    /// # Safety
    /// The execution outlives this scope and all uses through the worker binding.
    /// Nested scopes must leave in reverse order on the same thread.
    pub unsafe fn enter(generation: &Execution) -> Self {
        // Preserve provenance for runtime users of the whole descriptor.
        let record = std::ptr::NonNull::from(generation).cast();
        Self {
            _binding: unsafe { hirsel_rt_kernel::worker_fault::GenerationScope::enter(record) },
        }
    }
}

/// Allocation ownership supplied only by an execution that can abandon a worker.
struct AllocationCustody {
    raw: fn() -> std::sync::Arc<dyn hirsel_rt_kernel::custody::Ledger>,
    frames: hirsel_rt_kernel::frame_list::MakeCharges,
}

impl Execution {
    pub const fn new(contained: bool) -> Self {
        Self {
            launch: None,
            worst: AtomicU8::new(0),
            end: RunEnd::new(),
            custody: if contained {
                Some(&AllocationCustody {
                    raw: || {
                        hirsel_rt_kernel::custody::new_ledger(
                            hirsel_rt_kernel::task_heap::returns::purge,
                        )
                    },
                    frames: crate::frame_list::new_charges,
                })
            } else {
                None
            },
            code_fault: crate::code::Record::new(),
            pins: std::sync::OnceLock::new(),
            pool: std::sync::OnceLock::new(),
            raw_storage: std::sync::OnceLock::new(),
            guest_owners: crate::code::custody::GuestOwners::new(),
        }
    }

    /// Release registration scratch when a synchronous execution goes dormant.
    /// Outstanding guest allocations and pins keep their original custody records.
    pub fn park(&mut self) {
        if let Some(storage) = self.raw_storage.get_mut()
            && storage.park()
            && std::sync::Arc::get_mut(storage).is_some()
        {
            self.raw_storage.take();
        }
        self.guest_owners.park();
        if let Some(pins) = self.pins.get() {
            // A Held can retain its table address until its destructor returns.
            let mut table = pins.lock().unwrap_or_else(|e| e.into_inner());
            if table.free.len() == table.slots.len() {
                *table = PinTable::new();
            }
        }
    }

    pub(crate) fn register_pin(
        &self,
        pin: crate::code::CodePin,
    ) -> (*const std::sync::Mutex<PinTable>, u32) {
        let pins = self
            .pins
            .get_or_init(|| Box::new(std::sync::Mutex::new(PinTable::new())));
        let mut table = pins.lock().unwrap_or_else(|e| e.into_inner());
        let slot = if let Some(slot) = table.free.pop() {
            table.slots[slot as usize] = Some(pin);
            slot
        } else {
            let slot = u32::try_from(table.slots.len()).expect("pin table overflow");
            table.slots.push(Some(pin));
            slot
        };
        (&**pins, slot)
    }

    pub(crate) fn unregister_pin(pins: &std::sync::Mutex<PinTable>, slot: u32) {
        let pin = {
            let mut table = pins.lock().unwrap_or_else(|e| e.into_inner());
            let idx = slot as usize;
            if idx >= table.slots.len() {
                None
            } else {
                let pin = table.slots[idx].take();
                if pin.is_some() {
                    table.free.push(slot);
                }
                pin
            }
        };
        drop(pin);
    }

    /// The hardware fault in loaded code that stopped this execution with `Code`, for
    /// the reporter to read after the pool has stopped (PACK-9).
    pub fn code_fault(&self) -> Option<crate::code::Fault> {
        self.code_fault.get()
    }

    /// A contained execution in the named registered pool and its admitted ABI.
    /// Host, prelinked and loaded entries inherit this identity from their caller.
    pub fn in_pool(handle: u64) -> Option<Self> {
        crate::code::pools().find(|(pool, _)| *pool == handle)?;
        let mut execution = Self::contained();
        execution.pool = std::sync::OnceLock::from(handle);
        Some(execution)
    }

    pub(crate) fn pool(&self) -> u64 {
        *self.pool.get_or_init(crate::code::fresh_pool_id)
    }

    pub(crate) fn raw_storage(
        &self,
    ) -> Option<&std::sync::Arc<dyn hirsel_rt_kernel::custody::Ledger>> {
        Some(self.raw_storage.get_or_init(self.custody?.raw))
    }

    pub(crate) fn frame_charges(&self) -> Option<hirsel_rt_kernel::frame_list::MakeCharges> {
        Some(self.custody?.frames)
    }

    pub const fn contained() -> Self {
        Self::new(true)
    }

    pub const fn standalone() -> Self {
        Self::new(false)
    }

    pub(crate) fn for_units(
        run: &'static (dyn Fn(&crate::entry::OsConfig) -> u8 + Sync),
        base: crate::entry::OsConfig,
    ) -> Self {
        let mut execution = Self::standalone();
        execution.launch = Some(Box::new(Launch { run, base }));
        execution
    }

    #[inline(always)]
    pub fn is_contained(&self) -> bool {
        self.custody.is_some()
    }

    #[inline(always)]
    pub fn is_ended(&self) -> bool {
        self.end.is_ended()
    }

    /// Async-signal-safe first-stop-wins publication. No locks, no allocation,
    /// no stdio. Returns true if this call was the winning first end.
    pub fn record_stop_bytes(&self, name: &[u8]) -> bool {
        self.end.record_stop_bytes(name)
    }

    pub fn record_stop(&self, stop: Stop) -> bool {
        self.end.record_stop(stop)
    }

    /// Request an orderly host stop (sets `ended` so busy pure-Hirsel loops and
    /// peer workers leave promptly). Does not overwrite an earlier run stop.
    pub fn request_host_stop(&self) -> bool {
        self.end.request_host_stop()
    }

    /// Read the winning end reason once `is_ended()` is true. Never called from
    /// a signal handler.
    pub fn end_reason(&self) -> Option<EndReason> {
        self.end.end_reason()
    }

    pub fn stop(&self) -> Option<Stop> {
        self.end.stop()
    }
}

impl Drop for Execution {
    fn drop(&mut self) {
        if self.is_ended() {
            if let Some(storage) = self.raw_storage.get() {
                // SAFETY: the execution owner joined its workers before teardown.
                unsafe { storage.reclaim() };
            }
            self.guest_owners.release_stopped();
        }
    }
}

/// Active generation pointer on this thread, if any.
#[inline(always)]
pub(crate) fn current_execution() -> Option<&'static Execution> {
    let slot = current_slot()?;
    let ptr = slot.generation().cast::<Execution>();
    // SAFETY: ExecutionScope pins the Execution for its entire scope.
    (!ptr.is_null()).then(|| unsafe { &*ptr })
}

/// True when the current thread runs inside a contained (embedded) generation.
#[inline(always)]
pub fn is_contained() -> bool {
    current_execution().is_some_and(Execution::is_contained)
}

/// Access to a dedicated runtime thread with its own alternate signal stack.
pub struct ContainedWorker {
    _alternate: crate::fiber::Alternate,
}

impl ContainedWorker {
    /// Run a host dispatch loop on one runtime thread. The alternate signal
    /// stack stays installed until the loop exits, across execution changes.
    pub fn scope<R: Send>(body: impl FnOnce(&mut Self) -> R + Send) -> Result<R, Stop> {
        crate::fiber::arm_embedded().map_err(Stop::from)?;
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .name("hirsel-embed-worker".into())
                .spawn_scoped(scope, || {
                    let mut worker = Self {
                        _alternate: crate::fiber::Alternate::install()?,
                    };
                    Ok(body(&mut worker))
                })
                .map_err(|_| Stop::from_static(b"HostThreads"))?
                .join()
                .map_err(|_| Stop::from_static(b"WorkerPanic"))?
        })
    }

    /// Enter the selected execution for one call on this worker.
    ///
    /// # Safety
    /// The entry must match the configuration. Its code and all configuration
    /// pointers must stay valid through guest return and cleanup.
    pub unsafe fn run(
        &mut self,
        execution: &Execution,
        config: &crate::process::Config,
        entry: crate::process::Entry,
    ) -> Result<u8, EndReason> {
        if let Some(reason) = execution.end_reason() {
            if let Some(close) = config.close_grants {
                // SAFETY: the host supplied these grants for this invocation.
                unsafe { close(config.state) };
            }
            return Err(reason);
        }
        // SAFETY: the execution borrow covers the entire attachment.
        let _scope = unsafe { ExecutionScope::enter(execution) };
        // SAFETY: the caller pins every input and this worker owns the signal stack.
        unsafe { crate::process::run_config_contained(config, entry, execution) }
    }
}

/// Run a single entry on a dedicated worker and join it.
///
/// # Safety
/// The entry must match the configuration. The configuration, its pointer
/// targets and the entry must be valid for use on the worker through return.
pub unsafe fn run_contained_worker(
    generation: &Execution,
    config: &crate::process::Config,
    entry: crate::process::Entry,
) -> Result<u8, EndReason> {
    struct WorkerConfig<'a>(&'a crate::process::Config);
    // SAFETY: the caller provides a configuration for this dedicated worker.
    unsafe impl Send for WorkerConfig<'_> {}
    let config = WorkerConfig(config);
    match ContainedWorker::scope(move |worker| {
        let config = config;
        // SAFETY: scope joins the worker before the caller releases the inputs.
        unsafe { worker.run(generation, config.0, entry) }
    }) {
        Ok(result) => result,
        Err(stop) => {
            generation.record_stop(stop);
            Err(EndReason::RunStop(stop))
        }
    }
}
