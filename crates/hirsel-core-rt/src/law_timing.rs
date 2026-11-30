//! Source timestamps for the native worker of a law board invocation.
use hirsel_core_ids::law_report::{self, now};
use std::fs::File;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

struct Worker {
    output: File,
    start_ns: u64,
    entered: AtomicBool,
}

static WORKER: OnceLock<Option<Worker>> = OnceLock::new();

/// # Safety
/// Only at OS process startup, before opening grants or starting worker threads.
#[inline(never)]
pub(crate) unsafe fn init() {
    WORKER.get_or_init(|| {
        let path = std::env::var_os(law_report::WORKER_OUTPUT_ENV)?;
        let start = std::env::var(law_report::WORKER_START_ENV);
        // SAFETY: the OS entry calls this before spawning any threads, and no
        // guest environment snapshot has been made yet.
        unsafe {
            std::env::remove_var(law_report::WORKER_OUTPUT_ENV);
            std::env::remove_var(law_report::WORKER_START_ENV);
        }
        let start_ns = start.ok()?.parse().ok()?;
        match File::options().append(true).open(path) {
            Ok(output) => Some(Worker {
                output,
                start_ns,
                entered: AtomicBool::new(false),
            }),
            Err(error) => {
                eprintln!("hirsel: open law worker report: {error}");
                None
            }
        }
    });
}

pub(crate) struct Body(&'static Worker, u64);

#[inline(never)]
pub(crate) fn body() -> Option<Body> {
    let worker = WORKER.get()?.as_ref()?;
    if worker.entered.swap(true, Ordering::Relaxed) {
        return None;
    }
    let start_ns = now();
    worker.phase("worker_startup", worker.start_ns, start_ns);
    Some(Body(worker, start_ns))
}

impl Body {
    pub(crate) fn finish(self) {
        self.0.phase("body", self.1, now());
    }
}

impl Worker {
    fn phase(&self, phase: &'static str, start_ns: u64, end_ns: u64) {
        if let Err(error) = law_report::phase(&self.output, phase, start_ns, end_ns, None) {
            eprintln!("hirsel: write law worker report: {error}");
        }
    }
}
