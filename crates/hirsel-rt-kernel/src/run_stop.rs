//! Allocation-free generation stop publication, including signal handlers.
use crate::worker_fault::current_slot;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

const MAX_STOP_BYTES: usize = 128;

/// A FAIL-15 run stop name stored inline with zero heap allocation so stops
/// work even under `HostMemory` and inside signal handlers.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Stop {
    buf: [u8; MAX_STOP_BYTES],
    len: u8,
}

impl Stop {
    pub const fn from_static(name: &'static [u8]) -> Self {
        let mut buf = [0u8; MAX_STOP_BYTES];
        let n = if name.len() < MAX_STOP_BYTES {
            name.len()
        } else {
            MAX_STOP_BYTES
        };
        let mut i = 0;
        while i < n {
            buf[i] = name[i];
            i += 1;
        }
        Self { buf, len: n as u8 }
    }

    pub fn from_bytes(name: &[u8]) -> Self {
        let mut buf = [0u8; MAX_STOP_BYTES];
        let n = name.len().min(MAX_STOP_BYTES);
        buf[..n].copy_from_slice(&name[..n]);
        Self { buf, len: n as u8 }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len as usize]
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(self.as_bytes()).unwrap_or("")
    }

    pub fn name(&self) -> &str {
        self.as_str()
    }
}

impl std::fmt::Debug for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Stop").field(&self.as_str()).finish()
    }
}

/// Why a runtime generation ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndReason {
    /// A FAIL-15 run stop ended the generation (`HIRSEL_END_RUN_STOP`).
    RunStop(Stop),
    /// The host requested an orderly stop (`HIRSEL_END_STOPPED`).
    HostStop,
}

pub struct RunEnd {
    /// 0 = Running, 1 = Recording RunStop, 2 = RunStop published, 3 = HostStop.
    state: AtomicU8,
    /// Fast-path flag checked at scheduling points and `hirsel_core_step_out`.
    ended: AtomicBool,
    len: AtomicU8,
    bytes: [AtomicU8; MAX_STOP_BYTES],
}

impl RunEnd {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(0),
            ended: AtomicBool::new(false),
            len: AtomicU8::new(0),
            bytes: [const { AtomicU8::new(0) }; MAX_STOP_BYTES],
        }
    }
    #[inline(always)]
    pub fn is_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// Async-signal-safe first-stop-wins publication. No locks, no allocation,
    /// no stdio. Returns true if this call was the winning first end.
    pub fn record_stop_bytes(&self, name: &[u8]) -> bool {
        let won = self
            .state
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        if won {
            let n = name.len().min(MAX_STOP_BYTES);
            let mut i = 0;
            while i < n {
                self.bytes[i].store(name[i], Ordering::Relaxed);
                i += 1;
            }
            self.len.store(n as u8, Ordering::Relaxed);
            self.state.store(2, Ordering::Release);
            self.ended.store(true, Ordering::Release);
            true
        } else {
            self.ended.store(true, Ordering::Release);
            false
        }
    }

    pub fn record_stop(&self, stop: Stop) -> bool {
        self.record_stop_bytes(stop.as_bytes())
    }

    /// Publish an orderly host stop unless a run stop already won.
    pub fn request_host_stop(&self) -> bool {
        let won = self
            .state
            .compare_exchange(0, 3, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        self.ended.store(true, Ordering::Release);
        self.notify();
        won
    }

    /// Wake the workers that must observe this execution's published stop.
    pub fn notify(&self) {
        crate::readiness::wake_execution(self);
        crate::unit::wake_execution(self);
    }

    /// Read the winning end reason once `is_ended()` is true. Never called from
    /// a signal handler.
    pub fn end_reason(&self) -> Option<EndReason> {
        loop {
            match self.state.load(Ordering::Acquire) {
                0 => return None,
                1 => std::hint::spin_loop(),
                2 => {
                    let n = (self.len.load(Ordering::Acquire) as usize).min(MAX_STOP_BYTES);
                    let mut buf = [0u8; MAX_STOP_BYTES];
                    for (i, slot) in buf.iter_mut().take(n).enumerate() {
                        *slot = self.bytes[i].load(Ordering::Relaxed);
                    }
                    return Some(EndReason::RunStop(Stop { buf, len: n as u8 }));
                }
                _ => return Some(EndReason::HostStop),
            }
        }
    }

    pub fn stop(&self) -> Option<Stop> {
        match self.end_reason() {
            Some(EndReason::RunStop(stop)) => Some(stop),
            _ => None,
        }
    }
}

