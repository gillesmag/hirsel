use super::{LaunchSpec, Ran};
use hirsel_core_ids::launch::TestSweep;
use serde::{Deserialize, Serialize};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;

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

pub(super) fn run(spec: &mut LaunchSpec, sweep: TestSweep) -> io::Result<Ran> {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().canonicalize()?.join(sweep.name());
    let mut baseline = spec.run_once(Some((sweep, &path, 0)))?;
    if !passed(&baseline) {
        return Ok(baseline);
    }
    let Some(report) = Report::read(&path, sweep) else {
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
    for ordinal in 1..=report.prefix.len() {
        std::fs::remove_file(&path)?;
        let mut run = spec.run_once(Some((sweep, &path, ordinal)))?;
        baseline.wall_time += run.wall_time;
        let observed = Report::read(&path, sweep);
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
            run.wall_time = baseline.wall_time;
            return Ok(run);
        }
    }
    Ok(baseline)
}
