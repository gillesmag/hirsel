//! A dedicated heap page retains its file buffer while the issuer retains the pair.
use crate::heap::SLAB;
use hirsel_rt_reactor::file_ring::{FileBuffer, FileBuffers};
use std::{
    ptr::NonNull,
    sync::{Arc, Mutex},
};

pub(crate) struct Backing {
    payload: FileBuffer,
    spare: Mutex<Option<FileBuffer>>,
}

impl Backing {
    /// Allocate the two independently owned payloads with slab-aligned addresses.
    pub fn pair(size: usize) -> Option<Self> {
        let [payload, spare] = FileBuffers::new_aligned(size.max(size_of::<usize>()), SLAB)
            .ok()?
            .split();
        Some(Self {
            payload,
            spare: Mutex::new(Some(spare)),
        })
    }

    pub fn take_partner(&self, size: usize) -> Option<Self> {
        let mut payload = self
            .spare
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()?;
        if payload.bytes().len() != size.max(size_of::<usize>()) {
            return None;
        }
        Some(Self {
            payload,
            spare: Mutex::new(None),
        })
    }

    pub fn start(&mut self) -> NonNull<u8> {
        NonNull::from(self.payload.bytes()).cast()
    }

    pub fn registration(&self) -> Arc<FileBuffers> {
        self.payload.pair().clone()
    }
}

use crate::{funding::Payer, host::page_backing::Backing as PageBacking, task_heap::Heap};
fn lookup<T>(addr: usize, visit: impl FnOnce(&Backing) -> T) -> Option<T> {
    crate::task_heap::visit_backing(addr, |backing| match backing {
        PageBacking::File(buffer) => Some(visit(buffer)),
        _ => None,
    })
}
pub fn registration(data: &[u8]) -> Option<Arc<FileBuffers>> {
    lookup(data.as_ptr().addr(), Backing::registration)
}

/// # Safety
/// The caller owns the open heap and the admitted payer through publication.
pub unsafe fn allocate<'a>(
    heap: impl FnOnce() -> (&'a Arc<Heap>, Payer),
    head: Option<usize>,
    size: usize,
) -> Option<NonNull<u8>> {
    // Checked runs use their normal aligned allocations and quarantine.
    #[cfg(any(feature = "unit-check", feature = "memcheck"))]
    if crate::checked_heap::enabled() || cfg!(feature = "memcheck") {
        return None;
    }
    let mut backing = match head {
        Some(addr) => lookup(addr, |buffer| buffer.take_partner(size))??,
        None => Backing::pair(size)?,
    };
    let start = backing.start();
    let (heap, payer) = heap();
    Some(unsafe {
        crate::task_heap::dedicated_buffer(heap, payer, size, PageBacking::File(backing), start)
    })
}
