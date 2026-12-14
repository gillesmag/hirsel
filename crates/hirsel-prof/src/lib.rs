//! Portable CPU profiles for Hirsel.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod compact;
mod image;
mod import;
mod joins;
mod memory;
mod observation;
mod panic_trace;
mod pprof;
mod profile;
mod query;
mod record;
mod runtime_names;
mod tail;
mod unwind;

pub use panic_trace::{PanicFrame, symbolize_panic};
pub use pprof::export_pprof;
pub use profile::{Profile, ProfileWriter, RunMeta};
pub use query::{By, Group, Query, QueryResult, query};

#[cfg(test)]
hirsel_guard::install!();

/// Capture identity and sample quality stored in a finished profile.
pub fn capture_quality(path: &std::path::Path) -> profile::Result<serde_json::Value> {
    query::quality(Profile::open(path)?.connection())
}

mod capture;
pub use capture::{CaptureOptions, Launch, MemMode, ObservationOptions, replay};

mod host;
pub use host::{CONFIGURABLE_STACK_BYTES, LIVE_RSS_SAMPLING, attach, run};
mod sources;
pub use sources::SourceRoots;
