//! Allocation-free generation stop publication, including signal handlers.
use crate::worker_fault::current_slot;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

const MAX_STOP_BYTES: usize = 128;

/// A FAIL-15 run stop name stored inline with zero heap allocation so stops
/// work even under `HostMemory` and inside signal handlers.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Stop {
    buf: [u8; MAX_STOP_BYTES],
    len: u8,
}

impl Stop {
    pub const fn from_static(name: &'static [u8]) -> Self {
        let mut buf = [0u8; MAX_STOP_BYTES];
        let n = if name.len() < MAX_STOP_BYTES {
            name.len()
        } else {
            MAX_STOP_BYTES
        };
        let mut i = 0;
        while i < n {
            buf[i] = name[i];
            i += 1;
        }
        Self { buf, len: n as u8 }
    }

    pub fn from_bytes(name: &[u8]) -> Self {
        let mut buf = [0u8; MAX_STOP_BYTES];
        let n = name.len().min(MAX_STOP_BYTES);
        buf[..n].copy_from_slice(&name[..n]);
        Self { buf, len: n as u8 }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len as usize]
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(self.as_bytes()).unwrap_or("")
    }

    pub fn name(&self) -> &str {
        self.as_str()
    }
}

impl std::fmt::Debug for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Stop").field(&self.as_str()).finish()
    }
}

/// Why a runtime generation ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndReason {
    /// A FAIL-15 run stop ended the generation (`HIRSEL_END_RUN_STOP`).
    RunStop(Stop),
    /// The host requested an orderly stop (`HIRSEL_END_STOPPED`).
    HostStop,
}

pub struct RunEnd {
    /// 0 = Running, 1 = Recording RunStop, 2 = RunStop published, 3 = HostStop.
    state: AtomicU8,
    /// Fast-path flag checked at scheduling points and `hirsel_core_step_out`.
    ended: AtomicBool,
    len: AtomicU8,
    bytes: [AtomicU8; MAX_STOP_BYTES],
    wake_lanes: Option<Box<dyn Fn() + Send + Sync>>,
}

impl RunEnd {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(0),
            ended: AtomicBool::new(false),
            len: AtomicU8::new(0),
            bytes: [const { AtomicU8::new(0) }; MAX_STOP_BYTES],
            wake_lanes: None,
        }
    }
    #[inline(always)]
    pub fn is_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// Async-signal-safe first-stop-wins publication. No locks, no allocation,
    /// no stdio. Returns true if this call was the winning first end.
    pub fn record_stop_bytes(&self, name: &[u8]) -> bool {
        let won = self
            .state
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        if won {
            let n = name.len().min(MAX_STOP_BYTES);
            let mut i = 0;
            while i < n {
                self.bytes[i].store(name[i], Ordering::Relaxed);
                i += 1;
            }
            self.len.store(n as u8, Ordering::Relaxed);
            self.state.store(2, Ordering::Release);
            self.ended.store(true, Ordering::Release);
            true
        } else {
            self.ended.store(true, Ordering::Release);
            false
        }
    }

    pub fn record_stop(&self, stop: Stop) -> bool {
        self.record_stop_bytes(stop.as_bytes())
    }

    /// Publish an orderly host stop unless a run stop already won.
    pub fn request_host_stop(&self) -> bool {
        let won = self
            .state
            .compare_exchange(0, 3, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        self.ended.store(true, Ordering::Release);
        self.notify();
        won
    }

    /// Wake the workers that must observe this execution's published stop.
    pub fn notify(&self) {
        if let Some(wake) = &self.wake_lanes {
            wake();
        }
        crate::readiness::wake_execution(self);
        crate::unit::wake_execution(self);
    }

    /// Read the winning end reason once `is_ended()` is true. Never called from
    /// a signal handler.
    pub fn end_reason(&self) -> Option<EndReason> {
        loop {
            match self.state.load(Ordering::Acquire) {
                0 => return None,
                1 => std::hint::spin_loop(),
                2 => {
                    let n = (self.len.load(Ordering::Acquire) as usize).min(MAX_STOP_BYTES);
                    let mut buf = [0u8; MAX_STOP_BYTES];
                    for (i, slot) in buf.iter_mut().take(n).enumerate() {
                        *slot = self.bytes[i].load(Ordering::Relaxed);
                    }
                    return Some(EndReason::RunStop(Stop { buf, len: n as u8 }));
                }
                _ => return Some(EndReason::HostStop),
            }
        }
    }

    pub fn stop(&self) -> Option<Stop> {
        match self.end_reason() {
            Some(EndReason::RunStop(stop)) => Some(stop),
            _ => None,
        }
    }
}

