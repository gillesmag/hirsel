//! Append source intervals to a law board invocation's report.
use hirsel_core_ids::law_report::{self, now};
use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

thread_local! {
    static ACTIVE: RefCell<Option<Arc<Report>>> = const { RefCell::new(None) };
}

pub struct Report {
    path: PathBuf,
    output: File,
    failed: AtomicBool,
}

impl Report {
    pub fn from_env() -> io::Result<Option<Arc<Self>>> {
        let Some(path) = std::env::var_os(law_report::OUTPUT_ENV) else {
            return Ok(None);
        };
        let path = std::path::absolute(path)?;
        let output = File::options().append(true).open(&path)?;
        Ok(Some(Arc::new(Self {
            path,
            output,
            failed: AtomicBool::new(false),
        })))
    }

    fn worker(&self, command: &mut Command, start_ns: u64) {
        command
            .env_remove(law_report::OUTPUT_ENV)
            .env(law_report::WORKER_OUTPUT_ENV, &self.path)
            .env(law_report::WORKER_START_ENV, start_ns.to_string());
    }

    fn phase(&self, phase: &'static str, start_ns: u64) {
        if !self.failed.load(Ordering::Relaxed)
            && let Err(error) = law_report::phase(&self.output, phase, start_ns, now())
            && !self.failed.swap(true, Ordering::Relaxed)
        {
            eprintln!("hirsel: write law report {}: {error}", self.path.display());
        }
    }
}

pub fn enter(report: Option<Arc<Report>>) -> Scope {
    Scope(ACTIVE.replace(report))
}

pub struct Scope(Option<Arc<Report>>);

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.replace(self.0.take());
    }
}

pub fn active() -> Option<Arc<Report>> {
    ACTIVE.with_borrow(Clone::clone)
}

pub fn span(phase: &'static str) -> Option<Span> {
    active().map(|report| Span {
        report,
        start_ns: now(),
        phase,
    })
}

pub struct Span {
    report: Arc<Report>,
    start_ns: u64,
    phase: &'static str,
}

impl Span {
    pub fn worker(&self, command: &mut Command) {
        self.report.worker(command, self.start_ns);
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        self.report.phase(self.phase, self.start_ns);
    }
}

pub(crate) fn lookup<T>(lookup: impl FnOnce() -> T, found: impl FnOnce(&T) -> Option<bool>) -> T {
    let Some(report) = active() else {
        return lookup();
    };
    let start_ns = now();
    let result = lookup();
    let phase = match found(&result) {
        Some(true) => "store_hit",
        Some(false) => "store_miss",
        None => "store_error",
    };
    report.phase(phase, start_ns);
    result
}

pub(crate) fn store_read<T>(read: impl FnOnce() -> io::Result<Option<T>>) -> io::Result<Option<T>> {
    lookup(read, |result| result.as_ref().ok().map(Option::is_some))
}

pub fn finish(report: &serde_json::Value) -> io::Result<()> {
    match active() {
        Some(active) if active.failed.load(Ordering::Relaxed) => {
            Err(io::Error::other("law report phase append failed"))
        }
        Some(active) => writeln!(&active.output, "{report}"),
        None => writeln!(io::stdout().lock(), "{report}"),
    }
}
