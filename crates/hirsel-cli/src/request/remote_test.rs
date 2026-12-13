use super::{Opt, Request};
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod client;
mod server;
pub(super) use server::serve;
mod snapshot;
mod worker;

pub(super) use self::client::client;
pub(crate) use self::worker::leaf_reader;
pub(super) use self::worker::{TargetRequest, WORKER, worker};

type Error = Box<dyn std::error::Error>;
type Selection = (String, Option<u64>);

const ROUTE: &str = "/v1/test-attempts";
const CUSTODY_REMAINING_MS: &str = "Hirsel-Custody-Remaining-Ms";
const TOKEN: &str = "HIRSEL_TEST_REMOTE_TOKEN";
const ROWS: usize = 8192;
const PAGE_BYTES: usize = 2 << 20;
const RESULTS_BYTES: usize = 40 << 20;
pub(super) const ARTIFACT_BYTES: usize = 32 << 20;
pub(super) const ARTIFACT_TOTAL: usize = 128 << 20;

pub(super) fn requested(request: &Request<Opt>) -> bool {
    request
        .options
        .iter()
        .any(|option| matches!(option, Opt::TestRemote(_)))
}

pub(super) fn admit_plan(tests: usize, rounds: u64) -> Result<(), Error> {
    if tests != 0 && rounds > (ROWS / tests) as u64 {
        return Err("target test plan exceeds the remote row limit".into());
    }
    Ok(())
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Row {
    sequence: usize,
    result: Value,
    tape: Option<Artifact>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    digest: String,
    bytes: usize,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Terminal {
    rows: usize,
    status: i32,
    diagnostic: Option<String>,
    target: String,
    snapshot: String,
    compiler: String,
    checker: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Page {
    rows: Vec<Row>,
    terminal: Option<Terminal>,
}

fn forwarded(option: &Opt) -> bool {
    match option {
        Opt::Setting(value) => {
            value.starts_with(&format!("{}=", crate::launch_settings::TEST_ROOT.key))
        }
        Opt::TestBackend(engine) => !engine.contains(','),
        Opt::Grant(value) => {
            matches!(
                value.as_str(),
                "Clock" | "Random" | "Stdin" | "Stdout" | "Stderr" | "Tasks" | "Telemetry"
            ) || value.starts_with("ReadOnlyDir=")
        }
        Opt::Filter(_)
        | Opt::TestExact(_)
        | Opt::TestJobs(_)
        | Opt::TestTimeout(_)
        | Opt::Locked
        | Opt::Rerun
        | Opt::FailFast
        | Opt::Sim
        | Opt::SimSeed(_)
        | Opt::SimSeeds(_)
        | Opt::SimSkew(_)
        | Opt::SimStrategy(_)
        | Opt::SimMinimize
        | Opt::NoSimMinimize
        | Opt::SimReplay(_)
        | Opt::AllowBuildDrift
        | Opt::AllowHostGrants
        | Opt::SeedBase(_)
        | Opt::Release
        | Opt::DebugLines(_)
        | Opt::TestDebug
        | Opt::Laws
        | Opt::Target(_) => true,
        _ => false,
    }
}