#[inline(always)]
pub(crate) fn current_end() -> Option<&'static RunEnd> {
    // SAFETY: the worker binding pins the generation until control leaves this operation.
    unsafe { current_slot()?.generation().as_ref() }
}

/// True when the current thread's generation has recorded a run stop or host stop.
#[inline(always)]
pub fn is_ended() -> bool {
    current_end().is_some_and(RunEnd::is_ended)
}

/// Record a run stop on the active generation (if any) and wake peer workers.
/// Does not diverge. Used on host-stack callback boundaries that return to the
/// scheduler loop which checks [`is_ended`].
#[cold]
#[inline(never)]
pub fn record(stop: Stop) {
    if let Some(generation) = current_end() {
        generation.record_stop(stop);
        generation.notify();
    } else {
        crate::process::uncontained_stop(stop);
    }
}

/// Record `stop` and leave the current fiber back to its worker's host stack
/// (`idle`). Caller MUST hold zero locks.
///
/// If no fiber is active and no generation is active (e.g. a standalone unit
/// test calling an internal runtime helper directly), delegates to the single
/// standalone stop exit in `process.rs`.
#[cold]
#[inline(never)]
pub fn raise(stop: Stop) -> ! {
    if let Some(slot) = current_slot() {
        let generation = slot.generation();
        if !generation.is_null() {
            // SAFETY: ExecutionScope pins `generation` for this thread's run.
            unsafe { (*generation).record_stop(stop) };
        }
        let idle_ptr = slot.idle_ptr();
        if !idle_ptr.is_null() {
            // Clear guard before leaving the fiber stack.
            // SAFETY: the current worker is abandoning its own stack.
            unsafe { slot.clear_guard() };
            if let Some(end) = unsafe { generation.as_ref() } {
                end.notify();
            }
            // SAFETY: `idle_ptr` points to the worker's saved host stack slot
            // written by `hirsel_stack::switch` when entering this fiber.
            unsafe {
                let target = *idle_ptr;
                if !target.is_null() {
                    let (asan, tsan) = slot.get_idle_sanitizer();
                    hirsel_stack::sanitizer::asan_start_switch_exit(asan);
                    tsan.switch_to();
                    hirsel_stack::switch_abandon(target);
                }
            }
        }
    }
    crate::process::uncontained_stop(stop)
}

/// Leave the current fiber immediately after observing `is_ended()` (e.g., from
/// `hirsel_core_step_out` in a busy pure-Hirsel peer worker).
#[cold]
#[inline(never)]
pub fn leave_on_ended() -> ! {
    if let Some(slot) = current_slot() {
        let idle_ptr = slot.idle_ptr();
        if !idle_ptr.is_null() {
            // SAFETY: the current worker is abandoning its own stack.
            unsafe { slot.clear_guard() };
            // SAFETY: `idle_ptr` points to the worker's saved host stack slot.
            unsafe {
                let target = *idle_ptr;
                if !target.is_null() {
                    let (asan, tsan) = slot.get_idle_sanitizer();
                    hirsel_stack::sanitizer::asan_start_switch_exit(asan);
                    tsan.switch_to();
                    hirsel_stack::switch_abandon(target);
                }
            }
        }
    }
    // Outside a fiber, there is no fiber to abandon; fall back to recording.
    if let Some(stop) = current_end().and_then(RunEnd::stop) {
        crate::process::uncontained_stop(stop)
    }
    crate::process::uncontained_stop(Stop::from_static(b"Stopped"))
}

