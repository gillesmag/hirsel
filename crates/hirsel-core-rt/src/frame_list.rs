//! Frame charge settlement and promotion to task-heap storage.
use crate::context;
use hirsel_rt_kernel::{
    Context, frame_list::Charges, funding::Payer, limit::LimitRecord, object_abi,
};
use std::{cell::RefCell, collections::HashMap, ptr::NonNull};

#[derive(Default)]
struct FrameCharges(RefCell<HashMap<usize, (Payer, u64)>>);
pub(crate) fn new_charges() -> Box<dyn Charges> {
    Box::<FrameCharges>::default()
}

impl Charges for FrameCharges {
    unsafe fn record(&self, address: usize, payer: NonNull<LimitRecord>, charge: u64) {
        // SAFETY: the outstanding frame charge retains this original slot.
        let payer = unsafe { Payer::from_current(payer.as_ptr()) };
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
    let payer = unsafe { Payer::from_current(payer.as_ptr()) };
    // A matching record proves both sizes fit the frame slot.
    let allocate = || {
        hirsel_rt_kernel::task_heap::allocation::allocate(
            task,
            payer,
            capacity as usize * stride,
            8,
            hirsel_rt_kernel::block::PLAIN,
            true,
        )
    };
    let replacement = match charge {
        Some(charge) => unsafe { task.admitted(payer, charge, allocate) },
        None => allocate(),
    };
    if let Some(charge) = charge {
        unsafe {
            hirsel_rt_kernel::task_heap::Page::own_raw(
                replacement,
                charge,
                hirsel_rt_kernel::block::free,
            )
        };
    }
    unsafe { std::ptr::copy_nonoverlapping(data, replacement.as_ptr(), len as usize * stride) };
    replacement.as_ptr()
}

#[cfg(test)]
#[test]
fn contained_frames_settle_promoted_and_abandoned_charges_after_handover() {
    use hirsel_rt_kernel::object_abi::hirsel_core_admit_lent_frame;
    use hirsel_rt_kernel::object_abi::hirsel_core_free_value;
    // SAFETY: both aligned slots have space for the payload and its allocation
    // link. The generation outlives the task, its slots and its execution scope.
    unsafe {
        // A contained worker may end without executing its guest frame drops.
        let execution = crate::run_stop::Execution::contained();
        let _scope = crate::run_stop::ExecutionScope::enter(&execution);
        let mut frames = [[0u64; 8]; 2];
        let mut task = context::new(128);
        let root = task.current.clone();
        task.limit_enter(64).unwrap();
        for frame in &mut frames {
            let slot = std::ptr::NonNull::from(&mut frame[0]).cast();
            assert_eq!(
                object_abi::hirsel_core_admit_lent_frame(&task, slot, 8, 8, false).pointer,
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
        object_abi::hirsel_core_free_value(&task, std::ptr::NonNull::new(promoted).unwrap(), 8);
        assert_eq!(root.available(), 120);
        drop(task);
        assert_eq!(root.available(), 128);
    }
}
