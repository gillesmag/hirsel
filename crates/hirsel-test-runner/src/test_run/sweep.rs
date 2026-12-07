use super::{LaunchSpec, Ran};
use hirsel_core_driver::meter::law_report;
use hirsel_core_ids::launch::TestSweep;
use serde::{Deserialize, Serialize};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Failure {
    pub sweep: TestSweep,
    pub ordinal: Option<usize>,
    pub problem: Option<String>,
}

struct Report {
    available: u64,
    handles: u64,
    escaped: bool,
    refused: bool,
    prefix: Vec<[u64; 4]>,
}

impl Report {
    fn read(path: &Path, sweep: TestSweep) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        let mut words = bytes.chunks_exact(8);
        if !words.remainder().is_empty() {
            return None;
        }
        let mut words = words
            .by_ref()
            .map(|word| u64::from_le_bytes(word.try_into().unwrap()));
        let available = words.next()?;
        let handles = words.next()?;
        let escaped = words.next()? == 1;
        let refused = words.next()? == 1;
        let mut prefix = Vec::new();
        while let Some(kind) = words.next() {
            let site = words.next()?;
            prefix.push(match sweep {
                TestSweep::Admission => [kind, site, words.next()?, words.next()?],
                TestSweep::Io => [kind, site, 0, 0],
            });
        }
        Some(Self {
            available,
            handles,
            escaped,
            refused,
            prefix,
        })
    }
}

fn passed(run: &Ran) -> bool {
    !run.timed_out && std::process::ExitStatus::from_raw(run.status).success()
}

pub(super) fn run(spec: &LaunchSpec, sweep: TestSweep) -> io::Result<Ran> {
    let start = Instant::now();
    let scratch = tempfile::tempdir()?;
    let scratch_path = scratch.path().canonicalize()?;
    let (mut baseline, report) = attempt(spec, sweep, &scratch_path, 0)?;
    if !passed(&baseline) {
        return Ok(baseline);
    }
    let Some(report) = report else {
        baseline.sweep_failure = Some(Failure {
            sweep,
            ordinal: None,
            problem: Some(format!(
                "the runtime did not report the baseline {} sequence",
                sweep.name()
            )),
        });
        return Ok(baseline);
    };
    if report.refused || report.handles != 0 {
        baseline.sweep_failure = Some(Failure {
            sweep,
            ordinal: None,
            problem: Some(if report.refused {
                "the baseline reported an unexpected refusal".into()
            } else {
                "the baseline left host resources open".into()
            }),
        });
        return Ok(baseline);
    }
    let timing = law_report::active();
    let result = hirsel_guard::in_order_on(
        hirsel_guard::Pool {
            threads: super::admitted_sweep_jobs(spec.sweep_jobs, spec.memory_budget),
            stack: hirsel_guard::JOB_STACK,
        },
        (1..=report.prefix.len()).collect(),
        |ordinal| {
            let _timing = law_report::enter(timing.clone());
            check_ordinal(spec, sweep, &scratch_path, ordinal, &report)
        },
    );
    let mut run = match result {
        Ok(_) => baseline,
        Err(OrdinalError::Failed(run)) => *run,
        Err(OrdinalError::Launch(error)) => return Err(error),
    };
    run.wall_time = start.elapsed();
    Ok(run)
}

fn attempt(
    spec: &LaunchSpec,
    sweep: TestSweep,
    scratch: &Path,
    ordinal: usize,
) -> io::Result<(Ran, Option<Report>)> {
    // The runtime also writes a pending file beside this report before renaming it.
    let directory = tempfile::tempdir_in(scratch)?;
    let path = directory.path().join(sweep.name());
    let run = spec.run_once(Some((sweep, &path, ordinal)))?;
    Ok((run, Report::read(&path, sweep)))
}

enum OrdinalError {
    Launch(io::Error),
    Failed(Box<Ran>),
}

impl From<io::Error> for OrdinalError {
    fn from(error: io::Error) -> Self {
        Self::Launch(error)
    }
}

fn check_ordinal(
    spec: &LaunchSpec,
    sweep: TestSweep,
    scratch: &Path,
    ordinal: usize,
    report: &Report,
) -> Result<(), OrdinalError> {
    let (mut run, observed) = attempt(spec, sweep, scratch, ordinal).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("{} #{ordinal}: {error}", sweep.name()),
        )
    })?;
    let problem = match &observed {
        None if passed(&run) => Some(format!(
            "the runtime did not report the injected {}",
            sweep.name()
        )),
        Some(observed)
            if !observed.refused || observed.prefix.as_slice() != &report.prefix[..ordinal] =>
        {
            Some(format!(
                "the {} sequence changed before the injected refusal",
                sweep.name()
            ))
        }
        Some(observed) if observed.available != report.available || observed.handles != 0 => {
            Some("the test left charges or host resources live".into())
        }
        _ => None,
    };
    let escaped =
        sweep == TestSweep::Admission && observed.is_some_and(|observed| observed.escaped);
    let accepted = passed(&run)
        || !run.timed_out
            && std::process::ExitStatus::from_raw(run.status).code() == Some(101)
            && escaped;
    if problem.is_some() || !accepted {
        run.sweep_failure = Some(Failure {
            sweep,
            ordinal: Some(ordinal),
            problem,
        });
        return Err(OrdinalError::Failed(Box::new(run)));
    }
    Ok(())
}