#[cold]
#[inline(never)]
pub fn stop_static(name: &'static [u8]) -> ! {
    raise(Stop::from_static(name))
}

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
    pub generation: crate::execution::Generation,
    /// Only a Unit pool owns a launch entry. Synchronous Places use worker stock.
    pub(crate) launch: Option<Box<Launch>>,
    /// The worst status any unit of a pool run has returned.
    pub(crate) worst: AtomicU8,
    pub(crate) helper_heaps: crate::task_heap::executing::HelperHeaps,
    // A synchronous Place can lend a guest Map to a later root in this execution.
    map_seed: std::sync::OnceLock<[u8; 16]>,
    // The owner's record of what it serves; only the owner knows its type.
    record: std::sync::OnceLock<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
}

const _: () = assert!(std::mem::offset_of!(Execution, generation) == 0);

/// Attachment of a pinned execution to the current worker.
pub struct ExecutionScope {
    _binding: crate::worker_fault::GenerationScope,
}
impl ExecutionScope {
    /// # Safety
    /// The execution outlives this scope and all uses through the worker binding.
    /// Nested scopes must leave in reverse order on the same thread.
    pub unsafe fn enter(generation: &Execution) -> Self {
        // Preserve provenance for runtime users of the whole descriptor.
        let record = std::ptr::NonNull::from(generation).cast();
        Self {
            _binding: unsafe { crate::worker_fault::GenerationScope::enter(record) },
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
            helper_heaps: crate::task_heap::executing::HelperHeaps::new(),
            worst: AtomicU8::new(0),
            generation: crate::execution::Generation::new(if contained {
                Some(crate::frame_list::new_charges)
            } else {
                None
            }),
            map_seed: std::sync::OnceLock::new(),
            record: std::sync::OnceLock::new(),
        }
    }

    /// The owner's record, made by `make` at the first call.
    pub fn record_or(
        &self,
        make: impl FnOnce() -> std::sync::Arc<dyn std::any::Any + Send + Sync>,
    ) -> &(dyn std::any::Any + Send + Sync) {
        self.record.get_or_init(make).as_ref()
    }

    #[inline]
    pub fn record(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
        self.record.get().map(std::sync::Arc::as_ref)
    }

    /// Release registration scratch when a synchronous execution goes dormant.
    /// Outstanding guest allocations and pins keep their original custody records.
    pub fn park(&mut self) {
        self.generation.park()
    }

    /// The hardware fault in loaded code that stopped this execution with `Code`, for
    /// the reporter to read after the pool has stopped (PACK-9).
    pub fn code_fault(&self) -> Option<crate::code::Fault> {
        self.generation.code_fault.get()
    }

    /// A contained execution in the named registered pool and its admitted ABI.
    /// Host, prelinked and loaded entries inherit this identity from their caller.
    pub fn in_pool(handle: u64) -> Option<Self> {
        crate::code::pools().find(|(pool, _)| *pool == handle)?;
        let mut execution = Self::contained();
        execution.generation.pool = std::sync::OnceLock::from(handle);
        Some(execution)
    }

    pub fn map_seed(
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

    pub fn for_units(run: &'static (dyn Fn() -> u8 + Sync)) -> Self {
        let mut execution = Self::standalone();
        execution.launch = Some(Box::new(Launch { run }));
        execution
    }

    pub(crate) fn bind_lane_wake(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.generation.end.wake_lanes = Some(Box::new(wake));
    }

    /// A standalone stop cannot retire a call's stack while C can still use it.
    pub(crate) fn exit_on_foreign_stop(&self) {
        if let Some(wake) = &self.generation.end.wake_lanes
            && let Some(stop) = self.stop()
        {
            wake();
            crate::process::uncontained_stop(stop);
        }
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
pub fn current_execution() -> Option<&'static Execution> {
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
        crate::fiber::arm_embedded().map_err(Stop::from)?;
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .name("hirsel-embed-worker".into())
                .spawn_scoped(scope, || {
                    let _alternate = crate::fiber::Alternate::install()?;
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
        unsafe { crate::process::run_contained(config, entry) }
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
