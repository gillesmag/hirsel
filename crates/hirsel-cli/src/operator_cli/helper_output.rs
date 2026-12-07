//! An installed helper's stdout is a private payload, not a second public reply.
use super::finite::{ContractMode, Effect, Envelope, ExitClass, Failure, RefusalCode, RetryPolicy};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read as _, Seek as _},
    process::Command,
};

pub(crate) fn envelope(name: &'static str) -> Envelope {
    let mut env = Envelope::read(name);
    env.contract = hirsel_cli_args::default_contract(name);
    env
}

pub(super) fn refusal(exit: i32, detail: &str) -> Failure {
    let class = ExitClass::from_exit(exit);
    let code = match class {
        ExitClass::Invalid => RefusalCode::InvalidInput,
        ExitClass::Blocked => RefusalCode::Unavailable,
        ExitClass::Interrupted => RefusalCode::Interrupted,
        _ if detail.trim_end().ends_with("NoWindow") => RefusalCode::NoWindow,
        _ if detail.trim_end().ends_with("NoArchive") => RefusalCode::NoArchive,
        _ => RefusalCode::GuestFailed,
    };
    let retry = if class == ExitClass::Blocked {
        RetryPolicy::Read
    } else {
        RetryPolicy::None
    };
    Failure::new(code, class, detail, retry, None).with_exit(exit)
}

pub(crate) fn capture(
    name: &'static str,
    contract: ContractMode,
    mut command: Command,
    image: &std::path::Path,
) -> Result<i32, Box<dyn std::error::Error>> {
    let mut out = tempfile::tempfile()?;
    let mut err = tempfile::tempfile()?;
    command.stdout(out.try_clone()?).stderr(err.try_clone()?);
    let status = hirsel_launch::execute(&mut command, image)?;
    let exit = hirsel_launch::guest_exit(status);
    let mut env = envelope(name);
    env.contract = contract;
    if exit == 0 {
        env.set_result(document(&mut out)?);
    } else {
        let detail = message(&mut err, &hirsel_launch::outcome_text(status))?;
        env.fail(refusal(exit, &detail));
        // A helper may publish an accepted operation receipt before its wait fails.
        if out.metadata()?.len() != 0
            && let Ok(receipt) = document(&mut out)
        {
            env.set_result(receipt);
        }
    }
    Ok(env.render(true))
}

pub(super) fn document(file: &mut File) -> Result<Value, Failure> {
    file.rewind().map_err(Failure::io)?;
    serde_json::from_reader(BufReader::new(file))
        .map_err(|error| Failure::damaged(format!("invalid helper JSON: {error}")))
}

pub(super) fn store_page(name: &'static str, file: &mut File) -> Result<i32, Failure> {
    file.rewind().map_err(Failure::io)?;
    let mut result = json!({});
    let mut entries = Vec::new();
    for line in BufReader::new(file).lines() {
        let value: Value = serde_json::from_str(&line.map_err(Failure::io)?)
            .map_err(|error| Failure::damaged(format!("invalid Store helper JSON: {error}")))?;
        if let Some(next) = value.get("next") {
            result["next"] = next.clone();
        } else if let Some(plan) = value.get("plan") {
            result["plan"] = plan.clone();
        } else {
            entries.push(value);
        }
    }
    result[if name == "store rows" {
        "rows"
    } else {
        "changes"
    }] = json!(entries);
    let mut env = envelope(name);
    env.set_result(result);
    Ok(env.render(true))
}

pub(super) fn exported(result: Value) -> i32 {
    let mut env = envelope("store export");
    env.set_outcome("Exported", Effect::Committed);
    env.set_result(result);
    env.render(true)
}

pub(super) fn message(file: &mut File, fallback: &str) -> io::Result<String> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(16 * 1024).read_to_end(&mut bytes)?;
    let detail = String::from_utf8_lossy(&bytes);
    let detail = detail.trim();
    Ok(if detail.is_empty() { fallback } else { detail }.to_owned())
}

pub(super) fn store_exit(exit: i32, err: &mut File) -> Result<(), Box<dyn std::error::Error>> {
    if exit == 0 {
        return Ok(());
    }
    let detail = message(err, &format!("Store helper exited {exit}"))?;
    Err(Box::new(refusal(exit, &detail)))
}
