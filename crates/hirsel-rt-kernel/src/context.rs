mod parked;
use crate::funding::Funding;
use crate::limit::Capacity;
use crate::{causes, data_decode, isolate, region, steps};
use hirsel_core_layout::abi_layout;
pub use parked::{HelperAbi, HelperBindings, ParkedControl};
use std::sync::atomic::AtomicBool;

/// The hidden first argument of native functions. A task owns its context;
/// custody can carry funding records beyond this context's lifetime.
#[repr(C, align(64))]
pub struct Context {
    // Funding's first word is the one frozen current-record pointer.
    pub current: Funding,
    /// Frozen event gate. Zero outside a running scheduler; otherwise this
    /// is the pinned Task pointer used by context-first Arc completion hooks.
    /// The root enables it for poll fairness before execution; children inherit it
    /// and install their own Task pointer before publication. It is immutable
    /// for the task's run, then cleared when the root returns.
    pub events: usize,
    /// MEM-30 fast-path window, at the frozen offset CONTEXT_STEPS.
    pub steps: i64,
    /// FAIL-17: the lowest stack address an activation of user code may enter
    /// with, at the frozen offset CONTEXT_STACK_LIMIT. Zero refuses nothing (a
    /// context that does not run on a task stack). A task stack sets it before
    /// the task first runs ([`stack::commit`]); an isolate saves it and a `Stack`
    /// refusal releases the cleanup margin below it ([`stack::hirsel_core_stack_out`]).
    pub stack_limit: usize,
    map_fast_salt: [u64; 2],
    /// The task heap's size-class free-list heads, at the frozen offset
    /// CONTEXT_HEAP_HEADS. Null until generated code pops small blocks inline
    /// (packing slice P5); nothing reads it before then.
    heap_heads: *const u8,
    /// The Place execution this task runs for, at the frozen offset
    /// CONTEXT_EXECUTION (PACK-13): the record of the run the creating thread
    /// served, which outlives every task of that run. Null when the context
    /// was made outside any run, as a direct runtime test makes one.
    pub(crate) execution: *const crate::execution::Generation,
    pub map_hash_key: hirsel_core_layout::map_hash::PreparedKey,
    pub map_strong_key: hirsel_core_layout::map_hash::PreparedKey,
    /// PACK-9.7: data owner for the current release's sites (`*const CauseData`,
    /// null for host/immortal sites), at the frozen offset CONTEXT_SITE_OWNER.
    pub site_owner: *const crate::cause_data::CauseData,
    // Contained allocations use the entry that carries their exact logical charge.
    pub(crate) allocation_custody: u8,
    /// Open byte-bound depth, frozen at CONTEXT_BOUND_DEPTH (PACK-2 ABI >= 18).
    pub bound_depth: usize,
    /// Pointer to the active expanded domain's free-list head, frozen at
    /// CONTEXT_LIMIT_FAST (PACK-2 ABI >= 18). Null until the first `limit_enter`
    /// arms `unwind_bounds`, on domain transitions, and whenever observation or
    /// testing hooks are compiled in.
    pub(crate) limit_fast: *mut u8,
    pub run: *const crate::process::Config,
    /// The limit `stack_limit` returns to when the cleanup margin is restored.
    pub stack_floor: usize,
    pub cancel_requested: AtomicBool,
    // Standalone roots and concurrent test tasks close their own heaps.
    owns_heap: bool,
    pub cancel_shield: usize,
    pub finalizing: usize,
    unwind_bounds: Option<fn(&mut Self)>,
    pub primary: Option<causes::OwnedCell>,
    pub causes: causes::Causes,
    pub(crate) task_record: Option<causes::RootRecord>,
    pub active_resource: *mut causes::Resource,
    /// Directory for this Unit's sockets and host-owned operations.
    pub host_files: crate::unit::files::HostFiles,
    pub step_bounds: crate::steps::Bounds,
    /// This task's unspent step account ids ([`crate::steps::Ids`]).
    pub step_ids: crate::steps::Ids,
    #[cfg(feature = "testing")]
    pub step_observation: Option<crate::steps::Observation>,
    pub step_slice_tail: u64,
    pub(crate) import_credit: Option<u64>,
    pub contained_active: bool,
    pub(crate) activation: Option<crate::foreign::contained::Activation>,
    pub contained_release: bool,
    pub(crate) regions: region::RegionCache,
    pub(crate) heap: std::cell::OnceCell<std::sync::Arc<crate::task_heap::Heap>>,
    pub frame_lists: crate::frame_list::FrameLists,
    // A contained charge admitted for a slot the allocator has not yet returned.
    admitting: std::cell::Cell<Option<(crate::funding::Payer, u64)>>,
    pub foreign: *const std::ffi::c_void,
    /// The task's contained instances (FFI-13), dropped at its end.
    pub contained: Option<crate::foreign::contained::TaskInstances>,
    pub root_limit: u64,
    /// Set only by the executable's entry. A spawned unit also owns a
    /// scheduler root, but its grant came from the spawning task.
    pub executable_entry: bool,
    /// The cause in `causes` that the root limit refused, if any (PROG-3).
    pub root_refusal: *const crate::cause::Cause,
    /// FAIL-17's fallible glue worklist.
    pub(crate) glue: Vec<crate::glue::GlueEntry>,
    pub(crate) make_heap: fn() -> std::sync::Arc<crate::task_heap::Heap>,
    /// Type-erased task scratch: `Context::drop` invokes `TaskScratch::teardown`
    /// through the stored callback so images that never use isolates or
    /// `data_decode` link neither `TaskScratch`'s drop glue nor open-isolate
    /// settlement.
    pub(crate) scratch: Option<std::ptr::NonNull<TaskScratch>>,
}

