//! Paths stay host `OsString` bytes so non-UTF-8 paths survive the JSON handoff.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::prof_settings::{MemMode, Memory};

#[derive(Serialize, Deserialize)]
pub enum Job {
    Capture {
        launch: Launch,
        replay: Option<OsString>,
        sampling: Sampling,
        outcome: OsString,
    },
    Attach {
        pid: u32,
        duration: Option<Duration>,
        sampling: Sampling,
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
    Symbolize {
        trace: OsString,
        executable: OsString,
    },
}

#[derive(Serialize, Deserialize)]
pub struct Launch {
    pub executable: OsString,
    pub arguments: Vec<String>,
    pub record: Option<OsString>,
    pub observation: Option<Observation>,
    pub sources: Sources,
}

#[derive(Serialize, Deserialize)]
pub struct Observation {
    pub path: OsString,
    pub tasks: bool,
    pub mem: Option<MemMode>,
    pub memory: Memory,
}

#[derive(Serialize, Deserialize)]
pub struct Sampling {
    pub out: OsString,
    pub freq: u64,
    pub pmu: Option<String>,
    pub kernel: bool,
    pub stack_bytes: Option<u32>,
}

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
    Stages,
    Units,
    Losses,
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

#[derive(Serialize, Deserialize)]
pub enum Outcome {
    Exited(i32),
    Failed(String),
}
