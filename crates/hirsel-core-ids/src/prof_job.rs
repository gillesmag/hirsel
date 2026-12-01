//! The work `hirsel prof` hands its installed profiler, `libexec/hirsel/prof`.
//! The compiler reads the command line, settings and workspace; the profiler
//! owns sampling and the SQLite profile, so the compiler links neither. The
//! job travels as the profiler's one argument, encoded as JSON. Paths stay
//! host bytes, so a path that is not UTF-8 reaches the profiler unchanged.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::prof_settings::{MemMode, Memory};

/// One profiler request.
#[derive(Serialize, Deserialize)]
pub enum Job {
    /// Profile a just-built executable, or observe its tape replay. The
    /// profiler writes the [`Outcome`] to `outcome`; the program's standard
    /// output and error are the profiler's own.
    Capture {
        launch: Launch,
        /// `Some` to replay: the profile path, written only when the replay
        /// verifies. `None` samples a live run with `sampling`.
        replay: Option<OsString>,
        sampling: Sampling,
        outcome: OsString,
    },
    /// Sample a running process until it exits, the duration ends or the
    /// profiler is interrupted.
    Attach {
        pid: u32,
        duration: Option<Duration>,
        sampling: Sampling,
        /// Detached debug information to use in place of the default search.
        debug: Option<OsString>,
        sources: Sources,
    },
    Query {
        profile: OsString,
        query: Query,
        limit: usize,
        json: bool,
    },
    ExportPprof {
        input: OsString,
        out: OsString,
    },
    /// Resolve a saved panic log's return addresses against `executable`.
    Symbolize {
        trace: OsString,
        executable: OsString,
    },
}

/// The process a capture launches.
#[derive(Serialize, Deserialize)]
pub struct Launch {
    pub executable: OsString,
    pub arguments: Vec<String>,
    pub record: Option<OsString>,
    pub compiler_worker: Option<OsString>,
    pub observation: Option<Observation>,
    pub sources: Sources,
}

/// What the launched runtime reports about itself, and where it writes it.
#[derive(Serialize, Deserialize)]
pub struct Observation {
    pub path: OsString,
    pub tasks: bool,
    pub mem: Option<MemMode>,
    pub memory: Memory,
}

/// How a live capture samples.
#[derive(Serialize, Deserialize)]
pub struct Sampling {
    pub out: OsString,
    pub freq: u64,
    pub pmu: Option<String>,
    pub kernel: bool,
    pub stack_bytes: Option<u32>,
}

/// Where a profile's source files are found; the profiler adds the bundled
/// std sources it ships with.
#[derive(Serialize, Deserialize)]
pub struct Sources {
    pub explicit: Option<OsString>,
    pub workspace: BTreeMap<String, OsString>,
    pub foreign: Option<OsString>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum By {
    SelfCost,
    Inclusive,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Group {
    DefPath,
    Instance,
}

#[derive(Serialize, Deserialize)]
pub enum Query {
    Summary,
    Tail,
    Schema,
    PeakMem,
    Top {
        by: By,
        event: Option<String>,
        group: Group,
        filter: Option<String>,
    },
    Annotate {
        target: String,
    },
    Callers {
        target: String,
        depth: u32,
    },
    Callees {
        target: String,
        depth: u32,
    },
    Diff {
        head: OsString,
        by: By,
        group: Group,
        min_delta_pct: f64,
    },
    Sql {
        statement: String,
        timeout: Duration,
    },
}

/// How a capture ended: the launched program's raw wait status, or why the
/// profiler refused or failed.
#[derive(Serialize, Deserialize)]
pub enum Outcome {
    Exited(i32),
    Failed(String),
}
