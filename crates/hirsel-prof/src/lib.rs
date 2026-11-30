//! Portable CPU profiles for Hirsel.

mod compact;
mod image;
mod import;
mod memory;
mod observation;
mod panic_trace;
mod pprof;
mod profile;
mod query;
mod record;
mod tail;
mod unwind;

pub use panic_trace::{PanicFrame, symbolize_panic};
pub use pprof::export_pprof;
pub use profile::{Profile, ProfileWriter, RunMeta};
pub use query::{By, Group, Query, QueryResult, query};

#[cfg(test)]
hirsel_guard::install!();

mod capture;
pub use capture::{CaptureOptions, Launch, MemMode, ObservationOptions, SymbolSource, replay};

mod host;
pub use host::{CONFIGURABLE_STACK_BYTES, LIVE_RSS_SAMPLING, attach, run};
mod sources;
pub use sources::SourceRoots;