/// Isolate reservations and the unpublished decode journal stay with their task.
pub(crate) struct TaskScratch {
    teardown: fn(&mut Context, std::ptr::NonNull<TaskScratch>),
    pub(crate) isolates: Vec<isolate::Reservation>,
    pub(crate) spare_isolate_cell: Option<causes::ReservedStorage>,
    pub(crate) decode: Option<std::mem::ManuallyDrop<data_decode::Pending>>,
}

impl TaskScratch {
    fn new() -> Self {
        Self {
            teardown: Self::teardown,
            isolates: Vec::new(),
            spare_isolate_cell: None,
            decode: None,
        }
    }

    fn teardown(context: &mut Context, scratch: std::ptr::NonNull<TaskScratch>) {
        // SAFETY: `scratch` owns the boxed `TaskScratch` installed by
        // `alloc_scratch` and has already been removed from `context.scratch`.
        let mut scratch = unsafe { Box::from_raw(scratch.as_ptr()) };
        if let Some(pending) = scratch.decode.take() {
            let pending = std::mem::ManuallyDrop::into_inner(pending);
            (pending.reclaim)(pending, context);
        }
        // A run stop passes open isolates: their cells go back to the current
        // limit before the bound scopes unwind into their parents.
        for _ in &scratch.isolates {
            context.current.isolate_refund();
        }
        drop(scratch);
    }
}

const _: () = {
    assert!(std::mem::offset_of!(Context, map_hash_key) == abi_layout::CONTEXT_MAP_HASH_KEY);
    assert!(std::mem::offset_of!(Context, steps) == abi_layout::CONTEXT_STEPS);
    assert!(std::mem::offset_of!(Context, stack_limit) == abi_layout::CONTEXT_STACK_LIMIT);
};

pub type MapKeys = (
    hirsel_core_layout::map_hash::PreparedKey,
    [u64; 2],
    hirsel_core_layout::map_hash::PreparedKey,
);

pub fn map_keys(key: &[u8; 16]) -> MapKeys {
    use hirsel_core_layout::{map_hash::PreparedKey, map_index::derive};

    let (s0, s1, strong) = derive(key);
    (PreparedKey::new(key), [s0, s1], PreparedKey::new(&strong))
}

const _: () = {
    assert!(std::mem::offset_of!(Context, current) == abi_layout::CONTEXT_CURRENT_LIMIT);
    assert!(std::mem::offset_of!(Context, events) == abi_layout::CONTEXT_EVENTS);
    assert!(std::mem::offset_of!(Context, map_fast_salt) == abi_layout::CONTEXT_MAP_FAST_SALT);
    assert!(std::mem::offset_of!(Context, heap_heads) == abi_layout::CONTEXT_HEAP_HEADS);
    assert!(std::mem::offset_of!(Context, execution) == abi_layout::CONTEXT_EXECUTION);
    assert!(std::mem::align_of::<Context>() == abi_layout::CONTEXT_LINE);
    assert!(std::mem::offset_of!(Context, map_strong_key) == abi_layout::CONTEXT_MAP_STRONG_KEY);
    assert!(std::mem::offset_of!(Context, site_owner) == abi_layout::CONTEXT_SITE_OWNER);
    assert!(
        std::mem::offset_of!(Context, allocation_custody) == abi_layout::CONTEXT_ALLOCATION_CUSTODY
    );
    assert!(std::mem::offset_of!(Context, bound_depth) == abi_layout::CONTEXT_BOUND_DEPTH);
    assert!(std::mem::offset_of!(Context, limit_fast) == abi_layout::CONTEXT_LIMIT_FAST);
};

