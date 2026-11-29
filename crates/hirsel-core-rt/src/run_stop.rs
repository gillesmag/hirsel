//! Contained FAIL-15 run stops and per-generation stop handoff (EMB-3).
//!
//! Every runtime stop site returns or raises a [`Stop`] value instead of
//! diverging via `process::stop`. Inside a contained generation, the first stop
//! wins atomically, abandons the current fiber back to its worker's host stack
//! (with all Rust lock guards already dropped), wakes peer workers, and returns
//! the stop to the entry. Only the standalone entry translates a returned stop
//! into `process::stop` (exit status 102 + `run stop: <Name>\n`).
use hirsel_rt_kernel::{
    run_stop::{EndReason, RunEnd, Stop},
    worker_fault::current_slot,
};
use std::sync::atomic::AtomicU8;

/// What a pool run starts each unit with: the program's entry.
pub(crate) struct Launch {
    pub(crate) run: &'static (dyn Fn() -> u8 + Sync),
}

/// One Place execution (PACK-13): its stop domain, and for a pool run its
/// entry and worst unit status. A task's `Context` names
/// its execution at the frozen offset `CONTEXT_EXECUTION`.
///
/// The stop state is an async-signal-safe, lock-free, allocation-free
/// first-stop-wins handoff (EMB-3).
#[repr(C)]
pub struct Execution {
    // Worker fault handling reads this prefix through a pointer to the pinned execution.
    pub(crate) generation: hirsel_rt_kernel::execution::Generation,
    /// Only a Unit pool owns a launch entry. Synchronous Places use worker stock.
    pub(crate) launch: Option<Box<Launch>>,
    /// The worst status any unit of a pool run has returned.
    pub(crate) worst: AtomicU8,
    pub(crate) helper_heaps: crate::task_heap::HelperHeaps,
    // A synchronous Place can lend a guest Map to a later root in this execution.
    map_seed: std::sync::OnceLock<[u8; 16]>,
    front: std::sync::OnceLock<std::sync::Mutex<Option<std::os::fd::OwnedFd>>>,
}

const _: () = assert!(std::mem::offset_of!(Execution, generation) == 0);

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

/// A synchronous serving domain whose registration returned only plain data.
/// The activation's map key stays valid across the first serving call.
pub struct DormantExecution {
    pool: u64,
    seed: Option<[u8; 16]>,
    active: std::sync::OnceLock<std::sync::Arc<Execution>>,
}

impl DormantExecution {
    /// Observe a stop without materializing an unused serving domain.
    pub fn end_reason(&self) -> Option<EndReason> {
        self.active.get().and_then(|active| active.end_reason())
    }

    pub fn execution(&self) -> &Execution {
        self.active_execution()
    }

    pub fn share_execution(&self) -> std::sync::Arc<Execution> {
        self.active_execution().clone()
    }

    fn active_execution(&self) -> &std::sync::Arc<Execution> {
        self.active.get_or_init(|| {
            let mut execution = Execution::contained();
            execution.generation.pool = std::sync::OnceLock::from(self.pool);
            if let Some(seed) = self.seed {
                execution.map_seed = std::sync::OnceLock::from(seed);
            }
            std::sync::Arc::new(execution)
        })
    }
}

impl Execution {
    /// Bind a new serving domain to this activation's pool and map key.
    /// The caller must retain the original execution for any guest-owned values.
    pub fn dormant_successor(&self) -> DormantExecution {
        DormantExecution {
            pool: self.pool(),
            seed: self.map_seed.get().copied(),
            active: std::sync::OnceLock::new(),
        }
    }

    pub const fn new(contained: bool) -> Self {
        Self {
            launch: None,
            helper_heaps: crate::task_heap::HelperHeaps::new(),
            worst: AtomicU8::new(0),
            generation: hirsel_rt_kernel::execution::Generation::new(if contained {
                Some(crate::frame_list::new_charges)
            } else {
                None
            }),
            map_seed: std::sync::OnceLock::new(),
            front: std::sync::OnceLock::new(),
        }
    }

    /// Attach the connected stream before entering the packed serving factory.
    pub fn install_front_session(
        &self,
        stream: std::os::unix::net::UnixStream,
    ) -> std::io::Result<()> {
        stream.peer_addr()?;
        stream.set_nonblocking(true)?;
        self.front
            .set(std::sync::Mutex::new(Some(stream.into())))
            .map_err(|_| std::io::ErrorKind::AlreadyExists.into())
    }

    pub(crate) fn take_front_session(&self) -> Option<std::os::fd::OwnedFd> {
        self.front.get()?.lock().unwrap().take()
    }

