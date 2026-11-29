//! Own blocks keep funding in their allocation page. Graph nodes reserve a
//! resumable drop frame. Physical layout is separate from logical charge.
use crate::{Context, task_heap};
use hirsel_core_layout::abi_layout;
use hirsel_rt_kernel::funding::Payer;
use hirsel_rt_kernel::limit::Capacity;
use std::ptr::NonNull;

pub const PLAIN: u8 = abi_layout::NATIVE_PLAIN;
pub const GRAPH: u8 = abi_layout::NATIVE_GRAPH;
pub const RESOURCE: u8 = abi_layout::NATIVE_RESOURCE;
pub(crate) const SPLIT_BYTES: u8 = abi_layout::NATIVE_SPLIT_BYTES;

/// Immutable generated metadata for one concrete fixed owning shape, followed
/// inline by its suspension [`Point`](hirsel_rt_kernel::block::Point)s (abi_layout::fixed_point).
#[repr(C)]
pub struct Descriptor {
    pub recipe: crate::counted::Recipe,
    pub charge: u64,
    pub payload_offset: u64,
}
const _: () = assert!(size_of::<Descriptor>() == abi_layout::FIXED_DESCRIPTOR_BYTES);
pub const GRAPH_PREFIX_BYTES: usize = size_of::<Frame>();
#[repr(C)]
struct Frame {
    dead: std::mem::MaybeUninit<Dead>,
}
#[repr(C)]
pub(crate) struct Dead {
    /// A worklist link (counted::Worklist), preserving pointer provenance.
    pub(crate) next: *mut u8,
    pub(crate) charge: u64,
    pub(crate) recipe: crate::counted::Recipe,
    pub(crate) payload: *mut u8,
    pub(crate) cursor: u64,
}
#[inline]
unsafe fn frame(payload: NonNull<u8>) -> *mut Frame {
    // SAFETY: a GRAPH allocation reserves a Frame immediately before the payload.
    unsafe { payload.as_ptr().sub(size_of::<Frame>()).cast() }
}
pub(crate) unsafe fn set_resource(payload: NonNull<u8>, resource: *mut crate::causes::Resource) {
    // SAFETY: fresh RESOURCE allocation has this native pointer slot.
    unsafe {
        payload
            .as_ptr()
            .sub(size_of::<usize>())
            .cast::<*mut crate::causes::Resource>()
            .write(resource);
    }
}
pub(crate) unsafe fn resource(payload: NonNull<u8>) -> *mut crate::causes::Resource {
    // SAFETY: a live block pins its kind. Only resources have a state slot.
    unsafe {
        if hirsel_rt_kernel::task_heap::release::kind(payload) == RESOURCE {
            resource_state(payload)
        } else {
            std::ptr::null_mut()
        }
    }
}

pub(crate) unsafe fn resource_state(payload: NonNull<u8>) -> *mut crate::causes::Resource {
    // SAFETY: the caller supplies a live RESOURCE block with a state slot.
    unsafe { payload.cast::<*mut crate::causes::Resource>().sub(1).read() }
}
/// Write the frame of buffer storage whose recipe borrows a descriptor in its
/// live parent; the drain links it.
/// # Safety
/// The buffer is exclusively owned and not already queued, and its parent pins
/// the payload until this child finishes. The emitter has established
/// capacity != 0; a static carrier is never enqueued.
pub(crate) unsafe fn dead_buffer(
    block: NonNull<u8>,
    charge: u64,
    recipe: crate::counted::Recipe,
    payload: *mut u8,
) {
    // SAFETY: the buffer owns its prepaid GRAPH frame.
    unsafe {
        (*frame(block)).dead.write(Dead {
            next: std::ptr::null_mut(),
            charge,
            recipe,
            payload,
            cursor: 0,
        });
    }
}
pub(crate) unsafe fn dead(payload: NonNull<u8>) -> *mut Dead {
    // SAFETY: dead_buffer initialized this uniquely owned dead graph node's frame.
    unsafe { (*frame(payload)).dead.as_mut_ptr() }
}
#[inline]
pub(crate) fn allocate(
    context: &Context,
    payer: Payer,
    charge: Option<u64>,
    bytes: usize,
    align: usize,
    kind: u8,
) -> Result<NonNull<u8>, Capacity> {
    admit_storage(payer, charge)?;
    Ok(allocate_guest(
        context,
        payer,
        charge.unwrap(),
        bytes,
        align,
        kind,
    ))
}

