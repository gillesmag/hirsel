//! Worker fault slots, stack bounds and scoped generation bindings.
use crate::{
    run_stop::{RunEnd, Stop},
    stack_guard::{Guard, StackKind},
};
use std::{
    ptr,
    sync::atomic::{AtomicPtr, AtomicUsize, Ordering, compiler_fence},
};

/// Stack room checked before taking a lock or entering libc/allocator on a
/// fiber stack (EMB-3 "The guard rule").
pub const RUNTIME_ROOM: usize = 16 << 10;

/// Check writable room on the active worker stack before entering native code.
#[inline(always)]
pub fn room(bytes: usize) -> Result<(), Stop> {
    let Some(slot) = current_slot() else {
        return Ok(());
    };
    // SAFETY: this worker owns its registered stack and the pinned guard.
    unsafe { slot.guard.room(bytes) }
}

/// Per-worker fault and stop descriptor stored in a process-static table so the
/// signal handler never touches Rust `thread_local!` on arbitrary host threads.
#[repr(align(64))]
pub struct WorkerFaultSlot {
    tid: AtomicUsize,
    guard: Guard,
    /// Pointer to the worker's `idle: *mut u8` stack pointer slot saved by
    /// `hirsel_stack::switch`. Null when not running a recoverable fiber.
    idle_ptr: AtomicPtr<*mut u8>,
    /// Sanitizer fiber metadata for returning to `idle_ptr` on abort/stop.
    idle_asan_bottom: AtomicPtr<u8>,
    idle_asan_size: AtomicUsize,
    idle_tsan_fiber: AtomicPtr<u8>,
    /// Active generation end slot for this thread, or null outside a run.
    generation: AtomicPtr<RunEnd>,
}

impl WorkerFaultSlot {
    #[inline(always)]
    pub fn generation(&self) -> *mut RunEnd {
        self.generation.load(Ordering::Acquire)
    }
    #[inline(always)]
    pub fn idle_ptr(&self) -> *mut *mut u8 {
        self.idle_ptr.load(Ordering::Relaxed)
    }
    #[inline(always)]
    pub fn bounds(&self) -> (usize, usize, usize, StackKind) {
        self.guard.bounds()
    }
    /// # Safety
    /// The worker owns the slot and the bounds describe its live, pinned stack.
    #[inline(always)]
    pub unsafe fn set_guard(&self, base: usize, end: usize, top: usize, kind: StackKind) {
        self.guard.set(base, end, top, kind);
    }
    /// # Safety
    /// Called by the owner while leaving this stack, or in its fault handler.
    #[inline(always)]
    pub unsafe fn clear_guard(&self) {
        self.guard.set(0, 0, 0, StackKind::None);
    }
    const fn empty() -> Self {
        Self {
            tid: AtomicUsize::new(0),
            guard: Guard::empty(),
            idle_ptr: AtomicPtr::new(ptr::null_mut()),
            idle_asan_bottom: AtomicPtr::new(ptr::null_mut()),
            idle_asan_size: AtomicUsize::new(0),
            idle_tsan_fiber: AtomicPtr::new(ptr::null_mut()),
            generation: AtomicPtr::new(ptr::null_mut()),
        }
    }

    #[inline(always)]
    pub fn get_idle_sanitizer(
        &self,
    ) -> (
        hirsel_stack::sanitizer::StackBounds,
        hirsel_stack::sanitizer::TsanFiber,
    ) {
        let bottom = self.idle_asan_bottom.load(Ordering::Relaxed);
        let size = self.idle_asan_size.load(Ordering::Relaxed);
        let tsan = self.idle_tsan_fiber.load(Ordering::Relaxed);
        (
            hirsel_stack::sanitizer::StackBounds::from_raw(bottom, size),
            hirsel_stack::sanitizer::TsanFiber::from_raw(tsan),
        )
    }
}

/// Slots come in chunks allocated as threads arrive and never freed, so the
/// signal handler walks published chunks without locks or allocation.
const CHUNK: usize = 256;
const MAX_CHUNKS: usize = 4096;
type Chunk = [WorkerFaultSlot; CHUNK];
static CHUNKS: [AtomicPtr<Chunk>; MAX_CHUNKS] =
    [const { AtomicPtr::new(ptr::null_mut()) }; MAX_CHUNKS];
static ACTIVE_SLOTS: AtomicUsize = AtomicUsize::new(0);
/// One past the highest slot ever claimed; every chunk below it is published.
static HIGH_WATER: AtomicUsize = AtomicUsize::new(0);

/// The slot at `index`, whose chunk is published.
#[inline(always)]
fn slot(index: usize) -> &'static WorkerFaultSlot {
    let chunk = CHUNKS[index / CHUNK].load(Ordering::Acquire);
    debug_assert!(!chunk.is_null());
    // SAFETY: published chunks are leaked, so they live for the process.
    unsafe { &(*chunk)[index % CHUNK] }
}

