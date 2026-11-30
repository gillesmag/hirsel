use crate::{
    Code, Failure, Result,
    host::HOST,
    selection::{Request, Resolution, Source, Winner},
};
use serde_json::{Value, json};
use std::{os::fd::OwnedFd, path::Path};

pub(super) fn finite(
    command: &str,
    contract: &str,
    exit: i32,
    outcome: &str,
    effect: &str,
    result: Value,
    failure: Option<&Failure>,
) -> Value {
    json!({"v": 1, "command":command, "contract":contract, "exit":exit, "target":HOST, "operation":null,
        "outcome":{"kind":outcome, "effect":effect}, "result": result,
        "error":failure.map(|f| {
            let mut value = json!({"code":f.code.name(), "detail":f.detail, "retry":if exit == 75 {"read"} else {"none"}});
            if let Some(field) = f.field { value["field"] = field.into(); }
            value
        }), "next": failure.map_or(&[][..], |f| f.next.as_slice())})
}

pub(super) fn show(
    home: &Path,
    state: Option<&OwnedFd>,
    winner: &Winner,
    selected: Result<Resolution>,
    machine: bool,
) -> Result<()> {
    let mut result = json!({"tag":null,"commit":null,"record_sha256":null,"archive_sha256":null,"root":null,"installed":false,
        "host":HOST,"launcher_version":option_env!("HIRSEL_RELEASE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))});
    let (source, path) = match &winner.source {
        Source::Argument => ("argument", None),
        Source::Environment => ("environment", None),
        Source::Default => ("default", None),
        Source::Override(path) => ("override", Some(path)),
        Source::Project(path) => ("project", Some(path)),
    };
    result["source"] = source.into();
    result["source_path"] = json!(path.and_then(|p| p.to_str()));
    let requested = match &winner.request {
        Request::Local { path, .. } => crate::display_path(path),
        Request::Published(s) => s.to_string(),
        Request::Record(d) => format!("record:{d}"),
        Request::Pinned(pin) => {
            result["tag"] = json!(pin.release);
            result["record_sha256"] = json!(pin.record);
            pin.request.to_string()
        }
    };
    result["request"] = requested.into();
    result["kind"] = "release".into();
    match selected {
        Ok(Resolution::Release(r)) => {
            result["installed"] = super::generations::lease(home, state, &r)?.is_some().into();
            result["tag"] = json!(r.tag);
            result["commit"] = r.commit.into();
            result["record_sha256"] = json!(r.record);
            result["archive_sha256"] = json!(r.archive);
            result["root"] = json!(r.root.to_str());
        }
        Ok(Resolution::Local(l)) => {
            result["kind"] = "local".into();
            result["installed"] = true.into();
            result["root"] = json!(l.product.as_deref().and_then(Path::to_str));
            result["executable"] = json!(l.executable.to_str());
            result["commit"] = json!(l.commit);
        }
        Err(error) if error.code == Code::ReleaseMissing => (),
        Err(error) => return Err(error),
    }
    if machine {
        println!(
            "{}",
            finite(
                "toolchain show",
                "read",
                0,
                "Observed",
                "none",
                result,
                None
            )
        );
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).expect("toolchain facts serialize")
        );
    }
    Ok(())
}

pub(super) fn failure(command: &str, contract: &str, error: &Failure) -> i32 {
    let exit = error.code.exit();
    let outcome = match exit {
        2 => "Invalid",
        75 => "Blocked",
        _ => "Refused",
    };
    let mut envelope = finite(
        command,
        contract,
        exit,
        outcome,
        error.effect.name(),
        Value::Null,
        Some(error),
    );
    if error.code == Code::InvalidInput {
        envelope["target"] = Value::Null;
    }
    println!("{envelope}");
    exit
}
