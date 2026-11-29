//! Execution identity for funding domains on tied and migrating unit stacks.
#[cfg(feature = "unit-check")]
pub mod atomics;
#[cfg(not(feature = "unit-check"))]
pub use std::sync::atomic as atomics;
pub mod cross;
pub mod files;

use std::{
    cell::Cell,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

static UNTIED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static CURRENT: Cell<*mut ()> = const { Cell::new(ptr::null_mut()) };
    static THREAD: u8 = const { 0 };
}

#[inline]
pub fn untied() -> bool {
    UNTIED.load(Ordering::Relaxed)
}

/// The scheduler enables the pool after installing its operations.
pub unsafe fn enable_pool() {
    UNTIED.store(true, Ordering::SeqCst);
}

/// The schedule checker excludes the pool-mode word from its memory comparisons.
pub fn mode_address() -> usize {
    ptr::from_ref(&UNTIED).addr()
}

/// Resolve the worker's binding after each migration.
#[inline(never)]
pub fn current() -> *mut () {
    CURRENT.get()
}

/// # Safety
/// The scheduler pins the unit at this address until it clears the binding.
/// It changes the binding only on the worker stack around a switch.
#[inline(always)]
pub unsafe fn bind(unit: *mut ()) {
    CURRENT.set(unit);
}

/// A domain follows its unit across workers. Tied domains belong to a thread.
#[inline(always)]
pub fn funding_owner() -> usize {
    if untied() {
        let unit = current();
        if !unit.is_null() {
            return unit.addr();
        }
    }
    THREAD.with(|v| ptr::from_ref(v).addr())
}

#[inline(never)]
pub fn identity() -> usize {
    current().addr()
}

/// Wake operations installed once, before the first pool becomes visible.
pub struct Wake {
    pub unit: fn(u32),
    pub stop: fn(&crate::run_stop::RunEnd),
    pub receiver: fn(u32) -> Option<std::ptr::NonNull<()>>,
    pub spin_peer: unsafe fn(std::ptr::NonNull<()>, &mut dyn FnMut() -> bool) -> bool,
    pub park_receiver: fn(),
}
static WAKE: std::sync::OnceLock<Wake> = std::sync::OnceLock::new();

pub fn install_wake(ops: Wake) {
    let _ = WAKE.set(ops);
}
pub fn wake_id(id: u32) {
    (WAKE.get().unwrap().unit)(id);
}
pub fn wake_execution(end: &crate::run_stop::RunEnd) {
    if let Some(wake) = WAKE.get() {
        (wake.stop)(end);
    }
}

pub const NONE: u32 = u32::MAX;

pub mod room;

pub mod sockets;

#[cfg(feature = "unit-check")]
pub mod checked_lock;
#[cfg(feature = "unit-check")]
pub use checked_lock::{Mutex, MutexGuard};
#[cfg(not(feature = "unit-check"))]
pub use std::sync::{Mutex, MutexGuard};

pub mod ledger;
pub mod packing;

pub(self) fn receiver(id: u32) -> Option<std::ptr::NonNull<()>> {
    (WAKE.get()?.receiver)(id)
}

/// The peer came from the installed pool, whose unit records live for the run.
unsafe fn spin_peer(peer: std::ptr::NonNull<()>, ready: &mut dyn FnMut() -> bool) -> bool {
    unsafe { (WAKE.get().unwrap().spin_peer)(peer, ready) }
}

fn park_receiver() {
    (WAKE.get().unwrap().park_receiver)()
}

pub mod work;
