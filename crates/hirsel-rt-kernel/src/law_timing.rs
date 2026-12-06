//! Source timestamps for the native worker of a law board invocation.
//!
//! Only a test worker's entry calls [`hirsel_core_law_timing_init`]. The guest
//! root reaches the recorder through [`HOOKS`] alone, so an executable whose
//! entry never installs it links none of the recorder.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use hirsel_core_ids::law_report::{self, now};
use std::fs::File;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

struct Worker {
    output: File,
    start_ns: u64,
    entered: AtomicBool,
}

struct Hooks {
    enter: fn() -> Option<u64>,
    finish: fn(u64),
}

static WORKER: OnceLock<Worker> = OnceLock::new();
static HOOKS: AtomicPtr<Hooks> = AtomicPtr::new(std::ptr::null_mut());

/// Install the worker's law report when the test runner supplied one.
///
/// # Safety
/// Only at OS process startup, before opening grants, snapshotting the guest
/// environment or starting worker threads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_law_timing_init() {
    static RECORDER: Hooks = Hooks { enter, finish };
    let Some(path) = std::env::var_os(law_report::WORKER_OUTPUT_ENV) else {
        return;
    };
    let start = std::env::var(law_report::WORKER_START_ENV);
    // SAFETY: the caller is single-threaded and no guest environment snapshot
    // has been made yet.
    unsafe {
        std::env::remove_var(law_report::WORKER_OUTPUT_ENV);
        std::env::remove_var(law_report::WORKER_START_ENV);
    }
    let Some(start_ns) = start.ok().and_then(|start| start.parse().ok()) else {
        return;
    };
    match File::options().append(true).open(path) {
        Ok(output) => {
            let worker = Worker {
                output,
                start_ns,
                entered: AtomicBool::new(false),
            };
            if WORKER.set(worker).is_ok() {
                HOOKS.store((&raw const RECORDER).cast_mut(), Ordering::Release);
            }
        }
        Err(error) => eprintln!("hirsel: open law worker report: {error}"),
    }
}

pub(crate) struct Body(&'static Hooks, u64);

#[inline]
pub(crate) fn body() -> Option<Body> {
    // Opaque so the optimizer cannot resolve the calls to RECORDER, the only
    // value it sees stored, and link the recorder into every executable.
    let hooks = std::hint::black_box(HOOKS.load(Ordering::Acquire));
    // SAFETY: a non-null pointer is RECORDER, which is static.
    let hooks = unsafe { hooks.as_ref()? };
    Some(Body(hooks, (hooks.enter)()?))
}

impl Body {
    pub(crate) fn finish(self) {
        (self.0.finish)(self.1);
    }
}

fn enter() -> Option<u64> {
    let worker = WORKER.get()?;
    if worker.entered.swap(true, Ordering::Relaxed) {
        return None;
    }
    let start_ns = now();
    phase(worker, "worker_startup", worker.start_ns, start_ns);
    Some(start_ns)
}

fn finish(start_ns: u64) {
    if let Some(worker) = WORKER.get() {
        phase(worker, "body", start_ns, now());
    }
}

fn phase(worker: &Worker, phase: &'static str, start_ns: u64, end_ns: u64) {
    if let Err(error) = law_report::phase(&worker.output, phase, start_ns, end_ns, None) {
        eprintln!("hirsel: write law worker report: {error}");
    }
}
