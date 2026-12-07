//! Canonical v2 `Envelope<Value>` contract for `publish` and `registry *` commands (`D5 S2` / `G-99`).

use hirsel_envelope::{
    ContractMode, Diagnostic, DiagnosticKind, DiagnosticSeverity, Effect, Envelope, ExitClass,
    Outcome as EnvelopeOutcome, Refusal as EnvelopeRefusal, RefusalCode, RetryPolicy,
};
use serde_json::{Map, Value};
use std::fmt;

/// Result of a registry command before rendering as human lines or a v2 JSON envelope.
pub(crate) type Result<T> = std::result::Result<T, Refusal>;

/// Successful outcome of a registry command.
pub(crate) struct Outcome {
    pub(crate) result: Value,
    pub(crate) warnings: Vec<Diagnostic>,
    pub(crate) human: Vec<String>,
    pub(crate) dry_run: bool,
    pub(crate) unchanged: bool,
}

impl Outcome {
    pub(crate) fn new(result: Value, warnings: Vec<Diagnostic>, human: Vec<String>) -> Self {
        Self {
            result,
            warnings,
            human,
            dry_run: false,
            unchanged: false,
        }
    }

    pub(crate) fn dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    pub(crate) fn unchanged(mut self, unchanged: bool) -> Self {
        self.unchanged = unchanged;
        self
    }
}

/// Structured registry refusal mapped directly onto `Base::Registry` (`0..=7`) and `RefusalCode`.
#[derive(Debug)]
pub(crate) struct Refusal {
    exit: ExitClass,
    code: RefusalCode,
    message: String,
    retry: RetryPolicy,
    effect: Effect,
    fields: Map<String, Value>,
    diagnostics: Vec<Diagnostic>,
}

impl Refusal {
    pub(crate) fn new(exit: ExitClass, code: RefusalCode, message: impl fmt::Display) -> Self {
        Self {
            exit,
            code,
            message: message.to_string(),
            retry: RetryPolicy::None,
            effect: Effect::None,
            fields: Map::new(),
            diagnostics: Vec::new(),
        }
    }

    pub(crate) fn usage(message: impl fmt::Display) -> Self {
        Self::new(ExitClass::Invalid, RefusalCode::InvalidInput, message)
    }

    pub(crate) fn internal(message: impl fmt::Display) -> Self {
        Self::new(ExitClass::Negative, RefusalCode::Internal, message)
    }

    pub(crate) fn trust(message: impl fmt::Display) -> Self {
        Self::new(ExitClass::Trust, RefusalCode::RegistryTrust, message)
    }

    pub(crate) fn refused(code: RefusalCode, message: impl fmt::Display) -> Self {
        Self::new(ExitClass::Refused, code, message)
    }

    pub(crate) fn retry(code: RefusalCode, message: impl fmt::Display, after_seconds: u64) -> Self {
        let mut r = Self::new(ExitClass::Transient, code, message);
        r.retry = RetryPolicy::After { after_seconds };
        r.effect = Effect::Possible;
        r
    }

    pub(crate) fn with_diagnostics(mut self, diagnostics: Vec<Diagnostic>) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    pub(crate) fn field(mut self, key: &'static str, value: Value) -> Self {
        self.fields.insert(key.into(), value);
        self
    }

    pub(crate) fn code(&self) -> RefusalCode {
        self.code
    }

    #[cfg(test)]
    pub(crate) fn exit_class(&self) -> ExitClass {
        self.exit
    }

