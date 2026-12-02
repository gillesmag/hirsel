use super::{LaunchSpec, Ran};
use serde::{Deserialize, Serialize};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Failure {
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
    fn read(path: &Path) -> Option<Self> {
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
            prefix.push([kind, words.next()?, words.next()?, words.next()?]);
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

pub(super) fn sweep(spec: &mut LaunchSpec) -> io::Result<Ran> {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().canonicalize()?.join("admissions");
    let mut baseline = spec.run_once(Some((&path, 0)))?;
    if !passed(&baseline) {
        return Ok(baseline);
    }
    let Some(report) = Report::read(&path) else {
        baseline.admission_failure = Some(Failure {
            ordinal: None,
            problem: Some("the runtime did not report the baseline admissions".into()),
        });
        return Ok(baseline);
    };
    if report.handles != 0 {
        baseline.admission_failure = Some(Failure {
            ordinal: None,
            problem: Some("the baseline left host resources open".into()),
        });
        return Ok(baseline);
    }
    for ordinal in 1..=report.prefix.len() {
        std::fs::remove_file(&path)?;
        let mut run = spec.run_once(Some((&path, ordinal)))?;
        baseline.wall_time += run.wall_time;
        let observed = Report::read(&path);
        let problem = match &observed {
            None if passed(&run) => Some("the runtime did not report the injected admission"),
            Some(observed)
                if !observed.refused || observed.prefix.as_slice() != &report.prefix[..ordinal] =>
            {
                Some("the admission sequence changed before the injected refusal")
            }
            Some(observed) if observed.available != report.available || observed.handles != 0 => {
                Some("the test left charges or host resources live")
            }
            _ => None,
        };
        let escaped = observed.is_some_and(|observed| observed.escaped);
        let accepted = passed(&run)
            || !run.timed_out
                && std::process::ExitStatus::from_raw(run.status).code() == Some(101)
                && escaped;
        if problem.is_some() || !accepted {
            run.admission_failure = Some(Failure {
                ordinal: Some(ordinal),
                problem: problem.map(str::to_owned),
            });
            run.wall_time = baseline.wall_time;
            return Ok(run);
        }
    }
    Ok(baseline)
}
