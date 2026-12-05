//! Append each completed phase and its Store timings to the law board report.
use hirsel_core_ids::law_report::{self, now};
use serde::{Serialize, Serializer};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const SLOWEST_LOOKUPS: usize = 32;

#[derive(Default)]
struct Active {
    report: Option<Arc<Report>>,
    phases: Vec<StoreTiming>,
}

thread_local! {
    static ACTIVE: RefCell<Active> = const { RefCell::new(Active {
        report: None,
        phases: Vec::new(),
    }) };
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
        Self::open(Path::new(&path)).map(Some)
    }

    pub fn open(path: &Path) -> io::Result<Arc<Self>> {
        let path = std::path::absolute(path)?;
        let output = File::options().append(true).open(&path)?;
        Ok(Arc::new(Self {
            path,
            output,
            failed: AtomicBool::new(false),
        }))
    }

    fn worker(&self, command: &mut Command, start_ns: u64) {
        command
            .env_remove(law_report::OUTPUT_ENV)
            .env(law_report::WORKER_OUTPUT_ENV, &self.path)
            .env(law_report::WORKER_START_ENV, start_ns.to_string());
    }

    fn phase(&self, phase: &'static str, start_ns: u64, end_ns: u64, store: &StoreTiming) {
        if self.failed.load(Ordering::Relaxed) {
            return;
        }
        let append = || -> io::Result<()> {
            let store = if store.slowest.is_empty() && store.write.count == 0 {
                None
            } else {
                Some(serde_json::to_string(store)?)
            };
            law_report::phase(&self.output, phase, start_ns, end_ns, store.as_deref())
        };
        if let Err(error) = append()
            && !self.failed.swap(true, Ordering::Relaxed)
        {
            eprintln!("hirsel: write law report {}: {error}", self.path.display());
        }
    }
}

pub fn enter(report: Option<Arc<Report>>) -> Scope {
    Scope(
        ACTIVE.replace(Active {
            report,
            phases: Vec::new(),
        }),
        PhantomData,
    )
}

pub struct Scope(Active, PhantomData<*const ()>);

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.replace(std::mem::take(&mut self.0));
    }
}

pub fn active() -> Option<Arc<Report>> {
    ACTIVE.with_borrow(|active| active.report.clone())
}

pub fn span(phase: &'static str) -> Option<Span> {
    ACTIVE.with_borrow_mut(|active| {
        let report = active.report.clone()?;
        active.phases.push(StoreTiming::default());
        Some(Span {
            report,
            start_ns: now(),
            phase,
            thread: PhantomData,
        })
    })
}

pub struct Span {
    report: Arc<Report>,
    start_ns: u64,
    phase: &'static str,
    thread: PhantomData<*const ()>,
}

impl Span {
    pub fn worker(&self, command: &mut Command) {
        self.report.worker(command, self.start_ns);
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let end_ns = now();
        let store = ACTIVE.with_borrow_mut(|active| active.phases.pop().unwrap());
        self.report.phase(self.phase, self.start_ns, end_ns, &store);
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Hit,
    Miss,
    Error,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize)]
struct Lookup {
    elapsed_ns: u64,
    start_ns: u64,
    outcome: Outcome,
}

#[derive(Default, Serialize)]
struct Total {
    count: u64,
    elapsed_ns: u64,
}

impl Total {
    fn add(&mut self, elapsed_ns: u64) {
        self.count += 1;
        self.elapsed_ns += elapsed_ns;
    }
}

#[derive(Default, Serialize)]
struct StoreTiming {
    hit: Total,
    miss: Total,
    error: Total,
    write: Total,
    #[serde(serialize_with = "slowest_first")]
    slowest: BinaryHeap<Reverse<Lookup>>,
}

impl StoreTiming {
    fn lookup(&mut self, sample: Lookup) {
        let total = match sample.outcome {
            Outcome::Hit => &mut self.hit,
            Outcome::Miss => &mut self.miss,
            Outcome::Error => &mut self.error,
        };
        total.add(sample.elapsed_ns);
        if self.slowest.len() < SLOWEST_LOOKUPS {
            self.slowest.push(Reverse(sample));
        } else if let Some(mut fastest) = self.slowest.peek_mut()
            && sample > fastest.0
        {
            *fastest = Reverse(sample);
        }
    }
}

fn slowest_first<S: Serializer>(
    heap: &BinaryHeap<Reverse<Lookup>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut samples: Vec<_> = heap.iter().map(|sample| &sample.0).collect();
    samples.sort_unstable_by(|left, right| right.cmp(left));
    samples.serialize(serializer)
}

fn start_store_op() -> Option<u64> {
    ACTIVE.with_borrow(|active| (!active.phases.is_empty()).then(now))
}

pub(crate) fn lookup<T>(lookup: impl FnOnce() -> T, found: impl FnOnce(&T) -> Option<bool>) -> T {
    let Some(start_ns) = start_store_op() else {
        return lookup();
    };
    let result = lookup();
    let elapsed_ns = now() - start_ns;
    let outcome = match found(&result) {
        Some(true) => Outcome::Hit,
        Some(false) => Outcome::Miss,
        None => Outcome::Error,
    };
    ACTIVE.with_borrow_mut(|active| {
        active.phases.last_mut().unwrap().lookup(Lookup {
            elapsed_ns,
            start_ns,
            outcome,
        });
    });
    result
}

pub(crate) fn store_read<T>(read: impl FnOnce() -> io::Result<Option<T>>) -> io::Result<Option<T>> {
    lookup(read, |result| result.as_ref().ok().map(Option::is_some))
}

pub(crate) struct WriteTiming(u64);

pub(crate) fn store_write() -> Option<WriteTiming> {
    start_store_op().map(WriteTiming)
}

impl Drop for WriteTiming {
    fn drop(&mut self) {
        let elapsed_ns = now() - self.0;
        ACTIVE.with_borrow_mut(|active| active.phases.last_mut().unwrap().write.add(elapsed_ns));
    }
}

pub fn finish(report: &serde_json::Value) -> io::Result<()> {
    match active() {
        Some(active) if active.failed.load(Ordering::Relaxed) => {
            Err(io::Error::other("law report phase append failed"))
        }
        Some(active) => writeln!(&active.output, "{report}"),
        None => writeln!(hirsel_guard::output::stdout().lock(), "{report}"),
    }
}