impl Context {
    /// # Safety
    /// Only the decoder may install or mutate its journal. Every recorded block
    /// must belong to this task and stay unpublished until the journal is taken.
    pub unsafe fn decode_journal(
        &mut self,
    ) -> &mut Option<std::mem::ManuallyDrop<data_decode::Pending>> {
        &mut self.scratch_mut().decode
    }

    #[inline]
    pub(crate) fn scratch_ref_mut(&mut self) -> Option<&mut TaskScratch> {
        // SAFETY: `self.scratch` exclusively owns the boxed `TaskScratch`.
        self.scratch.map(|mut ptr| unsafe { ptr.as_mut() })
    }

    #[inline]
    pub(crate) fn scratch_mut(&mut self) -> &mut TaskScratch {
        if let Some(mut ptr) = self.scratch {
            // SAFETY: `self.scratch` exclusively owns the boxed `TaskScratch`.
            return unsafe { ptr.as_mut() };
        }
        self.alloc_scratch()
    }

    #[cold]
    #[inline(never)]
    fn alloc_scratch(&mut self) -> &mut TaskScratch {
        let ptr = std::ptr::NonNull::from(Box::leak(Box::new(TaskScratch::new())));
        self.scratch = Some(ptr);
        // SAFETY: `ptr` was just allocated and installed in `self.scratch`.
        unsafe { &mut *ptr.as_ptr() }
    }

    #[cfg(feature = "unit-check")]
    pub fn has_isolates(&self) -> bool {
        self.scratch
            .is_some_and(|s| unsafe { !s.as_ref().isolates.is_empty() })
    }

    pub fn map_keys(&self) -> MapKeys {
        (self.map_hash_key, self.map_fast_salt, self.map_strong_key)
    }

    pub fn set_map_keys(&mut self, keys: MapKeys) {
        (self.map_hash_key, self.map_fast_salt, self.map_strong_key) = keys;
    }
    /// True when this task's own execution has recorded a stop (PACK-13).
    #[inline]
    pub fn pool(&self) -> u64 {
        unsafe { self.execution.as_ref() }.map_or(0, crate::execution::Generation::pool)
    }

    /// True while this task runs under `generation`'s stop and ownership domain.
    pub fn runs_under(&self, generation: &crate::execution::Generation) -> bool {
        std::ptr::eq(self.execution, generation)
    }

    pub fn execution_ended(&self) -> bool {
        // SAFETY: a run's record outlives every task context made under it.
        match unsafe { self.execution.as_ref() } {
            Some(execution) => execution.end.is_ended(),
            None => crate::run_stop::is_ended(),
        }
    }

    pub fn existing_heap(&self) -> Option<&std::sync::Arc<crate::task_heap::Heap>> {
        self.heap.get()
    }

    pub fn heap(&self) -> &std::sync::Arc<crate::task_heap::Heap> {
        self.heap.get_or_init(self.make_heap)
    }

    /// # Safety
    /// Only one dispatcher may allocate from this heap at a time. It must
    /// close the heap after every borrowing task has finished.
    pub unsafe fn share_heap(&mut self, heap: std::sync::Arc<crate::task_heap::Heap>) {
        self.heap = std::cell::OnceCell::from(heap);
        self.owns_heap = false;
    }

    /// Relinquish a serial dispatcher's allocation custody between turns.
    /// Live blocks retain their original pages and payer identities.
    /// # Safety
    /// This context borrows its heap. It must acquire a shared heap again
    /// before running guest code or teardown.
    pub unsafe fn detach_shared_heap(&mut self) {
        debug_assert!(!self.owns_heap);
        self.heap.take();
    }

