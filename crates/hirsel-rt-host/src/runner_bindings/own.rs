//! A Place hosted in its own process (PACK-17). The native entry runs the
//! activation before it enters the named factory, this runtime holds the table
//! until that factory returns, and the factory takes its task owners through
//! `installed_bindings` exactly as it does in a pool.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::adopted::{self, described};
use super::{
    ContentHash, Context, Execution, Installed, RunnerOperands, ServingExecution as _, c_void,
    leases, owner, runner,
};
use std::alloc::Layout;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

type Activate = unsafe extern "C" fn(*mut Context, *mut u8, u64) -> u8;
type Fact = unsafe extern "C" fn(*mut Context, *mut u64, *const u8, u64, u64) -> u8;
type Release = unsafe extern "C" fn(*mut Context, *mut (), *mut u8) -> u8;
type Handoff = unsafe extern "C" fn(*mut Context, *mut c_void, *mut u8, u64) -> u8;

/// The process's one registered table and the adapters its rows name.
pub(super) struct Table {
    storage: *mut u8,
    layout: Layout,
    release: usize,
    rows: adopted::Table,
    /// The handoff descriptor the factory linked, once it asks for its registration.
    transfer: AtomicUsize,
    live: AtomicBool,
}

// SAFETY: the table is send, and the root joins every task before it is released.
unsafe impl Send for Table {}
unsafe impl Sync for Table {}

impl Installed for Table {
    fn handoff(&self) -> (usize, ContentHash) {
        (self.transfer.load(Ordering::Acquire), ContentHash([0; 32]))
    }

    /// The factory and the registration are one linked image, bound to each
    /// other when it was assembled, so the factory's own handoff is the table's.
    fn admits(&self, witness: (usize, ContentHash)) -> bool {
        self.transfer.store(witness.0, Ordering::Release);
        true
    }

    unsafe fn take(&self, context: *mut Context, out: *mut c_void, handle: u64) -> u8 {
        let descriptor = self.transfer.load(Ordering::Acquire) as u64;
        // SAFETY: `admits` recorded the descriptor of the linked handoff adapter.
        let handoff: Handoff = unsafe { std::mem::transmute(described(descriptor)) };
        unsafe { handoff(context, out, self.storage, handle) }
    }

    unsafe fn invoke(
        &self,
        _: &Execution,
        context: *mut Context,
        out: *mut c_void,
        slot: u64,
        operands: RunnerOperands,
    ) -> u8 {
        // SAFETY: the caller's, with this table pinning its rows.
        unsafe { self.rows.invoke(context, out, slot, operands) }
    }
}

impl Table {
    /// Release the guest value once and free its storage.
    unsafe fn finish(&self, context: *mut Context) -> u8 {
        if !self.live.swap(false, Ordering::AcqRel) {
            return 0;
        }
        let release: Release = unsafe { std::mem::transmute(self.release) };
        let mut unit = ();
        // SAFETY: the checked release takes the table from its only owner.
        let status = unsafe { release(context, &raw mut unit, self.storage) };
        unsafe { std::alloc::dealloc(self.storage, self.layout) };
        status
    }
}

unsafe fn raise(context: *mut Context, message: &'static str) -> u8 {
    // A zero capacity denotes static text. The current task owns its cause cell.
    unsafe {
        hirsel_rt_kernel::object_abi::hirsel_core_raise_string(
            context,
            0,
            message.as_ptr().cast_mut(),
            message.len() as u64,
            0,
        );
    }
    1
}

/// Activate the registration of a `Place(binding)` executable and install it on
/// the root Execution. `factory` is written 1 when the entry enters the named
/// factory, and 0 when no host serves this process through a Front, in which
/// case nothing ran and the entry calls `main`.
///
/// # Safety
/// The generated entry passes its own context, a place for the choice, the
/// linked activation, and the layout of that activation's table: its size and
/// alignment and the offsets of its `fact` and `release` descriptor words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_place_enter(
    context: *mut Context,
    factory: *mut u8,
    activate: usize,
    size: u64,
    align: u64,
    fact: u64,
    release: u64,
) -> u8 {
    unsafe { factory.write(0) };
    let Some(execution) = owner(unsafe { &*context }) else {
        return 0;
    };
    if !execution
        .serving_startup()
        .is_some_and(|startup| startup.serves_front())
    {
        return 0;
    }
    let Ok(layout) = Layout::from_size_align(size as usize, align as usize) else {
        return unsafe { super::no_entry(context) };
    };
    // SAFETY: a registered table holds at least its descriptor words.
    let storage = unsafe { std::alloc::alloc(layout) };
    if storage.is_null() {
        return unsafe { super::no_entry(context) };
    }
    let n_place = unsafe { crate::entry::hirsel_core_launch_word(context, 0, 0) };
    let activate: Activate = unsafe { std::mem::transmute(activate) };
    // SAFETY: the entry linked this activation and the storage has its result's layout.
    let status = unsafe { activate(context, storage, n_place) };
    if status != 0 {
        unsafe { std::alloc::dealloc(storage, layout) };
        return status;
    }
    let word = |offset: u64| unsafe { storage.add(offset as usize).cast::<u64>().read() };
    let fact = word(fact);
    let table = Table {
        storage,
        layout,
        release: unsafe { described(word(release)) },
        rows: adopted::Table::default(),
        transfer: AtomicUsize::new(0),
        live: AtomicBool::new(true),
    };
    let mut refusal = 0;
    let read: Fact = unsafe { std::mem::transmute(described(fact)) };
    let status = unsafe { read(context, &mut refusal, storage, 0, 0) };
    if status != 0 || refusal != 0 {
        let released = unsafe { table.finish(context) };
        let refused = match refusal {
            _ if status != 0 || released != 0 => return status.max(released),
            1 => "runner: place registration refused: Full",
            2 => "runner: place registration refused: AlreadyRegistered",
            3 => "runner: place registration refused: Bounds",
            4 => "runner: place registration refused: RoomBounds",
            5 => "runner: place registration refused: InvalidBinding",
            6 => "runner: place registration refused: Unservable",
            _ => return unsafe { super::no_entry(context) },
        };
        return unsafe { raise(context, refused) };
    }
    let mut table = table;
    if let Err(status) = unsafe { adopted::read(context, storage, fact, &mut table.rows.0) } {
        unsafe { table.finish(context) };
        return status;
    }
    let table = Arc::new(table);
    if runner(execution).own.set(table.clone()).is_err()
        || leases::install_resident(execution, table.clone()).is_err()
    {
        unsafe { table.finish(context) };
        return unsafe { super::no_entry(context) };
    }
    unsafe { factory.write(1) };
    0
}

/// Retire the registration `hirsel_core_place_enter` installed and release its
/// table. The factory has returned, so no task can still call a row.
///
/// # Safety
/// The generated entry calls this once, on its own context, after its factory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_place_leave(context: *mut Context) -> u8 {
    let table = owner(unsafe { &*context }).and_then(|execution| {
        leases::retire_resident(execution);
        runner(execution).own.get()
    });
    match table {
        Some(table) => unsafe { table.finish(context) },
        None => 0,
    }
}
