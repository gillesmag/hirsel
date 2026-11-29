//! The guarded stack one turn of a pooled Unit runs on (PACK-18).
use std::ptr::NonNull;

pub(crate) struct UnitStack {
    base: NonNull<u8>,
    pub(super) len: usize,
}

// SAFETY: ownership of the mapping moves with the stack. A worker gives it
// back only after switching to its host stack for the last time.
unsafe impl Send for UnitStack {}

impl UnitStack {
    pub(super) fn new(usable_bytes: usize) -> Self {
        let guard = hirsel_rt_kernel::extent::page_bytes();
        let len = usable_bytes + guard;
        // SAFETY: allocate a private stack and make its lowest page inaccessible.
        unsafe {
            let raw = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            );
            if raw == libc::MAP_FAILED || libc::mprotect(raw, guard, libc::PROT_NONE) != 0 {
                if raw != libc::MAP_FAILED {
                    libc::munmap(raw, len);
                }
                hirsel_rt_kernel::run_stop::stop_static(b"UnitStack");
            }
            Self {
                base: NonNull::new_unchecked(raw.cast()),
                len,
            }
        }
    }

    pub(super) fn top(&self) -> *mut u8 {
        // SAFETY: the end address is within one mapping, one past its last byte.
        unsafe { self.base.as_ptr().add(self.len) }
    }

    pub(crate) fn sanitizer_bounds(&self) -> hirsel_stack::sanitizer::StackBounds {
        let guard = hirsel_rt_kernel::extent::page_bytes();
        // SAFETY: `guard` lies within this unit stack's mapping.
        let bottom = unsafe { self.base.as_ptr().add(guard) };
        hirsel_stack::sanitizer::StackBounds::from_raw(bottom, self.len - guard - 16)
    }

    /// Write an initial entry frame at the top of this unit stack and return its `sp`.
    /// # Safety
    /// The caller exclusively owns this idle stack.
    pub(crate) unsafe fn prepare_frame(&self, entry: hirsel_stack::Entry, arg: *mut u8) -> *mut u8 {
        let words = hirsel_stack::initial_frame(entry, arg, std::ptr::null_mut());
        // SAFETY: the top of the unit stack is 16-aligned and writable.
        unsafe {
            let (bottom, size) = self.sanitizer_bounds().into_raw();
            hirsel_stack::sanitizer::asan_unpoison(bottom, size);
            let start = self.top().sub(16 + size_of_val(&words));
            std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), start, size_of_val(&words));
            start
        }
    }
}

impl Drop for UnitStack {
    fn drop(&mut self) {
        // SAFETY: the stack owns this mapping and nobody is running on it.
        unsafe { libc::munmap(self.base.as_ptr().cast(), self.len) };
    }
}
