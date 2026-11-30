use super::{Body, Task, TaskLayout, ValueLayout};
use hirsel_rt_kernel::{Context, code::ExecutionPin};
use std::{
    alloc::{Layout, alloc, dealloc},
    ptr::NonNull,
};

/// Non-root tasks own a context in the same allocation as their task and
/// payload. A root borrows the context supplied by its caller.
#[repr(C)]
pub(super) struct ChildTask {
    pub(super) task: Task,
    pub(super) context: std::mem::ManuallyDrop<Context>,
}

impl Drop for ChildTask {
    fn drop(&mut self) {
        // SAFETY: this child owns the initialized context. Return its unused
        // primary before dropping its record and result charges.
        unsafe { std::mem::ManuallyDrop::drop(&mut self.context) };
        drop(self.task.record.take());
    }
}

// Keep one small block per scheduler. Large or unusually aligned tasks must
// release their backing if the combined layout exceeds this bound.
pub(super) const MAX_SPARE_TASK_BYTES: usize = 4096;

/// Host bookkeeping storage, whose logical charge was already admitted whole.
pub(crate) struct Storage {
    pub(super) pointer: NonNull<u8>,
    pub(super) layout: Layout,
}
/// Input and result addresses supplied to a root body stay aligned and
/// disjoint while its worker changes. The owner consumes the result in place.
pub(crate) struct RootHomes {
    storage: Storage,
    result_offset: usize,
}

impl RootHomes {
    pub(crate) fn new(
        input: usize,
        result: usize,
    ) -> Result<Self, hirsel_rt_kernel::run_stop::Stop> {
        let invalid = |_| hirsel_rt_kernel::run_stop::Stop::from_static(b"HostMemory");
        let input = Layout::from_size_align(input, 16).map_err(invalid)?;
        let result = Layout::from_size_align(result, 16).map_err(invalid)?;
        let (layout, result_offset) = input.extend(result).map_err(invalid)?;
        Ok(Self {
            storage: Storage::try_with_layout(layout)?,
            result_offset,
        })
    }

    pub(crate) fn input(&self) -> *mut u8 {
        self.storage.as_ptr()
    }

    pub(crate) fn result(&self) -> *mut u8 {
        self.storage.as_ptr().wrapping_add(self.result_offset)
    }
}

impl Storage {
    pub(crate) fn try_new(
        bytes: usize,
        align: usize,
    ) -> Result<Self, hirsel_rt_kernel::run_stop::Stop> {
        let layout = Layout::from_size_align(bytes, align)
            .map_err(|_| hirsel_rt_kernel::run_stop::Stop::from_static(b"HostMemory"))?;
        Self::try_with_layout(layout)
    }
    pub(crate) fn new(bytes: usize, align: usize) -> Self {
        Self::try_new(bytes, align).unwrap_or_else(|stop| hirsel_rt_kernel::run_stop::raise(stop))
    }
    fn try_with_layout(layout: Layout) -> Result<Self, hirsel_rt_kernel::run_stop::Stop> {
        hirsel_rt_kernel::worker_fault::room(hirsel_rt_kernel::worker_fault::RUNTIME_ROOM)?;
        let bytes = layout.size();
        let pointer = if bytes == 0 {
            layout.dangling_ptr()
        } else {
            // SAFETY: alloc receives a valid nonzero layout.
            unsafe { NonNull::new(alloc(layout)) }
                .ok_or_else(|| hirsel_rt_kernel::run_stop::Stop::from_static(b"HostMemory"))?
        };
        #[cfg(any(test, feature = "charge-observation", feature = "prof"))]
        if bytes != 0 {
            crate::backing_observation::observe!(allocate, pointer.as_ptr(), bytes, TaskStorage);
        }
        Ok(Self { pointer, layout })
    }
    fn with_layout(layout: Layout) -> Self {
        Self::try_with_layout(layout).unwrap_or_else(|stop| hirsel_rt_kernel::run_stop::raise(stop))
    }
    pub(crate) fn as_ptr(&self) -> *mut u8 {
        self.pointer.as_ptr()
    }

    pub(super) fn for_task(
        spare: &mut Option<Self>,
        payload: TaskLayout,
    ) -> (Self, *mut u8, *mut u8) {
        fn extend(base: Layout, part: ValueLayout) -> (Layout, Option<usize>) {
            let part = Layout::from_size_align(part.bytes, part.align)
                .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostMemory"));
            if part.size() == 0 {
                return (base, None);
            }
            let (combined, offset) = base
                .extend(part)
                .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostMemory"));
            (combined, Some(offset))
        }

        let (layout, input) = extend(Layout::new::<ChildTask>(), payload.input);
        let (layout, result) = extend(layout, payload.result);
        let storage = if spare.as_ref().is_some_and(|slot| slot.layout == layout) {
            spare.take().unwrap()
        } else {
            Self::with_layout(layout)
        };
        let at = |offset: Option<usize>, part: ValueLayout| match offset {
            // SAFETY: extend placed this nonempty payload inside the allocation.
            Some(offset) => unsafe { storage.as_ptr().add(offset) },
            None => std::ptr::without_provenance_mut(part.align),
        };
        let input = at(input, payload.input);
        let result = at(result, payload.result);
        (storage, input, result)
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        // SAFETY: sole owner of this host storage; payload is already moved/cleaned.
        unsafe {
            if self.layout.size() != 0 {
                crate::backing_observation::observe!(
                    free,
                    self.pointer.as_ptr(),
                    self.layout.size(),
                );
                dealloc(self.pointer.as_ptr(), self.layout);
            }
        }
    }
}
