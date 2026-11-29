//! Guard publication and writable room on the current worker stack.
use crate::run_stop::Stop;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering, Ordering::Release, compiler_fence};

/// Classification of the active guarded stack at the fault boundary (EMB-3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum StackKind {
    None = 0,
    /// Hirsel fiber stack: guard hits -> contained `Stack`; refused growth ->
    /// contained `HostMemory` + stack retirement.
    Recoverable = 1,
    /// Synchronous foreign thunk / host stack (`Stack::call`): guard hits or
    /// refused growth NEVER rewrite `ucontext`; forwarded to previous action.
    Native = 2,
}

impl StackKind {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Recoverable,
            2 => Self::Native,
            _ => Self::None,
        }
    }
}

pub struct Guard {
    base: AtomicUsize,
    guard_end: AtomicUsize,
    top: AtomicUsize,
    kind: AtomicU8,
}

impl Guard {
    pub const fn empty() -> Self {
        Self {
            base: AtomicUsize::new(0),
            guard_end: AtomicUsize::new(0),
            top: AtomicUsize::new(0),
            kind: AtomicU8::new(StackKind::None as u8),
        }
    }
    #[inline(always)]
    pub fn active(&self) -> bool {
        self.kind.load(Ordering::Relaxed) != StackKind::None as u8
    }
    #[inline(always)]
    pub fn set(&self, base: usize, guard_end: usize, top: usize, kind: StackKind) {
        // Clear kind first so a signal mid-update never sees mismatched bounds.
        self.kind.store(StackKind::None as u8, Ordering::Relaxed);
        compiler_fence(Ordering::SeqCst);
        self.base.store(base, Ordering::Relaxed);
        self.guard_end.store(guard_end, Ordering::Relaxed);
        self.top.store(top, Ordering::Relaxed);
        compiler_fence(Ordering::SeqCst);
        self.kind.store(kind as u8, Ordering::Relaxed);
        compiler_fence(Ordering::SeqCst);
    }

    #[inline(always)]
    pub fn bounds(&self) -> (usize, usize, usize, StackKind) {
        let kind = StackKind::from_u8(self.kind.load(Ordering::Relaxed));
        if kind == StackKind::None {
            return (0, 0, 0, StackKind::None);
        }
        (
            self.base.load(Ordering::Relaxed),
            self.guard_end.load(Ordering::Relaxed),
            self.top.load(Ordering::Relaxed),
            kind,
        )
    }
    /// Ensure at least `bytes` of **already-writable** stack below the current
    /// stack pointer (EMB-3 "The guard rule").
    ///
    /// - Outside a guarded stack: returns `Ok(())`.
    /// - If `bytes` fits above `*low_word(top)`: fast-path `Ok(())` (zero syscalls).
    /// - If `bytes` would cross the hard guard page: returns `Err(Stop("Stack"))`
    ///   without hitting the guard page.
    /// - If `bytes` fits above the hard guard but crosses `low_word`: pre-commits
    ///   the intervening pages with `mprotect` before any lock/libc entry; on
    ///   `mprotect` failure, marks the stack retired and returns `Err(Stop("HostMemory"))`.
    /// # Safety
    /// The calling thread owns this guard and is executing on its registered stack.
    /// The bounds and header must remain valid through the room check.
    #[inline(always)]
    pub unsafe fn room(&self, bytes: usize) -> Result<(), Stop> {
        let (base, guard_end, top, kind) = self.bounds();
        if kind == StackKind::None || guard_end == 0 {
            return Ok(());
        }
        let here = 0u8;
        let sp = std::hint::black_box(&here as *const u8).addr();
        // SAFETY: active guarded stack's top header page is always writable.
        let low = unsafe { *low_word(top) };
        if sp >= low && sp - low >= bytes {
            return Ok(());
        }
        room_slow(base, guard_end, top, sp, low, bytes)
    }
}

#[cold]
#[inline(never)]
fn room_slow(
    base: usize,
    guard_end: usize,
    top: usize,
    sp: usize,
    low: usize,
    bytes: usize,
) -> Result<(), Stop> {
    if sp < guard_end || sp - guard_end < bytes {
        return Err(Stop::from_static(b"Stack"));
    }
    let page_bytes = guard_end - base;
    let target = (sp - bytes) & !(page_bytes - 1);
    let from = target.max(guard_end);
    if from < low {
        // SAFETY: `[from, low)` lies strictly inside this stack's private
        // mapping above its guard page and below its current low-water mark.
        let rc = unsafe {
            libc::mprotect(
                std::ptr::with_exposed_provenance_mut(from),
                low - from,
                libc::PROT_READ | libc::PROT_WRITE,
            )
        };
        if rc != 0 {
            // Fail closed: do not advance low_word; retire this stack whole.
            // SAFETY: header page is always writable.
            unsafe { (*retired_word(top)).store(1, Release) };
            return Err(Stop::from_static(b"HostMemory"));
        }
        // SAFETY: `mprotect` succeeded, so `[from, top)` is writable.
        unsafe { *low_word(top) = from };
    }
    Ok(())
}

/// The low-water word of the stack whose reservation ends at `top`.
pub fn low_word(top: usize) -> *mut usize {
    std::ptr::with_exposed_provenance_mut::<usize>(top - size_of::<usize>())
}

/// Async-signal-safe retired flag stored in the unused half of `HEADER`.
pub fn retired_word(top: usize) -> *const AtomicUsize {
    std::ptr::with_exposed_provenance::<AtomicUsize>(top - 2 * size_of::<usize>())
}