    #[cfg(test)]
    pub(crate) fn retry_after(&self) -> Option<u64> {
        match self.retry {
            RetryPolicy::After { after_seconds } => Some(after_seconds),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn fields(&self) -> &Map<String, Value> {
        &self.fields
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

pub(crate) fn warning(code: RefusalCode, message: impl Into<String>) -> Diagnostic {
    Diagnostic::warning(DiagnosticKind::Authority, code, message)
}

pub(crate) fn warning_recovery_on_disk() -> Diagnostic {
    warning(
        RefusalCode::RegistryRecoveryOnDisk,
        "a recovery code file is still present on disk; move it offline",
    )
}

pub(crate) fn warning_login_key_proof() -> Diagnostic {
    warning(
        RefusalCode::RegistryLoginKeyProof,
        "scope enrollment was verified using a forge login key rather than a dedicated signing key",
    )
}

pub(crate) fn warning_classical_owner() -> Diagnostic {
    warning(
        RefusalCode::RegistryClassicalOwner,
        "an owner grant uses a classical key rather than ml-dsa-65",
    )
}

pub(crate) fn dedup_warnings(warnings: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let mut seen = std::collections::BTreeSet::new();
    warnings
        .into_iter()
        .filter(|diag| seen.insert(diag.code.as_str()))
        .collect()
}

/// Refuse an operation that leaves one owner or revokes its own signer unless `--yes` was passed.
pub(crate) fn confirm(yes: bool, owners: usize, revokes_self: bool) -> Result<()> {
    if !yes && (owners == 1 || revokes_self) {
        let message = if revokes_self {
            "this change revokes the signing owner; re-run with --yes to confirm"
        } else {
            "this change leaves the scope with one owner; re-run with --yes to confirm"
        };
        return Err(Refusal::new(
            ExitClass::NeedsFlag,
            RefusalCode::NeedsYes,
            message,
        ));
    }
    Ok(())
}

/// Seconds to wait from a `Retry-After` delta header, defaulting to 1s.
pub(crate) fn retry_after(header: Option<&str>) -> u64 {
    header
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .unwrap_or(1)
}

/// Emit one registry command's outcome either as a canonical v2 `Envelope<Value>` or human text.
pub(crate) fn render(
    command: &str,
    base_contract: ContractMode,
    dry_run: bool,
    machine: bool,
    outcome: Result<Outcome>,
) -> i32 {
    let contract = if dry_run && base_contract == ContractMode::Submit {
        ContractMode::Plan
    } else {
        base_contract
    };
    match outcome {
        Ok(out) => {
            if machine {
                let effective_contract = if out.dry_run && base_contract == ContractMode::Submit {
                    ContractMode::Plan
                } else {
                    contract
                };
                let mut env =
                    Envelope::ok(command.to_owned(), effective_contract, Some(out.result));
                let (kind, effect) = if effective_contract == ContractMode::Plan {
                    ("Planned", Effect::None)
                } else if out.unchanged {
                    ("Unchanged", Effect::None)
                } else if effective_contract == ContractMode::Read {
                    ("Observed", Effect::None)
                } else {
                    ("Committed", Effect::Committed)
                };
                env.outcome = EnvelopeOutcome::new(kind, effect);
                env.diagnostics = dedup_warnings(out.warnings);
                return hirsel_cli_args::render::emit_json(&mut env);
            }
            for line in out.human {
                println!("{line}");
            }
            0
        }
        Err(refusal) => {
            if machine {
                let mut env: Envelope<Value> = Envelope::ok(command.to_owned(), contract, None);
                if !refusal.fields.is_empty() {
                    env.result = Some(Value::Object(refusal.fields));
                }
                let r = EnvelopeRefusal::new(
                    refusal.code,
                    refusal.exit,
                    refusal.message,
                    refusal.retry,
                    None,
                );
                let mut diagnostics = refusal.diagnostics;
                if !diagnostics
                    .iter()
                    .any(|diag| diag.severity == DiagnosticSeverity::Error)
                {
                    diagnostics.insert(0, Diagnostic::from_refusal(&r));
                }
                env.fail(r, diagnostics);
                env.outcome.effect = if dry_run {
                    Effect::None
                } else {
                    refusal.effect
                };
                return hirsel_cli_args::render::emit_json(&mut env);
            }
            eprintln!("{}: {}", refusal.code.as_str(), refusal.message);
            for (key, value) in &refusal.fields {
                eprintln!("{key}: {value}");
            }
            refusal.exit.code()
        }
    }
}
