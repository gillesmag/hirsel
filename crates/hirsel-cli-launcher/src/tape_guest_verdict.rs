//! Decode the recording runtime's verdict lines in their specified unit order.
use hirsel_cli_args::ReplayExport;
use hirsel_cli_output::{Envelope, Failure};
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

pub fn execute(
    command: &mut Command,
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
    let (status, telemetry) = result?;
    env.result_mut()["guest"] = json!({"exit":status.code(),"signal":status.signal()});
    if require_same_build && build_differs {
        env.result_mut()["verdict"] = json!({"kind":"Refused","reason":"build"});
        env.fail(Failure::input("build", "replay build differs from tape"));
        env.set_outcome("Refused", Effect::None);
    } else if status.success() {
        env.set_outcome("Sealed", Effect::None);
        env.result_mut()["verdict"] = json!({"kind":"Sealed"});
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