/// The chunk holding `index`, published by this call if no thread has yet.
#[expect(clippy::unreachable, reason = "the iterator yields CHUNK slots")]
fn chunk(index: usize) -> &'static Chunk {
    let Some(cell) = CHUNKS.get(index / CHUNK) else {
        crate::run_stop::stop_static(b"HostMemory");
    };
    let current = cell.load(Ordering::Acquire);
    if !current.is_null() {
        // SAFETY: as `slot`.
        return unsafe { &*current };
    }
    // Built in place on the heap: this may run on a small fiber stack.
    let fresh: Box<Chunk> = (0..CHUNK)
        .map(|_| WorkerFaultSlot::empty())
        .collect::<Box<[_]>>()
        .try_into()
        .unwrap_or_else(|_| unreachable!("CHUNK slots"));
    let fresh = Box::into_raw(fresh);
    match cell.compare_exchange(ptr::null_mut(), fresh, Ordering::AcqRel, Ordering::Acquire) {
        // SAFETY: as `slot`.
        Ok(_) => unsafe { &*fresh },
        Err(won) => {
            // SAFETY: `fresh` was never published.
            drop(unsafe { Box::from_raw(fresh) });
            // SAFETY: as `slot`.
            unsafe { &*won }
        }
    }
}

#[inline(always)]
fn current_tid() -> usize {
    // SAFETY: pthread_self is async-signal-safe and returns a non-zero thread id.
    let raw = unsafe { libc::pthread_self() as usize };
    // Guard against theoretical zero tid.
    if raw == 0 { 1 } else { raw }
}

/// Async-signal-safe lookup of the current thread's fault slot. Returns `None`
/// on host threads that have never registered a Hirsel stack or generation.
#[inline]
pub fn find_current_slot_signal_safe() -> Option<&'static WorkerFaultSlot> {
    if ACTIVE_SLOTS.load(Ordering::Acquire) == 0 {
        return None;
    }
    let tid = current_tid();
    let limit = HIGH_WATER.load(Ordering::Acquire);
    let mut i = 0;
    while i < limit {
        let slot = slot(i);
        if slot.tid.load(Ordering::Acquire) == tid {
            return Some(slot);
        }
        i += 1;
    }
    None
}

// Per-thread cached index into SLOTS (or usize::MAX when unregistered).
// `moved_tls!` ensures no address is cached across a unit stack switch.
crate::moved_tls! { static SLOT_INDEX: usize = usize::MAX; }
crate::moved_tls! { static SLOT_DEPTH: usize = 0; }

struct SlotThreadCleanup;
impl Drop for SlotThreadCleanup {
    fn drop(&mut self) {
        let idx = SLOT_INDEX.get();
        if idx != usize::MAX {
            let slot = slot(idx);
            slot.guard.set(0, 0, 0, StackKind::None);
            slot.idle_ptr.store(ptr::null_mut(), Ordering::Relaxed);
            slot.generation.store(ptr::null_mut(), Ordering::Release);
            SLOT_DEPTH.set(0);
            SLOT_INDEX.set(usize::MAX);
            slot.tid.store(0, Ordering::Release);
            ACTIVE_SLOTS.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

thread_local! {
    static SLOT_CLEANUP: SlotThreadCleanup = const { SlotThreadCleanup };
}

#[expect(clippy::unreachable, reason = "exhaustion stops with HostMemory")]
fn acquire_slot() -> usize {
    let existing = SLOT_INDEX.get();
    if existing != usize::MAX {
        return existing;
    }
    let _ = SLOT_CLEANUP.try_with(|_| ());
    let tid = current_tid();
    // Reclaim any stale slot left behind by an exited thread whose pthread_t
    // was recycled by the OS (SLOT_INDEX is usize::MAX on this live thread).
    let limit = HIGH_WATER.load(Ordering::Acquire);
    for i in 0..limit {
        let slot = slot(i);
        if slot.tid.load(Ordering::Acquire) == tid {
            slot.guard.set(0, 0, 0, StackKind::None);
            slot.idle_ptr.store(ptr::null_mut(), Ordering::Relaxed);
            slot.generation.store(ptr::null_mut(), Ordering::Release);
            SLOT_INDEX.set(i);
            return i;
        }
    }
    // Past the high water the chunk is published before the slot is claimed,
    // and the high water rises only after, so a scan never meets a null chunk.
    for i in 0.. {
        let slot = &chunk(i)[i % CHUNK];
        if slot
            .tid
            .compare_exchange(0, tid, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            HIGH_WATER.fetch_max(i + 1, Ordering::AcqRel);
            ACTIVE_SLOTS.fetch_add(1, Ordering::AcqRel);
            SLOT_INDEX.set(i);
            return i;
        }
    }
    unreachable!("slot indices end only in a HostMemory stop")
}

fn release_slot_if_idle() {
    if SLOT_DEPTH.get() != 0 {
        return;
    }
    let idx = SLOT_INDEX.get();
    if idx == usize::MAX {
        return;
    }
    let slot = slot(idx);
    if slot.guard.active()
        || !slot.generation.load(Ordering::Relaxed).is_null()
        || !slot.idle_ptr.load(Ordering::Relaxed).is_null()
    {
        return;
    }
    SLOT_INDEX.set(usize::MAX);
    slot.tid.store(0, Ordering::Release);
    ACTIVE_SLOTS.fetch_sub(1, Ordering::AcqRel);
}

#[inline(always)]
pub fn current_slot_or_acquire() -> &'static WorkerFaultSlot {
    slot(acquire_slot())
}

#[inline(always)]
pub fn current_slot() -> Option<&'static WorkerFaultSlot> {
    let idx = SLOT_INDEX.get();
    (idx != usize::MAX).then(|| slot(idx))
}

#[inline(always)]
pub fn current_slot_here() -> Option<&'static WorkerFaultSlot> {
    let idx = SLOT_INDEX.get_here();
    (idx != usize::MAX).then(|| slot(idx))
}

