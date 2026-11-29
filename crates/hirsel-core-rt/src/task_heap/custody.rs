use hirsel_rt_kernel::custody::Ledger;
use std::{
    ptr::NonNull,
    sync::{Arc, Weak},
};

pub(super) fn current() -> Option<Weak<dyn Ledger>> {
    Some(Arc::downgrade(
        crate::run_stop::current_execution()?
            .generation
            .raw_storage()?,
    ))
}

/// Transfer a native box from Rust to an execution-local guest handle.
/// # Safety
/// The destructor is safe after worker quiescence on the generation owner thread.
pub(crate) unsafe fn into_guest<T>(value: Box<T>) -> *mut T {
    unsafe fn release_box<T>(p: NonNull<u8>, _: u64) {
        unsafe { drop(Box::from_raw(p.cast::<T>().as_ptr())) };
    }
    let p = Box::into_raw(value);
    if let Some(ledger) =
        crate::run_stop::current_execution().and_then(|run| run.generation.raw_storage())
    {
        unsafe { ledger.insert(p.expose_provenance(), 0, release_box::<T>) };
    }
    p
}

/// The guest has returned its sole native box to its ordinary destructor.
pub(crate) unsafe fn from_guest<T>(p: *mut T) -> Box<T> {
    if let Some(ledger) =
        crate::run_stop::current_execution().and_then(|run| run.generation.raw_storage.get())
    {
        ledger.remove(p.addr());
    }
    unsafe { Box::from_raw(p) }
}