#[inline]
pub(crate) fn admit_storage(payer: Payer, charge: Option<u64>) -> Result<(), Capacity> {
    payer.admit(charge)?;
    if charge == Some(0) {
        payer.pin_zero();
    }
    Ok(())
}

/// Physical storage for `charge`, already admitted against `payer`.
#[inline]
pub(crate) fn allocate_admitted(
    context: &Context,
    payer: Payer,
    charge: u64,
    bytes: usize,
    align: usize,
    kind: u8,
) -> NonNull<u8> {
    context.admitted(payer, charge, || {
        crate::task_heap::allocate(context, payer, bytes, align, kind, false)
    })
}
pub(crate) fn allocate_guest(
    context: &Context,
    payer: Payer,
    charge: u64,
    bytes: usize,
    align: usize,
    kind: u8,
) -> NonNull<u8> {
    let payload = allocate_admitted(context, payer, charge, bytes, align, kind);
    unsafe { hirsel_rt_kernel::task_heap::Page::own_raw(payload, charge, free) };
    payload
}

/// # Safety
/// A live block pins its original payer until its logical refund.
#[inline]
pub(crate) unsafe fn funding(payload: NonNull<u8>) -> Payer {
    // SAFETY: the live block pins its page and original payer.
    unsafe {
        let page = hirsel_rt_kernel::task_heap::release::page_of(payload);
        if hirsel_rt_kernel::task_heap::Page::kind(page) == SPLIT_BYTES {
            crate::split_bytes::payer(page, payload)
        } else {
            hirsel_rt_kernel::task_heap::Page::funding(page, payload)
        }
    }
}

/// # Safety
/// Exclusive cleaned block and exact remaining logical charge.
#[inline]
pub(crate) unsafe fn free(payload: NonNull<u8>, charge: u64) {
    // SAFETY: caller supplies exclusive cleaned storage and its exact charge.
    unsafe { free_with(payload, charge, None) }
}
/// As `free`; with the running task's live context the refund and the page
/// release take their local paths when that task holds the block's payer
/// and heap.
/// # Safety
/// As `free`, and `context` (if any) is the running task's.
#[inline(always)]
pub(crate) unsafe fn free_with(payload: NonNull<u8>, charge: u64, context: Option<&Context>) {
    // SAFETY: the live block pins this page. The caller owns the slot.
    unsafe {
        free_on_page(
            hirsel_rt_kernel::task_heap::release::page_of(payload),
            payload,
            charge,
            context,
        )
    }
}

/// # Safety
/// As `free_with`. The page is the one that holds the live block.
#[inline(always)]
pub(crate) unsafe fn free_on_page(
    page: NonNull<hirsel_rt_kernel::task_heap::Page>,
    payload: NonNull<u8>,
    charge: u64,
    context: Option<&Context>,
) {
    // SAFETY: the caller owns the live slot and pins its allocation page.
    unsafe {
        if hirsel_rt_kernel::task_heap::Page::kind(page) == SPLIT_BYTES {
            crate::split_bytes::free(page, payload, charge, context);
        } else {
            free_unsplit_on_page(page, payload, charge, context);
        }
    }
}