pub fn maybe_release_slot() {
    release_slot_if_idle();
}

/// Scoped attachment of the active stop record to the current thread. Restores the
/// previous generation pointer on drop and releases the fault slot if idle.
pub struct GenerationScope {
    slot_idx: usize,
    previous: *mut RunEnd,
}

impl GenerationScope {
    /// # Safety
    /// The pointer comes from the complete, pinned runtime execution descriptor,
    /// with its RunEnd at offset zero. Keep the entire descriptor alive through
    /// every use of the binding. Leave nested scopes in LIFO order on this worker.
    pub unsafe fn enter(generation: std::ptr::NonNull<RunEnd>) -> Self {
        let slot_idx = acquire_slot();
        SLOT_DEPTH.set(SLOT_DEPTH.get() + 1);
        let slot = slot(slot_idx);
        let previous = slot.generation.swap(generation.as_ptr(), Ordering::AcqRel);
        Self { slot_idx, previous }
    }
}

impl Drop for GenerationScope {
    fn drop(&mut self) {
        let slot = slot(self.slot_idx);
        slot.generation.store(self.previous, Ordering::Release);
        SLOT_DEPTH.set(SLOT_DEPTH.get() - 1);
        release_slot_if_idle();
    }
}

/// Set or clear the current fiber's worker-host resume pointer (`&mut run.idle`).
/// Only the owning worker writes its slot's pointer, and only that worker and
/// its own signal handler read it, so a load and a store replace a locked swap.
#[inline(always)]
/// # Safety
/// The worker pins the saved stack slot until it clears or replaces this pointer.
pub unsafe fn set_idle_ptr(idle: *const *mut u8) -> *mut *mut u8 {
    if idle.is_null() {
        if let Some(slot) = current_slot() {
            let prev = slot.idle_ptr.load(Ordering::Relaxed);
            slot.idle_ptr.store(ptr::null_mut(), Ordering::Relaxed);
            compiler_fence(Ordering::SeqCst);
            release_slot_if_idle();
            return prev;
        }
        return ptr::null_mut();
    }
    let slot = current_slot_or_acquire();
    let prev = slot.idle_ptr.load(Ordering::Relaxed);
    slot.idle_ptr.store(idle.cast_mut(), Ordering::Relaxed);
    compiler_fence(Ordering::SeqCst);
    prev
}

/// Per-worker fiber guard and dispatcher resume state moved off a worker thread
/// onto a suspended Unit's stack record while the Unit is parked. Keeping both
/// armed until the worker is back on its host stack (and reinstalling them on
/// the resuming worker's host stack before `switch_in`) guarantees a fiber stack
/// near its commit edge can always grow or recover a guard fault across a park.
#[derive(Clone, Copy)]
pub(crate) struct SuspendedFault {
    guard: ((usize, usize, usize), StackKind),
    idle_ptr: *mut *mut u8,
    idle_asan: hirsel_stack::sanitizer::StackBounds,
    idle_tsan: hirsel_stack::sanitizer::TsanFiber,
}

impl SuspendedFault {
    pub(crate) const fn empty() -> Self {
        Self {
            guard: ((0, 0, 0), StackKind::None),
            idle_ptr: ptr::null_mut(),
            idle_asan: hirsel_stack::sanitizer::StackBounds::EMPTY,
            idle_tsan: hirsel_stack::sanitizer::TsanFiber::NULL,
        }
    }

