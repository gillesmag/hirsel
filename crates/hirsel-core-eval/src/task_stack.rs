//! Evaluator task stacks. Each task runs as a fiber on its own mapping, switched
//! by the driver on the thread that runs the program (hirsel-stack's switch, as
//! native fibers use). A mapping reserves FAIL-17's reservation above one guard
//! page, all of it inaccessible at first. Its pages become writable from the top
//! down as the task deepens: every check point ([`ensure`]) keeps [`RED`] bytes
//! below its stack pointer writable, growing by whole [`GRAIN`]s. So a task's
//! stack counts against the data limit (`RLIMIT_DATA`) for the pages it made
//! writable, as a native task's does for the pages it touched, and a growth the
//! limit refuses stops the run with `HostMemory`, never a fault.
//!
//! The evaluator's own calls between two check points fit in [`RED`]. A library
//! call that needs more and never parks (signing, verifying and key generation)
//! runs through [`on_host`] on the driver's stack, the thread's own, as native
//! runs a non-suspending foreign call on its host stack.
use super::RunStop;
use std::cell::Cell;
use std::ptr::NonNull;

/// The host stack a check point keeps writable beneath it: the evaluator's own
/// calls between two check points (an activation's dispatch frames, or one
/// provider operation with the calls it makes) fit in it.
pub(super) const RED: usize = 64 << 10;
/// The unit a stack grows by: a whole page on every host (16 KiB on Apple's).
const GRAIN: usize = 16 << 10;
/// Bytes a mapping reserves above its guard page.
pub(super) const RESERVE: usize = hirsel_core_layout::stack::RESERVATION as usize;
/// The bytes a fresh stack starts with writable: its first frames and [`RED`]
/// beneath them, so the task reaches its first check point without growing.
const INITIAL: usize = RED + GRAIN;

thread_local! {
    /// The running fiber's `(floor, low)`: the lowest address it may make
    /// writable and its lowest writable one; `(0, 0)` off a fiber.
    pub(super) static COMMITTED: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    /// The running fiber's switch state; null off a fiber.
    pub(super) static CURRENT: Cell<*mut Switch> = const { Cell::new(std::ptr::null_mut()) };
}

/// A fiber's saved stack pointers and its pending host call, which the driver
/// and the task share.
pub(super) struct Switch {
    /// The task's stack pointer while it is switched out.
    pub(super) sp: *mut u8,
    /// The driver's stack pointer while the task runs.
    pub(super) driver: *mut u8,
    call: Option<NonNull<dyn FnMut()>>,
}
impl Default for Switch {
    fn default() -> Self {
        Self {
            sp: std::ptr::null_mut(),
            driver: std::ptr::null_mut(),
            call: None,
        }
    }
}

/// Whether the running code is a task on its fiber's stack (not a host call).
pub(super) fn on_fiber() -> bool {
    !CURRENT.get().is_null()
}

