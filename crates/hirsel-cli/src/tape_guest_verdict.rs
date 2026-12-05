//! Decode the recording runtime's verdict lines in their specified unit order.
use crate::operator_cli::finite::{Envelope, Failure};
use serde_json::{Value, json};
use std::io::{self, BufRead, Seek, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;

fn verdict(line: &str) -> Option<Value> {
    let detail = line.strip_prefix("replay: ")?;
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

pub(crate) fn execute(
    command: &mut Command,
    outputs: Option<&Path>,
    telemetry: Option<&Path>,
    require_same_build: bool,
    env: &mut Envelope<'_>,
) -> io::Result<()> {
    let mut log = tempfile::tempfile()?;
    command.stderr(log.try_clone()?);
    let (status, telemetry) = match telemetry {
        Some(tape) => super::telemetry::execute(command, tape, outputs)?,
        None => (super::outputs::execute(command, outputs)?, None),
    };
    env.result["guest"] = json!({"exit":status.code(),"signal":status.signal()});
    log.rewind()?;
    let mut units = Vec::new();
    let mut build_differs = false;
    let mut stderr = hirsel_guard::output::stderr().lock();
    for line in io::BufReader::new(log).split(b'\n') {
        let line = line?;
        stderr.write_all(&line)?;
        stderr.write_all(b"\n")?;
        build_differs |= line == b"replay: build differs";
        if let Some(value) = verdict(&String::from_utf8_lossy(&line)) {
            units.push(value);
        }
    }
    if require_same_build && build_differs {
        env.exit = 2;
        env.outcome = json!({"kind":"Refused","effect":"none"});
        env.result["verdict"] = json!({"kind":"Refused","reason":"build"});
    } else if status.success() {
        env.outcome = json!({"kind":"Sealed","effect":"none"});
        env.result["verdict"] = json!({"kind":"Sealed"});
        if require_same_build {
            env.result["build"] = json!("Same");
        }
        if let Some(telemetry) = telemetry {
            env.result["telemetry"] = json!(telemetry);
        }
    } else {
        if let Some(first) = units.first() {
            env.exit = status.code().unwrap_or(1);
            env.outcome = json!({"kind":first["kind"],"effect":"none"});
            env.result["verdict"] = first.clone();
            env.result["units"] = json!(units);
        } else {
            env.fail(Failure::negative(
                "ExecutionFailed",
                "the replay process ended without a verdict",
            ));
        }
    }
    Ok(())
}
