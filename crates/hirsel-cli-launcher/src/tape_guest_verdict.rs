use hirsel_cli_args::ReplayExport;
use hirsel_cli_output::{Envelope, Failure};
use serde_json::{Value, json};
use std::io::{self, BufRead, Seek, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Summary {
    sealed: usize,
    total: usize,
    opaque: usize,
    pruned: usize,
}

fn parse_summary(line: &str) -> Option<Summary> {
    let rest = line.strip_prefix("replay: sealed: ")?;
    let (counts, rest) = rest.split_once(" units; opaque: ")?;
    let (sealed, total) = counts.split_once(" of ")?;
    let sealed = sealed.parse::<usize>().ok()?;
    let total = total.parse::<usize>().ok()?;
    let (opaque, pruned) = match rest.split_once("; pruned: ") {
        Some((opaque, pruned)) => (opaque.parse::<usize>().ok()?, pruned.parse::<usize>().ok()?),
        None => (rest.parse::<usize>().ok()?, 0),
    };
    Some(Summary {
        sealed,
        total,
        opaque,
        pruned,
    })
}

fn verdict(line: &str) -> Option<Value> {
    let detail = line.strip_prefix("replay: ")?;
    if detail.starts_with("sealed: ") {
        return None;
    }
    if let Some(reason) = detail.strip_prefix("refused: ") {
        return Some(json!({"kind":"Refused", "reason":reason}));
    }
    if let Some(block) = detail.strip_prefix("Damaged at block ") {
        return Some(json!({"kind":"Damaged", "block":block.parse::<u64>().ok()?.to_string()}));
    }
    let (kind, tail) = detail.split_once(" at ")?;
    let (record, tail) = tail.split_once(" in ")?;
    let record = record.parse::<u64>().ok()?.to_string();
    let unit = tail.split_ascii_whitespace().next()?;
    match kind {
        "Truncated" | "Corrupt" => Some(json!({"kind":kind,"record":record,"unit":unit})),
        _ => {
            let why = kind.strip_prefix("Diverged(")?.strip_suffix(')')?;
            Some(json!({"kind":"Different","reason":why,"record":record,"unit":unit}))
        }
    }
}

pub fn execute(
    command: &mut Command,
    tape: Option<&Path>,
    outputs: Option<&ReplayExport>,
    telemetry: Option<&Path>,
    require_same_build: bool,
    env: &mut Envelope,
) -> io::Result<()> {
    use hirsel_cli_output::{Effect, ExitClass, RefusalCode};
    let mut log = tempfile::tempfile()?;
    command.stderr(log.try_clone()?);
    let result = match telemetry {
        Some(tape) => super::telemetry::execute(command, tape, outputs),
        None => super::outputs::execute(command, outputs).map(|status| (status, None)),
    };
    log.rewind()?;
    let mut units = Vec::new();
    let mut summary = None;
    let mut build_differs = false;
    let mut stderr = hirsel_guard::output::stderr().lock();
    for line in io::BufReader::new(log).split(b'\n') {
        let line = line?;
        stderr.write_all(&line)?;
        stderr.write_all(b"\n")?;
        build_differs |= line == b"replay: build differs";
        let text = String::from_utf8_lossy(&line);
        if let Some(parsed) = parse_summary(&text) {
            summary = Some(parsed);
        } else if let Some(value) = verdict(&text) {
            units.push(value);
        }
    }
    let (status, telemetry) = result?;
    let skipped = summary
        .filter(|s| s.opaque > 0 || s.pruned > 0)
        .and_then(|_| tape.or(telemetry.as_ref().map(|_| Path::new(""))))
        .filter(|p| !p.as_os_str().is_empty())
        .and_then(|p| super::skipped_units(p).ok());
    env.result_mut()["guest"] = json!({"exit":status.code(),"signal":status.signal()});
    if require_same_build && build_differs {
        env.result_mut()["verdict"] = json!({"kind":"Refused","reason":"build"});
        env.fail(Failure::input("build", "replay build differs from tape"));
        env.set_outcome("Refused", Effect::None);
    } else if status.success() {
        env.set_outcome("Sealed", Effect::None);
        env.result_mut()["verdict"] = match summary {
            Some(s) if s.opaque > 0 || s.pruned > 0 => json!({
                "kind": "Sealed",
                "sealed": s.sealed,
                "total": s.total,
                "opaque": s.opaque,
                "pruned": s.pruned,
            }),
            _ => json!({"kind":"Sealed"}),
        };
        if let Some((opaque_units, pruned_units)) = skipped {
            if !opaque_units.is_empty() {
                env.result_mut()["opaque_units"] = json!(opaque_units);
            }
            if !pruned_units.is_empty() {
                env.result_mut()["pruned_units"] = json!(pruned_units);
            }
        }
        if require_same_build {
            env.result_mut()["build"] = json!("Same");
        }
        if let Some(telemetry) = telemetry {
            env.result_mut()["telemetry"] = json!(telemetry);
        }
    } else if let Some(first) = units.first() {
        let code = status.code().unwrap_or(1);
        let kind = first["kind"].as_str().unwrap_or("Refused").to_owned();
        env.result_mut()["verdict"] = first.clone();
        env.result_mut()["units"] = json!(units);
        if let Some(s) = summary.filter(|s| s.opaque > 0 || s.pruned > 0) {
            env.result_mut()["summary"] = json!({
                "sealed": s.sealed,
                "total": s.total,
                "opaque": s.opaque,
                "pruned": s.pruned,
            });
            if let Some((opaque_units, pruned_units)) = skipped {
                if !opaque_units.is_empty() {
                    env.result_mut()["opaque_units"] = json!(opaque_units);
                }
                if !pruned_units.is_empty() {
                    env.result_mut()["pruned_units"] = json!(pruned_units);
                }
            }
        }
        env.fail(
            Failure::new(
                RefusalCode::ReplayRefused,
                ExitClass::from_exit(code),
                format!("replay ended with verdict {kind}"),
                hirsel_cli_output::RetryPolicy::None,
                None,
            )
            .with_exit(code),
        );
        env.set_outcome(kind, Effect::None);
    } else {
        env.fail(Failure::negative(
            RefusalCode::ExecutionFailed,
            "the replay process ended without a verdict",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_summary_decodes_opaque_and_pruned() {
        assert_eq!(
            parse_summary("replay: sealed: 2 of 3 units; opaque: 1"),
            Some(Summary {
                sealed: 2,
                total: 3,
                opaque: 1,
                pruned: 0,
            })
        );
        assert_eq!(
            parse_summary("replay: sealed: 3 of 17 units; opaque: 0; pruned: 14"),
            Some(Summary {
                sealed: 3,
                total: 17,
                opaque: 0,
                pruned: 14,
            })
        );
        assert_eq!(verdict("replay: sealed: 2 of 3 units; opaque: 1"), None);
    }
}