/// Run `f` on the driver's stack while the task waits on its own: for a call
/// that never parks and may need more than [`RED`]. A panic in `f` goes on in
/// the task.
pub(super) fn on_host<R>(f: impl FnOnce() -> R) -> R {
    let s = CURRENT.get();
    if s.is_null() {
        return f();
    }
    let mut f = Some(f);
    let mut out = None;
    let mut call = || {
        let f = f.take().expect("one host call");
        out = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)));
    };
    let call: NonNull<dyn FnMut() + '_> = NonNull::from(&mut call as &mut dyn FnMut());
    // SAFETY: the driver runs the call before it switches back here, while this
    // frame, which owns everything the call borrows, waits; so the erased
    // lifetime is never outlived.
    unsafe {
        (*s).call = Some(std::mem::transmute::<
            NonNull<dyn FnMut() + '_>,
            NonNull<dyn FnMut()>,
        >(call));
        hirsel_stack::switch(&raw mut (*s).sp, (*s).driver);
    }
    match out.expect("the host ran the call") {
        Ok(r) => r,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

/// On the driver, after a switch back from the fiber with switch state `s`:
/// run each host call it asks for and switch back to it, until it switches
/// back for anything else.
///
/// # Safety
/// `s` is the fiber's, which just switched to the driver and is pinned.
pub(super) unsafe fn serve(s: *mut Switch) {
    // SAFETY: as the caller promises; a call never unwinds (`on_host` catches).
    unsafe {
        while let Some(mut call) = (*s).call.take() {
            let committed = COMMITTED.replace((0, 0));
            let current = CURRENT.replace(std::ptr::null_mut());
            call.as_mut()();
            COMMITTED.set(committed);
            CURRENT.set(current);
            hirsel_stack::switch(&raw mut (*s).driver, (*s).sp);
        }
    }
}

/// Keep [`RED`] bytes below `sp` writable on the running fiber.
#[inline(always)]
pub(super) fn ensure(sp: usize) {
    let (floor, low) = COMMITTED.get();
    if sp.saturating_sub(RED) < low {
        grow(sp, floor, low);
    }
}

#[cold]
#[inline(never)]
fn grow(sp: usize, floor: usize, low: usize) {
    let want = (sp.saturating_sub(RED) & !(GRAIN - 1)).max(floor);
    if want < low {
        // SAFETY: `[want, low)` lies inside the running fiber's own reservation,
        // above its guard page, and holds no live data.
        let refused = unsafe {
            libc::mprotect(
                std::ptr::with_exposed_provenance_mut(want),
                low - want,
                libc::PROT_READ | libc::PROT_WRITE,
            )
        } != 0;
        if refused {
            std::panic::resume_unwind(Box::new(RunStop("HostMemory")));
        }
        COMMITTED.set((floor, want));
    }
}

/// One task's mapping: a guard page, then [`RESERVE`] bytes.
pub(super) struct Stack {
    base: NonNull<u8>,
    len: usize,
    page: usize,
}

impl Stack {
    /// A fresh mapping with its top [`INITIAL`] bytes writable, or `None` when
    /// the host refuses either step.
    pub(super) fn new() -> Option<Self> {
        // SAFETY: sysconf has no preconditions.
        let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        let len = page + RESERVE;
        // SAFETY: a fresh private inaccessible mapping; then its top pages are
        // made writable.
        unsafe {
            let raw = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            );
            if raw == libc::MAP_FAILED {
                return None;
            }
            let stack = Self {
                base: NonNull::new_unchecked(raw.cast()),
                len,
                page,
            };
            let low = stack.top() - INITIAL;
            if libc::mprotect(
                std::ptr::with_exposed_provenance_mut(low),
                INITIAL,
                libc::PROT_READ | libc::PROT_WRITE,
            ) != 0
            {
                return None;
            }
            Some(stack)
        }
    }

    /// One past the highest byte.
    pub(super) fn top(&self) -> usize {
        self.base.as_ptr().expose_provenance() + self.len
    }

    /// The `(floor, low)` a fresh stack runs with ([`COMMITTED`]).
    pub(super) fn committed(&self) -> (usize, usize) {
        (
            self.base.as_ptr().expose_provenance() + self.page,
            self.top() - INITIAL,
        )
    }

    /// Place the first frame of a fiber that runs `entry(first)`; returns its
    /// stack pointer.
    ///
    /// # Safety
    /// The stack is fresh, and `first` outlives the fiber.
    pub(super) unsafe fn prepare(&self, entry: hirsel_stack::Entry, first: *mut u8) -> *mut u8 {
        let words = hirsel_stack::initial_frame(entry, first, std::ptr::null_mut());
        // A 16-byte gap below the top keeps the frame's stack pointer 16-aligned.
        let start = self.top() - 16 - size_of_val(&words);
        let start = std::ptr::with_exposed_provenance_mut::<u8>(start);
        // SAFETY: the frame lies in the writable top of this fresh stack.
        unsafe {
            std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), start, size_of_val(&words))
        };
        start
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        // SAFETY: the mapping is this stack's own and no fiber runs on it.
        unsafe { libc::munmap(self.base.as_ptr().cast(), self.len) };
    }
}
