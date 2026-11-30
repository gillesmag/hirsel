//! Wall-clock phase timestamps for a resident request. Set
//! `HIRSEL_TRACE_REQUEST_PHASES=1` in the server and client environment to
//! receive one `hirsel-request-phases` JSON line on the client's stderr.
use serde::Serialize;
use std::cell::RefCell;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};

pub fn enabled() -> bool {
    std::env::var_os("HIRSEL_TRACE_REQUEST_PHASES").is_some_and(|value| value == "1")
}

pub(crate) fn parse_work(parsed_bytes: usize, parse_misses: usize, parse_hits: usize) {
    eprintln!(
        "hirsel-build-work {}",
        serde_json::json!({
            "parsed_bytes": parsed_bytes,
            "parse_misses": parse_misses,
            "parse_hits": parse_hits,
        })
    );
}

pub(crate) fn body_work(
    enabled: bool,
    body_hits: usize,
    body_checks: usize,
    retained_bodies: usize,
) {
    if enabled {
        eprintln!(
            "hirsel-build-work {}",
            serde_json::json!({
                "body_hits": body_hits,
                "retained_bodies": retained_bodies,
                "body_checks": body_checks,
            })
        );
    }
}

thread_local! {
    static ACTIVE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

#[derive(Serialize)]
struct Trace {
    pid: u32,
    request: u64,
    /// Add this to an event's offset to compare timestamps across processes.
    start_ns: u64,
    events: Vec<Event>,
}

#[derive(Serialize)]
struct Event {
    phase: &'static str,
    boundary: Boundary,
    ns: u64,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Boundary {
    Mark,
    Begin,
    End,
}

pub fn begin() {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let Ok(start_ns) = hirsel_host_tools::monotonic_ns() else {
        return;
    };
    let trace = Trace {
        pid: std::process::id(),
        request: NEXT.fetch_add(1, Ordering::Relaxed),
        start_ns,
        events: Vec::new(),
    };
    ACTIVE.with_borrow_mut(|active| *active = Some(trace));
    mark("request accepted");
}

pub fn finish() {
    mark("reply");
    if let Some(trace) = ACTIVE.with_borrow_mut(Option::take)
        && let Ok(line) = serde_json::to_string(&trace)
    {
        let _ = writeln!(io::stderr().lock(), "hirsel-request-phases {line}");
    }
}

fn record(phase: &'static str, boundary: Boundary) -> bool {
    ACTIVE.with_borrow_mut(|active| {
        if let Some(trace) = active
            && let Ok(now) = hirsel_host_tools::monotonic_ns()
        {
            trace.events.push(Event {
                phase,
                boundary,
                ns: now - trace.start_ns,
            });
            true
        } else {
            false
        }
    })
}

pub fn mark(phase: &'static str) {
    record(phase, Boundary::Mark);
}

pub struct Span(&'static str);

pub fn span(phase: &'static str) -> Option<Span> {
    record(phase, Boundary::Begin).then_some(Span(phase))
}

impl Drop for Span {
    fn drop(&mut self) {
        record(self.0, Boundary::End);
    }
}
