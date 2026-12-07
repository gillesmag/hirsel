use crate::{
    Code, Failure, Result,
    host::HOST,
    selection::{Request, Resolution, Source, Winner},
};
use hirsel_envelope::{
    ContractMode, Diagnostic, DiagnosticKind, Effect, Envelope, ExitClass, Outcome, Refusal,
    RefusalCode, RetryPolicy,
};
use serde_json::{Value, json};
use std::{os::fd::OwnedFd, path::Path};

pub(super) fn emit_ok(
    command: &'static str,
    contract: ContractMode,
    outcome: Outcome,
    result: Value,
) -> i32 {
    let mut envelope = Envelope::ok(command, contract, Some(result));
    envelope.target = Some(json!(HOST));
    envelope.outcome = outcome;
    hirsel_cli_args::render::emit_json(&mut envelope)
}

pub(super) fn emit_upgrade_available(
    contract: ContractMode,
    result: Value,
    message: String,
) -> i32 {
    let mut envelope = Envelope::ok("upgrade", contract, Some(result));
    envelope.target = Some(json!(HOST));
    let refusal = Refusal::new(
        RefusalCode::UpgradeAvailable,
        ExitClass::Negative,
        message.clone(),
        RetryPolicy::None,
        None,
    );
    let diag = Diagnostic::error(
        DiagnosticKind::Refusal,
        RefusalCode::UpgradeAvailable,
        message,
    );
    envelope.fail(refusal, vec![diag]);
    envelope.outcome = Outcome::new("Observed", Effect::None);
    hirsel_cli_args::render::emit_json(&mut envelope)
}

pub(super) fn show(
    home: &Path,
    state: Option<&OwnedFd>,
    winner: &Winner,
    selected: Result<Resolution>,
    machine: bool,
) -> Result<()> {
    let mut result = json!({"tag":null,"commit":null,"record_sha256":null,"archive_sha256":null,"root":null,"installed":false,
        "host":HOST,"launcher_version":env!("CARGO_PKG_VERSION")});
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
        emit_ok(
            "toolchain show",
            ContractMode::Read,
            Outcome::observed(),
            result,
        );
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).expect("toolchain facts serialize")
        );
    }
    Ok(())
}

pub(super) fn failure(command: &str, contract: ContractMode, error: &Failure) -> i32 {
    let mut envelope: Envelope<Value> = Envelope::ok(command.to_owned(), contract, None);
    envelope.outcome = Outcome::new("Observed", error.effect.envelope_effect());
    if error.code != Code::InvalidInput {
        envelope.target = Some(json!(HOST));
    }
    let (refusal, diagnostics, next) = error.to_envelope_parts();
    envelope.fail(refusal, diagnostics);
    envelope.next = next;
    hirsel_cli_args::render::emit_json(&mut envelope)
}