#[inline(always)]
pub(crate) fn current_end() -> Option<&'static RunEnd> {
    // SAFETY: the worker binding pins the generation until control leaves this operation.
    unsafe { current_slot()?.generation().as_ref() }
}

/// True when the current thread's generation has recorded a run stop or host stop.
#[inline(always)]
pub fn is_ended() -> bool {
    current_end().is_some_and(RunEnd::is_ended)
}

/// Record a run stop on the active generation (if any) and wake peer workers.
/// Does not diverge. Used on host-stack callback boundaries that return to the
/// scheduler loop which checks [`is_ended`].
#[cold]
#[inline(never)]
pub fn record(stop: Stop) {
    if let Some(generation) = current_end() {
        generation.record_stop(stop);
        generation.notify();
    } else {
        crate::process::uncontained_stop(stop);
    }
}

/// Record `stop` and leave the current fiber back to its worker's host stack
/// (`idle`). Caller MUST hold zero locks.
///
/// If no fiber is active and no generation is active (e.g. a standalone unit
/// test calling an internal runtime helper directly), delegates to the single
/// standalone stop exit in `process.rs`.
#[cold]
#[inline(never)]
pub fn raise(stop: Stop) -> ! {
    if let Some(slot) = current_slot() {
        let generation = slot.generation();
        if !generation.is_null() {
            // SAFETY: ExecutionScope pins `generation` for this thread's run.
            unsafe { (*generation).record_stop(stop) };
        }
        let idle_ptr = slot.idle_ptr();
        if !idle_ptr.is_null() {
            // Clear guard before leaving the fiber stack.
            // SAFETY: the current worker is abandoning its own stack.
            unsafe { slot.clear_guard() };
            if let Some(end) = unsafe { generation.as_ref() } {
                end.notify();
            }
            // SAFETY: `idle_ptr` points to the worker's saved host stack slot
            // written by `hirsel_stack::switch` when entering this fiber.
            unsafe {
                let target = *idle_ptr;
                if !target.is_null() {
                    let (asan, tsan) = slot.get_idle_sanitizer();
                    hirsel_stack::sanitizer::asan_start_switch_exit(asan);
                    tsan.switch_to();
                    hirsel_stack::switch_abandon(target);
                }
            }
        }
    }
    crate::process::uncontained_stop(stop)
}

/// Leave the current fiber immediately after observing `is_ended()` (e.g., from
/// `hirsel_core_step_out` in a busy pure-Hirsel peer worker).
#[cold]
#[inline(never)]
pub fn leave_on_ended() -> ! {
    if let Some(slot) = current_slot() {
        let idle_ptr = slot.idle_ptr();
        if !idle_ptr.is_null() {
            // SAFETY: the current worker is abandoning its own stack.
            unsafe { slot.clear_guard() };
            // SAFETY: `idle_ptr` points to the worker's saved host stack slot.
            unsafe {
                let target = *idle_ptr;
                if !target.is_null() {
                    let (asan, tsan) = slot.get_idle_sanitizer();
                    hirsel_stack::sanitizer::asan_start_switch_exit(asan);
                    tsan.switch_to();
                    hirsel_stack::switch_abandon(target);
                }
            }
        }
    }
    // Outside a fiber, there is no fiber to abandon; fall back to recording.
    if let Some(stop) = current_end().and_then(RunEnd::stop) {
        crate::process::uncontained_stop(stop)
    }
    crate::process::uncontained_stop(Stop::from_static(b"Stopped"))
}

#[cold]
#[inline(never)]
pub fn stop_static(name: &'static [u8]) -> ! {
    raise(Stop::from_static(name))
}