    /// Capture and clear this worker's fiber guard and dispatcher resume slot
    /// once back on the worker's host stack after a Unit switches out.
    ///
    /// # Safety
    /// Called on the worker's own host stack immediately after `switch_in`
    /// returns, while the worker's `ExecutionScope` still holds its fault slot.
    #[inline]
    pub(crate) unsafe fn capture_and_clear() -> Self {
        let Some(slot) = current_slot_here() else {
            return Self::empty();
        };
        let (base, end, top, kind) = slot.bounds();
        let idle_ptr = slot.idle_ptr();
        let (idle_asan, idle_tsan) = if idle_ptr.is_null() {
            (
                hirsel_stack::sanitizer::StackBounds::EMPTY,
                hirsel_stack::sanitizer::TsanFiber::NULL,
            )
        } else {
            slot.get_idle_sanitizer()
        };
        if kind != StackKind::None {
            // SAFETY: this worker is back on its host stack, clearing its own guard.
            unsafe { slot.clear_guard() };
        }
        if !idle_ptr.is_null() {
            slot.idle_ptr.store(ptr::null_mut(), Ordering::Relaxed);
            compiler_fence(Ordering::SeqCst);
        }
        Self {
            guard: ((base, end, top), kind),
            idle_ptr,
            idle_asan,
            idle_tsan,
        }
    }

    /// Reinstall a suspended Unit's fiber guard and dispatcher resume slot on
    /// this worker's host stack immediately before switching back onto the Unit.
    ///
    /// # Safety
    /// Called on the worker's own host stack right before `switch_in` onto the
    /// suspended stack whose bounds and pinned dispatcher `self` describes.
    #[inline]
    pub(crate) unsafe fn restore(self) {
        let ((base, end, top), kind) = self.guard;
        if kind == StackKind::None && self.idle_ptr.is_null() {
            return;
        }
        let slot = current_slot_or_acquire();
        if !self.idle_ptr.is_null() {
            let (bottom, size) = self.idle_asan.into_raw();
            slot.idle_asan_bottom
                .store(bottom.cast_mut(), Ordering::Relaxed);
            slot.idle_asan_size.store(size, Ordering::Relaxed);
            slot.idle_tsan_fiber
                .store(self.idle_tsan.into_raw(), Ordering::Relaxed);
            slot.idle_ptr.store(self.idle_ptr, Ordering::Relaxed);
            compiler_fence(Ordering::SeqCst);
        }
        if kind != StackKind::None {
            // SAFETY: the suspended fiber stack stays pinned through `switch_in`.
            unsafe { slot.set_guard(base, end, top, kind) };
        }
    }
}

/// Record the active scheduler's ASan stack bounds and TSan fiber handle on
/// the current worker slot so `raise`/`leave_on_ended` annotate their exit switch.
#[inline(always)]
/// # Safety
/// Both handles describe the saved host stack through the return switch.
pub unsafe fn set_idle_sanitizer(
    asan: hirsel_stack::sanitizer::StackBounds,
    tsan: hirsel_stack::sanitizer::TsanFiber,
) {
    if let Some(slot) = current_slot() {
        let (bottom, size) = asan.into_raw();
        slot.idle_asan_bottom
            .store(bottom.cast_mut(), Ordering::Relaxed);
        slot.idle_asan_size.store(size, Ordering::Relaxed);
        slot.idle_tsan_fiber
            .store(tsan.into_raw(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Joined;
    use std::sync::{Arc, Barrier};

    /// More live threads than the old fixed table held each get their own
    /// slot, and the signal-safe lookup finds that slot on each thread.
    #[test]
    fn slots_grow_past_a_fixed_table_and_each_thread_finds_its_own() {
        const THREADS: usize = 1100;
        let barrier = Arc::new(Barrier::new(THREADS));
        let threads: Vec<_> = (0..THREADS)
            .map(|_| {
                let barrier = barrier.clone();
                std::thread::Builder::new()
                    .stack_size(64 << 10)
                    .spawn(move || {
                        let mine = ptr::from_ref(current_slot_or_acquire()).addr();
                        // Every thread holds its slot while all the others claim theirs.
                        barrier.wait();
                        let found =
                            find_current_slot_signal_safe().map(|s| ptr::from_ref(s).addr());
                        barrier.wait();
                        (mine, found)
                    })
                    .unwrap()
            })
            .collect();
        let mut slots = std::collections::HashSet::new();
        for thread in threads {
            let (mine, found) = thread.joined();
            assert_eq!(
                found,
                Some(mine),
                "the signal-safe lookup missed this thread's slot"
            );
            assert!(slots.insert(mine), "two live threads shared a slot");
        }
    }
}