    /// # Safety
    /// The funding domain belongs to this task. The heap constructor must
    /// return a fresh heap whose allocation and teardown this task owns.
    pub unsafe fn with_funding(
        current: Funding,
        (map_hash_key, map_fast_salt, map_strong_key): MapKeys,
        make_heap: fn() -> std::sync::Arc<crate::task_heap::Heap>,
    ) -> Self {
        current.normalize();
        let execution = crate::execution::Generation::current();
        let root_limit = current.capacity();
        Self {
            current,
            events: 0,
            steps: if execution.is_some_and(crate::execution::Generation::is_contained) {
                steps::EMBED_QUANTUM
            } else {
                steps::UNBOUNDED
            },
            step_bounds: crate::steps::Bounds::default(),
            step_ids: crate::steps::Ids::default(),
            heap_heads: std::ptr::null(),
            execution: execution.map_or(std::ptr::null(), std::ptr::from_ref),
            #[cfg(feature = "testing")]
            step_observation: None,
            step_slice_tail: crate::steps::SLICE,
            import_credit: None,
            contained_active: false,
            activation: None,
            contained_release: false,
            regions: region::RegionCache::default(),
            heap: std::cell::OnceCell::new(),
            run: std::ptr::null(),
            stack_limit: 0,
            stack_floor: 0,
            map_hash_key,
            map_fast_salt,
            map_strong_key,
            site_owner: std::ptr::null(),
            allocation_custody: u8::from(
                execution.is_some_and(crate::execution::Generation::is_contained),
            ),
            cancel_requested: AtomicBool::new(false),
            owns_heap: true,
            cancel_shield: 0,
            finalizing: 0,
            bound_depth: 0,
            limit_fast: std::ptr::null_mut(),
            unwind_bounds: None,
            primary: None,
            causes: causes::Causes::default(),
            task_record: None,
            active_resource: std::ptr::null_mut(),
            host_files: crate::unit::files::HostFiles::Installed(std::ptr::null_mut()),
            frame_lists: crate::frame_list::FrameLists::new(
                execution.and_then(crate::execution::Generation::frame_charges),
            ),
            admitting: std::cell::Cell::new(None),
            foreign: std::ptr::null(),
            contained: None,
            root_limit,
            executable_entry: false,
            root_refusal: std::ptr::null(),
            glue: Vec::new(),
            make_heap,
            scratch: None,
        }
    }

    /// Replace the active funding domain and invalidate the cached fast-path pointer.
    #[inline]
    pub fn swap_funding(&mut self, next: Funding) -> Funding {
        self.limit_fast = std::ptr::null_mut();
        std::mem::replace(&mut self.current, next)
    }

    /// Harness-only transfer of an owned descriptor into this run's socket records.
    /// # Safety
    /// The fixture runs inside hirsel_core_run, which pins the descriptor registry.
    #[cfg(feature = "testing")]
    pub unsafe fn adopt_fixture_socket(&mut self, fd: std::os::fd::OwnedFd) -> u64 {
        unsafe {
            (*self.host_files.open())
                .insert(fd)
                .unwrap_or_else(|| crate::run_stop::stop_static(b"HostHandles"))
        }
    }
    /// Sets a fixture's program allowance, excluding its original primary
    /// cell, while preserving the scheduler's payer domain.
    #[cfg(feature = "testing")]
    pub fn set_test_available(&mut self, bytes: u64) {
        if self.task_record.is_some()
            && let Some(primary) = &mut self.primary
        {
            primary.exclude_startup_from_test_limit();
        }
        self.current.set_test_available(bytes);
    }

    #[cfg(feature = "testing")]
    pub fn set_test_map_key(&mut self, key: &[u8; 16]) {
        self.set_map_keys(map_keys(key));
    }

    #[cfg(feature = "testing")]
    pub fn inject_admission(&mut self, n: usize, later: bool) {
        self.current.inject(n, later);
    }
    #[cfg(feature = "testing")]
    pub fn admission_attempts(&self) -> usize {
        self.current.attempts()
    }
    /// Native emitter pointer to the frozen current-limit prefix. Dereferencing
    /// requires the task-exclusive discipline of the C ABI.
    #[inline(always)]
    pub fn limit_record(&self) -> *mut crate::limit::LimitRecord {
        self.current.raw_local()
    }

    #[inline]
    pub fn available(&self) -> u64 {
        // SAFETY: native entry/resume and every limit/grant transition install
        // this context's live canonical record before it can execute.
        unsafe { (*self.limit_record()).available }
    }

    #[inline]
    pub fn limit_enter(&mut self, bytes: u64) -> Result<(), Capacity> {
        self.current.enter(bytes)?;
        self.entered_bound();
        Ok(())
    }

