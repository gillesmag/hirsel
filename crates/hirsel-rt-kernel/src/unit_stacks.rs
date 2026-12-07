//! The guarded stack one turn of a pooled Unit runs on (PACK-18).
use std::{cell::UnsafeCell, ptr::NonNull};

/// The top 96 bytes are outside the guest stack bounds on every target.
const HEADER_BYTES: usize = 96;

struct Header {
    len: usize,
    sp: UnsafeCell<*mut u8>,
    fault: UnsafeCell<crate::worker_fault::SuspendedFault>,
}

const _: () = assert!(size_of::<Header>() <= HEADER_BYTES && HEADER_BYTES.is_multiple_of(16));

pub struct UnitStack(NonNull<Header>);

// SAFETY: ownership of the mapping moves with the stack. A worker gives it
// back only after switching to its host stack for the last time.
unsafe impl Send for UnitStack {}

impl UnitStack {
    pub(crate) fn into_raw(self) -> usize {
        std::mem::ManuallyDrop::new(self)
            .0
            .as_ptr()
            .expose_provenance()
    }

    /// # Safety
    /// The word came from into_raw and its stack has no other owner.
    pub(crate) unsafe fn from_raw(word: usize) -> Self {
        Self(unsafe { NonNull::new_unchecked(std::ptr::with_exposed_provenance_mut(word)) })
    }

    pub fn new(usable_bytes: usize) -> Self {
        Self::try_new(usable_bytes).unwrap_or_else(|stop| crate::run_stop::raise(stop))
    }

    pub(super) fn try_new(usable_bytes: usize) -> Result<Self, crate::run_stop::Stop> {
        let guard = crate::extent::page_bytes();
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
                return Err(crate::run_stop::Stop::from_static(b"HostMemory"));
            }
            let header = raw.cast::<u8>().add(len - HEADER_BYTES).cast::<Header>();
            header.write(Header {
                len,
                sp: UnsafeCell::new(std::ptr::null_mut()),
                fault: UnsafeCell::new(crate::worker_fault::SuspendedFault::empty()),
            });
            Ok(Self(NonNull::new_unchecked(header)))
        }
    }

    pub fn len(&self) -> usize {
        // SAFETY: the header stays mapped until the sole owner releases it.
        unsafe { self.0.as_ref().len }
    }

    fn base(&self) -> *mut u8 {
        self.0
            .as_ptr()
            .cast::<u8>()
            .wrapping_sub(self.len() - HEADER_BYTES)
    }

    pub(crate) fn saved_sp(&self) -> *mut *mut u8 {
        // SAFETY: only the current worker can switch this stack.
        unsafe { self.0.as_ref().sp.get() }
    }

    pub(crate) fn saved_fault(&self) -> *mut crate::worker_fault::SuspendedFault {
        // SAFETY: only the current worker can switch this stack.
        unsafe { self.0.as_ref().fault.get() }
    }

    pub(crate) fn sanitizer_bounds(&self) -> hirsel_stack::sanitizer::StackBounds {
        let guard = crate::extent::page_bytes();
        // SAFETY: `guard` lies within this unit stack's mapping.
        let bottom = unsafe { self.base().add(guard) };
        hirsel_stack::sanitizer::StackBounds::from_raw(bottom, self.len() - guard - HEADER_BYTES)
    }

    /// Write an initial entry frame at the top of this unit stack and return its `sp`.
    /// # Safety
    /// The caller exclusively owns this idle stack.
    pub(crate) unsafe fn prepare_frame(&self, entry: hirsel_stack::Entry, arg: *mut u8) -> *mut u8 {
        let words = hirsel_stack::initial_frame(entry, arg, std::ptr::null_mut());
        // SAFETY: the top of the unit stack is 16-aligned and writable.
        unsafe {
            *self.saved_fault() = crate::worker_fault::SuspendedFault::empty();
            let (bottom, size) = self.sanitizer_bounds().into_raw();
            hirsel_stack::sanitizer::asan_unpoison(bottom, size);
            let start = self.0.as_ptr().cast::<u8>().sub(size_of_val(&words));
            std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), start, size_of_val(&words));
            start
        }
    }
}

impl Drop for UnitStack {
    fn drop(&mut self) {
        // SAFETY: the stack owns this mapping and nobody is running on it.
        unsafe { libc::munmap(self.base().cast(), self.len()) };
    }
}
