//! Locks at worker-pool checker scheduling points.
use super::atomics::{at_point, note};
use std::{panic::Location, sync::OnceLock};
pub struct LockHooks {
    pub begin: fn(usize, &'static Location<'static>) -> Option<usize>,
    pub held: fn(usize, usize, &'static Location<'static>),
    pub released: fn(usize),
}
static LOCKS: OnceLock<LockHooks> = OnceLock::new();
pub fn observe(hooks: LockHooks) {
    LOCKS.get_or_init(|| hooks);
}
/// A mutex whose lock is a scheduling point and whose contention blocks
/// the thread in the checker, so a descheduled holder never spins the
/// scheduler.
pub struct Mutex<T> {
    inner: std::sync::Mutex<T>,
}
pub struct MutexGuard<'a, T> {
    g: std::mem::ManuallyDrop<std::sync::MutexGuard<'a, T>>,
    addr: usize,
}
#[derive(Debug)]
pub struct WouldBlock;
impl<T> Mutex<T> {
    pub const fn new(v: T) -> Self {
        Self {
            inner: std::sync::Mutex::new(v),
        }
    }
    fn a(&self) -> usize {
        self as *const Self as usize
    }
    fn guard(&self) -> Option<MutexGuard<'_, T>> {
        let g = match self.inner.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        Some(MutexGuard {
            g: std::mem::ManuallyDrop::new(g),
            addr: self.a(),
        })
    }
    /// The contents for a state dump, if nobody holds the lock.
    pub fn peek<R>(&self, f: impl FnOnce(&T) -> R) -> Option<R> {
        self.inner.try_lock().ok().map(|g| f(&g))
    }
    /// Never poisoned: the std signature keeps call sites alike in both builds.
    #[track_caller]
    pub fn lock(&self) -> std::sync::LockResult<MutexGuard<'_, T>> {
        let at = Location::caller();
        let Some((hooks, worker)) = LOCKS
            .get()
            .and_then(|hooks| (hooks.begin)(self.a(), at).map(|worker| (hooks, worker)))
        else {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            return Ok(MutexGuard {
                g: std::mem::ManuallyDrop::new(g),
                addr: self.a(),
            });
        };
        loop {
            if let Some(g) = self.guard() {
                return Ok(g);
            }
            (hooks.held)(worker, self.a(), at);
        }
    }
    #[track_caller]
    pub fn try_lock(&self) -> Result<MutexGuard<'_, T>, WouldBlock> {
        at_point(self.a(), "try_lock", Location::caller());
        let r = self.guard().ok_or(WouldBlock);
        note(|| {
            if r.is_ok() {
                "taken".into()
            } else {
                "held".into()
            }
        });
        r
    }
}
impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        // SAFETY: dropped once, here.
        unsafe { std::mem::ManuallyDrop::drop(&mut self.g) };
        if let Some(hooks) = LOCKS.get() {
            (hooks.released)(self.addr);
        }
    }
}
#[track_caller]
pub fn read_arrival<T>(node: *const T) {
    at_point(node.addr(), "read arrival", Location::caller());
}

impl<T> std::ops::Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.g
    }
}
impl<T> std::ops::DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.g
    }
}