    /// Release registration scratch when a synchronous execution goes dormant.
    /// Outstanding guest allocations and pins keep their original custody records.
    pub fn park(&mut self) {
        self.generation.park()
    }

    /// The hardware fault in loaded code that stopped this execution with `Code`, for
    /// the reporter to read after the pool has stopped (PACK-9).
    pub fn code_fault(&self) -> Option<hirsel_rt_kernel::code::Fault> {
        self.generation.code_fault.get()
    }

    /// A contained execution in the named registered pool and its admitted ABI.
    /// Host, prelinked and loaded entries inherit this identity from their caller.
    pub fn in_pool(handle: u64) -> Option<Self> {
        hirsel_rt_kernel::code::pools().find(|(pool, _)| *pool == handle)?;
        let mut execution = Self::contained();
        execution.generation.pool = std::sync::OnceLock::from(handle);
        Some(execution)
    }

    pub(crate) fn map_seed(
        &self,
        fresh: impl FnOnce() -> std::io::Result<[u8; 16]>,
    ) -> std::io::Result<[u8; 16]> {
        if let Some(key) = self.map_seed.get() {
            return Ok(*key);
        }
        let key = fresh()?;
        Ok(*self.map_seed.get_or_init(|| key))
    }

    /// True while the supplied task runs under this execution's stop and ownership domain.
    pub fn owns_context(&self, context: &crate::Context) -> bool {
        context.runs_under(&self.generation)
    }

    pub(crate) fn pool(&self) -> u64 {
        self.generation.pool()
    }

    pub const fn contained() -> Self {
        Self::new(true)
    }

    pub const fn standalone() -> Self {
        Self::new(false)
    }

    pub(crate) fn for_units(run: &'static (dyn Fn() -> u8 + Sync)) -> Self {
        let mut execution = Self::standalone();
        execution.launch = Some(Box::new(Launch { run }));
        execution
    }

    #[inline(always)]
    pub fn is_contained(&self) -> bool {
        self.generation.is_contained()
    }

    #[inline(always)]
    pub fn is_ended(&self) -> bool {
        self.generation.end.is_ended()
    }

    /// Async-signal-safe first-stop-wins publication. No locks, no allocation,
    /// no stdio. Returns true if this call was the winning first end.
    pub fn record_stop_bytes(&self, name: &[u8]) -> bool {
        self.generation.end.record_stop_bytes(name)
    }

    pub fn record_stop(&self, stop: Stop) -> bool {
        self.generation.end.record_stop(stop)
    }

    /// Request an orderly host stop (sets `ended` so busy pure-Hirsel loops and
    /// peer workers leave promptly). Does not overwrite an earlier run stop.
    pub fn request_host_stop(&self) -> bool {
        self.generation.end.request_host_stop()
    }

    /// Read the winning end reason once `is_ended()` is true. Never called from
    /// a signal handler.
    pub fn end_reason(&self) -> Option<EndReason> {
        self.generation.end.end_reason()
    }

    pub fn stop(&self) -> Option<Stop> {
        self.generation.end.stop()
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
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl ContainedWorker {
    /// Run a host dispatch loop on one runtime thread. The alternate signal
    /// stack stays installed until the loop exits, across execution changes.
    pub fn scope<R: Send>(body: impl FnOnce(&mut Self) -> R + Send) -> Result<R, Stop> {
        hirsel_rt_kernel::fiber::arm_embedded().map_err(Stop::from)?;
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .name("hirsel-embed-worker".into())
                .spawn_scoped(scope, || {
                    let _alternate = hirsel_rt_kernel::fiber::Alternate::install()?;
                    Ok(Self::on_worker(body))
                })
                .map_err(|_| Stop::from_static(b"HostThreads"))?
                .join()
                .map_err(|_| Stop::from_static(b"WorkerPanic"))?
        })
    }

    // The caller is on a runtime worker's host stack with its alternate installed.
    pub(crate) fn on_worker<R>(body: impl FnOnce(&mut Self) -> R) -> R {
        body(&mut Self {
            _thread: std::marker::PhantomData,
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
        config: &hirsel_rt_kernel::process::Config,
        entry: hirsel_rt_kernel::process::Entry,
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
        unsafe { hirsel_rt_kernel::process::run_contained(config, entry) }
    }
}

/// Run a single entry on a dedicated worker and join it.
///
/// # Safety
/// The entry must match the configuration. The configuration, its pointer
/// targets and the entry must be valid for use on the worker through return.
pub unsafe fn run_contained_worker(
    generation: &Execution,
    config: &hirsel_rt_kernel::process::Config,
    entry: hirsel_rt_kernel::process::Entry,
) -> Result<u8, EndReason> {
    struct WorkerConfig<'a>(&'a hirsel_rt_kernel::process::Config);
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