    #[inline(always)]
    fn entered_bound(&mut self) {
        self.bound_depth = self.bound_depth.wrapping_add(1);
        self.unwind_bounds = Some(Self::unwind_bounds);
        #[cfg(not(any(
            feature = "prof",
            feature = "record",
            feature = "unit-check",
            feature = "testing",
            feature = "charge-observation"
        )))]
        {
            self.limit_fast = self.current.fast_scope_ptr();
        }
    }

    fn unwind_bounds(&mut self) {
        while self.bound_depth != 0 {
            self.limit_exit();
        }
    }

    #[inline]
    pub fn limit_exit(&mut self) {
        self.bound_depth = self.bound_depth.wrapping_sub(1);
        #[cfg(feature = "prof")]
        {
            self.payer()
                .operations()
                .exit_scope(self.limit_record().addr(), self.available());
        }
        self.current.exit();
    }

    #[inline]
    pub(crate) fn payer(&self) -> crate::funding::Payer {
        unsafe { crate::funding::Payer::from_current(self.limit_record()) }
    }

    /// Running task id without a TLS lookup when executing under a scheduler.
    #[inline(always)]
    pub(crate) fn running_id(&self) -> u64 {
        if self.events != 0 {
            // SAFETY: while a scheduler task runs, `events` points to its pinned RunningTask.
            unsafe { (*(self.events as *const crate::tasks::running::RunningTask)).id }
        } else {
            crate::tasks::running::current_id()
        }
    }

    /// Run the physical allocation for `charge`, already admitted against
    /// `payer`. A contained context keeps the charge until the allocator
    /// returns, so a stop raised inside settles it when the context drops.
    #[inline(always)]
    /// # Safety
    /// The supplied payer already owns this charge. The operation either
    /// returns the allocation or stops the task with its charge still pending.
    pub unsafe fn admitted<T>(
        &self,
        payer: crate::funding::Payer,
        charge: u64,
        allocate: impl FnOnce() -> T,
    ) -> T {
        if self.allocation_custody == 0 {
            return allocate();
        }
        debug_assert!(self.admitting.get().is_none());
        self.admitting.set(Some((payer, charge)));
        let value = allocate();
        self.admitting.set(None);
        value
    }

    /// Drops the context in the kernel, so its owner carries no second drop path.
    #[inline(never)]
    pub fn release(self) {}
}

impl Drop for Context {
    fn drop(&mut self) {
        // Release all context-owned heap blocks and limit charges while both
        // `self.current` and `self.heap` are still live and open.
        if let Some(scratch) = self.scratch.take() {
            // SAFETY: `scratch` owns the boxed `TaskScratch` installed by
            // `alloc_scratch`; its teardown discards any decode journal,
            // refunds open isolate cells, and drops the box.
            let teardown = unsafe { (*scratch.as_ptr()).teardown };
            teardown(self, scratch);
        }
        if let Some((payer, charge)) = self.admitting.take() {
            payer.settle(charge);
        }
        self.frame_lists = Default::default();
        self.causes = causes::Causes::default();
        self.primary = None;
        self.task_record = None;
        self.regions = region::RegionCache::default();
        self.contained = None;
        if let Some(unwind) = self.unwind_bounds {
            unwind(self);
        }
        if let Some(heap) = self.heap.take().filter(|_| self.owns_heap) {
            // SAFETY: context destruction has exclusive custody and runs once.
            unsafe { heap.close() };
        }
    }
}

pub fn new(bytes: u64) -> Context {
    with_funding(crate::limit::Scheduler::root(bytes), default_keys())
}

pub fn default_keys() -> MapKeys {
    static DEFAULT_KEYS: std::sync::OnceLock<MapKeys> = std::sync::OnceLock::new();
    *DEFAULT_KEYS.get_or_init(|| crate::map_keys(&[0; 16]))
}

pub fn with_funding(current: Funding, keys: MapKeys) -> Context {
    // SAFETY: the scheduler owns this domain and new_heap constructs a fresh task heap.
    unsafe { Context::with_funding(current, keys, crate::task_heap::executing::new_heap) }
}

pub fn with_unit_heap(bytes: u64, keys: MapKeys) -> Context {
    let mut context = with_funding(crate::limit::Scheduler::root(bytes), keys);
    if let Some(heap) = crate::units::heap_for_context() {
        unsafe { context.share_heap(heap) };
    }
    context
}