/// # Safety
/// As `free_on_page`, with an unsplit allocation.
#[inline(never)]
unsafe fn free_unsplit_on_page(
    page: NonNull<hirsel_rt_kernel::task_heap::Page>,
    payload: NonNull<u8>,
    charge: u64,
    context: Option<&Context>,
) {
    // SAFETY: the payer remains pinned until settlement. The live slot
    // keeps the page after settlement and through physical return.
    unsafe {
        if charge != 0 {
            let payer = hirsel_rt_kernel::task_heap::Page::funding(page, payload);
            if let Some(context) = context {
                payer.settle_in(context.limit_record(), charge);
            } else {
                payer.settle(charge);
            }
        } else if hirsel_rt_kernel::task_heap::Page::kind(page) != RESOURCE {
            hirsel_rt_kernel::task_heap::Page::funding(page, payload).settle(0);
        }
        hirsel_rt_kernel::task_heap::release::release_page(page, payload, |heap| {
            crate::task_heap::owns_heap(context, heap)
        });
    }
}
/// # Safety
/// The caller owns a cleaned fixed node or graph buffer, its exact charge and
/// a live task context. Split byte ranges are terminal and never enter the drain.
#[inline(always)]
pub(crate) unsafe fn free_dead_in(context: &Context, payload: NonNull<u8>, charge: u64) {
    // SAFETY: the exclusive slot is unsplit and pins its page and payer.
    unsafe {
        free_unsplit_on_page(
            hirsel_rt_kernel::task_heap::release::page_of(payload),
            payload,
            charge,
            Some(context),
        )
    }
}
/// Raw-byte Rust owner. Native layout operands correspond to emitter constants
/// or storage lengths; payload cleanup belongs to the emitter.
pub struct Block {
    pointer: NonNull<u8>,
    charge: u64,
}
impl Block {
    #[inline]
    pub fn new(
        context: &Context,
        charge: Option<u64>,
        bytes: usize,
        align: usize,
    ) -> Result<Self, Capacity> {
        Self::paid(context, context.payer(), charge, bytes, align, PLAIN)
    }
    pub fn graph(
        context: &Context,
        charge: Option<u64>,
        bytes: usize,
        align: usize,
    ) -> Result<Self, Capacity> {
        Self::paid(context, context.payer(), charge, bytes, align, GRAPH)
    }
    #[inline]
    pub(crate) fn paid(
        context: &Context,
        payer: Payer,
        charge: Option<u64>,
        bytes: usize,
        align: usize,
        kind: u8,
    ) -> Result<Self, Capacity> {
        admit_storage(payer, charge)?;
        let charge = charge.unwrap();
        let pointer = allocate_admitted(context, payer, charge, bytes, align, kind);
        Ok(Self { pointer, charge })
    }
    #[inline]
    pub fn pointer(&self) -> NonNull<u8> {
        self.pointer
    }
    #[inline]
    pub fn charge(&self) -> u64 {
        self.charge
    }
    pub(crate) fn partition(&mut self, bytes: u64) -> Payer {
        self.charge -= bytes;
        self.payer()
    }
    #[inline]
    pub(crate) fn payer(&self) -> Payer {
        // SAFETY: this owner pins the live block and native payer.
        unsafe { funding(self.pointer) }
    }
    #[inline]
    pub fn replacement(
        &self,
        context: &Context,
        charge: Option<u64>,
        bytes: usize,
        align: usize,
    ) -> Result<Self, Capacity> {
        Self::paid(
            context,
            context.payer(),
            charge,
            bytes,
            align,
            // SAFETY: self retains the original allocation.
            unsafe { hirsel_rt_kernel::task_heap::release::kind(self.pointer) },
        )
    }
    pub(crate) fn refund_at_unit(self) {
        let charge = self.charge;
        let pointer = self.pointer;
        std::mem::forget(self);
        // SAFETY: the live block pins its payer and its page through the refund.
        unsafe {
            let page = hirsel_rt_kernel::task_heap::release::page_of(pointer);
            let payer = hirsel_rt_kernel::task_heap::Page::funding(page, pointer);
            payer.settle_at_unit(charge);
            hirsel_rt_kernel::task_heap::release::release_page(page, pointer, |heap| {
                crate::task_heap::owns_heap(None, heap)
            });
        }
    }

    pub fn into_raw(self) -> NonNull<u8> {
        let charge = self.charge;
        self.into_raw_with(charge, free)
    }

    pub(crate) fn into_raw_with(
        self,
        charge: u64,
        release: unsafe fn(NonNull<u8>, u64),
    ) -> NonNull<u8> {
        let pointer = self.pointer;
        // SAFETY: the caller transfers this live slot to its raw owner.
        unsafe { hirsel_rt_kernel::task_heap::Page::own_raw(pointer, charge, release) };
        std::mem::forget(self);
        pointer
    }
    /// # Safety
    /// Exclusive live block from into_raw; every layout and charge operand is exact.
    pub unsafe fn from_raw(pointer: NonNull<u8>, charge: u64) -> Self {
        // SAFETY: caller transfers the live guest slot into native RAII custody.
        unsafe {
            hirsel_rt_kernel::task_heap::release::page_of(pointer)
                .as_ref()
                .forget_raw(pointer)
        };
        Self { pointer, charge }
    }
}
impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: this owner releases its cleaned storage and exact charge once.
        unsafe {
            free(self.pointer, self.charge);
        }
    }
}

/// # Safety
/// Exclusive cleaned block and exact remaining logical charge. Foreign or
/// forwarded payers follow the ordered refund path.
#[inline(always)]
pub(crate) unsafe fn free_in(context: &Context, payload: NonNull<u8>, charge: u64) {
    // SAFETY: caller transfers this live exclusive slot and its charge.
    unsafe { free_with(payload, charge, Some(context)) };
}
