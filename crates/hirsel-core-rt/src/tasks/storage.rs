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
/// The ABI sizes and allocated extents can differ for crossing values.
#[derive(Copy, Clone, Eq, PartialEq)]
pub(crate) struct RootShape {
    pub(super) input: usize,
    pub(super) result: usize,
    input_extent: usize,
    result_extent: usize,
}

impl RootShape {
    pub(crate) fn new(
        input: usize,
        result: usize,
        crossed_input: usize,
        crossed_result: usize,
    ) -> Self {
        Self {
            input,
            result,
            input_extent: input.max(crossed_input),
            result_extent: result.max(crossed_result),
        }
    }

    fn allocate(&self) -> Result<NonNull<u8>, hirsel_rt_kernel::run_stop::Stop> {
        let (layout, _) = self.layout()?;
        let storage = std::mem::ManuallyDrop::new(Storage::try_with_layout(layout)?);
        Ok(storage.pointer)
    }

    fn layout(&self) -> Result<(Layout, usize), hirsel_rt_kernel::run_stop::Stop> {
        let invalid = |_| hirsel_rt_kernel::run_stop::Stop::from_static(b"HostMemory");
        let input = Layout::from_size_align(self.input_extent, 16).map_err(invalid)?;
        let result = Layout::from_size_align(self.result_extent, 16).map_err(invalid)?;
        input.extend(result).map_err(invalid)
    }
}

/// The guest glue and optional code word it reads after a represented transfer.
/// Every parked run retains its entry pins while it uses this target.
#[derive(Copy, Clone)]
pub(crate) struct ResumeTarget {
    pub(super) body: Body,
    pub(super) code: Option<u64>,
}

impl ResumeTarget {
    pub(super) fn matches(self, other: Self) -> bool {
        std::ptr::fn_addr_eq(self.body, other.body) && self.code == other.code
    }
}

/// # Safety
/// Every call must return the same layout for the owner's lifetime. The root
/// allocates and deallocates its guest buffers using this layout.
pub(crate) unsafe trait HomeLayout {
    fn shape(&self) -> &RootShape;
    fn resume_target(&self) -> Option<&std::sync::OnceLock<ResumeTarget>> {
        None
    }
}

// SAFETY: the stored layout is immutable.
unsafe impl HomeLayout for RootShape {
    fn shape(&self) -> &RootShape {
        self
    }
}

/// The spawning Unit shares one shape among sibling helpers. A standalone
/// run keeps its shape on the worker stack.
pub(crate) struct RootHomes<L: HomeLayout = RootShape> {
    pointer: NonNull<u8>,
    owner: L,
}

impl RootHomes {
    pub(crate) fn new(
        input: usize,
        result: usize,
    ) -> Result<Self, hirsel_rt_kernel::run_stop::Stop> {
        let owner = RootShape::new(input, result, input, result);
        Ok(Self {
            pointer: owner.allocate()?,
            owner,
        })
    }
}

impl<L: HomeLayout> RootHomes<L> {
    pub(crate) fn allocate(owner: L) -> Result<Self, (hirsel_rt_kernel::run_stop::Stop, L)> {
        match owner.shape().allocate() {
            Ok(pointer) => Ok(Self { pointer, owner }),
            Err(stop) => Err((stop, owner)),
        }
    }

    pub(crate) fn owner(&self) -> &L {
        &self.owner
    }

    pub(crate) fn into_owner(self) -> L {
        let homes = std::mem::ManuallyDrop::new(self);
        homes.free();
        // SAFETY: the allocation has been freed and the suppressed destructor
        // leaves this as the only move of its layout owner.
        unsafe { std::ptr::read(&homes.owner) }
    }

    fn free(&self) {
        let (layout, _) = self.owner.shape().layout().expect("allocated root homes");
        drop(Storage {
            pointer: self.pointer,
            layout,
        });
    }

    pub(crate) fn input(&self) -> *mut u8 {
        self.pointer.as_ptr()
    }

    pub(crate) fn result(&self) -> *mut u8 {
        // allocate verified that both the aligned offset and result extent fit.
        self.input()
            .wrapping_add(self.owner.shape().input_extent.next_multiple_of(16))
    }

    pub(crate) fn clear(&mut self) {
        let shape = self.owner.shape();
        // SAFETY: exclusively owned before publication, within the allocated extents.
        unsafe {
            self.input().write_bytes(0, shape.input_extent);
            self.result().write_bytes(0, shape.result_extent);
        }
    }
}

impl<L: HomeLayout> Drop for RootHomes<L> {
    fn drop(&mut self) {
        self.free()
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
