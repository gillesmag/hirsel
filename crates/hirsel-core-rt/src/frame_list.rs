//! Allocation records for live frame storage lent to a call. Records live in
//! the same stack slots as the elements and leave the list on spill or drop.
use crate::{Context, limit::Payer};
use hirsel_core_layout::FRAME_LIST_LINK_BYTES;
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    ptr::NonNull,
};

struct Entry {
    next: Cell<Option<NonNull<Entry>>>,
    data: NonNull<u8>,
    payer: Payer,
}

const _: () = assert!(std::mem::size_of::<Entry>() as u64 == FRAME_LIST_LINK_BYTES);

/// Contained workers can leave frames behind. The generation supplies this
/// journal's constructor; each task owns and settles its own outstanding charges.
pub(crate) trait Charges {
    fn record(&self, address: usize, payer: Payer, charge: u64);
    fn remove(&self, address: usize) -> Option<u64>;
}

pub(crate) type MakeCharges = fn() -> Box<dyn Charges>;
#[derive(Default)]
struct FrameCharges(RefCell<HashMap<usize, (Payer, u64)>>);
pub(crate) fn new_charges() -> Box<dyn Charges> {
    Box::<FrameCharges>::default()
}

impl Charges for FrameCharges {
    fn record(&self, address: usize, payer: Payer, charge: u64) {
        self.0.borrow_mut().insert(address, (payer, charge));
    }
    fn remove(&self, address: usize) -> Option<u64> {
        self.0
            .borrow_mut()
            .remove(&address)
            .map(|(_, charge)| charge)
    }
}
impl Drop for FrameCharges {
    fn drop(&mut self) {
        for (_, (payer, charge)) in self.0.get_mut().drain() {
            payer.settle(charge);
        }
    }
}

#[derive(Default)]
pub(crate) struct FrameLists {
    first: Cell<Option<NonNull<Entry>>>,
    make_charges: Option<MakeCharges>,
    charges: OnceCell<Box<dyn Charges>>,
}

impl FrameLists {
    pub(crate) fn new(make_charges: Option<MakeCharges>) -> Self {
        Self {
            make_charges,
            ..Default::default()
        }
    }

    /// # Safety
    /// `data` is a live, word-aligned list frame slot with room for the link.
    /// The caller has admitted the charge against `payer`.
    pub(crate) unsafe fn insert(&self, data: NonNull<u8>, bytes: usize, payer: Payer, charge: u64) {
        if let Some(make) = self.make_charges {
            self.charges
                .get_or_init(make)
                .record(data.addr().get(), payer, charge);
        }
        // SAFETY: the frame slot holds the payload followed by this aligned link.
        let entry = unsafe { data.add(bytes.next_multiple_of(8)).cast::<Entry>() };
        unsafe {
            entry.as_ptr().write(Entry {
                next: Cell::new(self.first.get()),
                data,
                payer,
            });
        }
        self.first.set(Some(entry));
    }

    /// Remove the allocation record if this carrier owns frame storage.
    pub(crate) fn remove(&self, data: NonNull<u8>) -> Option<(Payer, Option<u64>)> {
        let (link, entry) = self.find(data)?;
        link.set(entry.next.get());
        let charge = self
            .charges
            .get()
            .and_then(|charges| charges.remove(data.addr().get()));
        Some((entry.payer, charge))
    }

    pub(crate) fn contains(&self, data: NonNull<u8>) -> bool {
        self.find(data).is_some()
    }

    fn find(&self, data: NonNull<u8>) -> Option<(&Cell<Option<NonNull<Entry>>>, &Entry)> {
        let mut link = &self.first;
        while let Some(entry) = link.get() {
            // SAFETY: the task owns the chain. A registered allocation's frame
            // stays live until this path consumes the allocation.
            let current = unsafe { entry.as_ref() };
            if current.data == data {
                return Some((link, current));
            }
            link = &current.next;
        }
        None
    }
}

/// Keep the original charge while moving a frame-backed buffer to the heap.
/// # Safety
/// Storage, size and moved prefix come from a live sequence carrier's layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_promote_frame_list(
    context: *const Context,
    data: *mut u8,
    capacity: u64,
    len: u64,
    stride: usize,
) -> *mut u8 {
    let Some(old) = NonNull::new(data) else {
        return data;
    };
    // SAFETY: the caller owns the live context and carrier.
    let task = unsafe { &*context };
    let Some((payer, charge)) = task.frame_lists.remove(old) else {
        return data;
    };
    // A matching record proves both sizes fit the frame slot.
    let allocate = || {
        crate::task_heap::Heap::allocate(
            task,
            payer,
            capacity as usize * stride,
            8,
            crate::block::PLAIN,
            true,
        )
    };
    let replacement = match charge {
        Some(charge) => task.admitted(payer, charge, allocate),
        None => allocate(),
    };
    if let Some(charge) = charge {
        unsafe { crate::task_heap::Page::own_raw(replacement, charge, crate::block::free) };
    }
    unsafe { std::ptr::copy_nonoverlapping(data, replacement.as_ptr(), len as usize * stride) };
    replacement.as_ptr()
}

#[cfg(test)]
#[test]
fn contained_frames_settle_promoted_and_abandoned_charges_after_handover() {
    use crate::abi::{hirsel_core_admit_lent_frame, hirsel_core_free_value};
    // SAFETY: both aligned slots have space for the payload and its allocation
    // link. The generation outlives the task, its slots and its execution scope.
    unsafe {
        // A contained worker may end without executing its guest frame drops.
        let execution = crate::run_stop::Execution::contained();
        let _scope = crate::run_stop::ExecutionScope::enter(&execution);
        let mut frames = [[0u64; 8]; 2];
        let mut task = Context::new(128);
        let root = task.current.clone();
        task.limit_enter(64).unwrap();
        for frame in &mut frames {
            let slot = std::ptr::NonNull::from(&mut frame[0]).cast();
            assert_eq!(
                hirsel_core_admit_lent_frame(&task, slot, 8, 8, false).pointer,
                slot.as_ptr()
            );
        }
        task.limit_exit();
        assert_eq!(root.available(), 112);
        let promoted = crate::frame_list::hirsel_core_promote_frame_list(
            &task,
            frames[0].as_mut_ptr().cast(),
            1,
            1,
            8,
        );
        hirsel_core_free_value(&task, std::ptr::NonNull::new(promoted).unwrap(), 8);
        assert_eq!(root.available(), 120);
        drop(task);
        assert_eq!(root.available(), 128);
    }
}
