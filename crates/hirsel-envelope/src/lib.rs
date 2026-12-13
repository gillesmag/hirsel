//! Canonical CLI v2 envelope, structured diagnostics, refusal codes, and NDJSON stream records.
//!
//! `hirsel-envelope` is a `Class::Data` crate with only `serde` and `serde_json` dependencies,
//! shared by `hirsel-cli-args`, `hirsel-distribution`, `hirsel-core-diag`, `hirsel-core-driver`,
//! `hirsel-test-runner`, `hirsel-prof`, `hirsel-data`, `hirsel-cli`, and `hirsel-cli-bin`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;

mod code;
mod diagnostic;
pub mod payload;
pub mod schema;

pub use code::RefusalCode;
pub use diagnostic::{
    Applicability, AvailableMember, BudgetAmount, Call, CauseLink, CauseLinkKind, Comparison,
    ComparisonKind, ComparisonOrigin, ComparisonPath, ComparisonSide, Diagnostic, DiagnosticKind,
    DiagnosticSeverity, Edit, ExplainRef, Fix, Introduced, OriginKind, RepairFact, SecondaryRole,
    SecondarySpan, SiteRef, SourceSite, Span, Verified,
};

/// Canonical JSON envelope schema version (`G-99`: `v: 2`, no v1 reader).
pub const SCHEMA_VERSION: u8 = 2;

/// Closed exit classification shared by every CLI command and `hirsel-cli-args::exits`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitClass {
    /// 0: The request completed.
    Ok,
    /// 1: A definitive negative result (check/test/build refusal, registry internal).
    Negative,
    /// 2: Invalid or stale input, usage error, or audit failure.
    Invalid,
    /// 3: Registry refusal, or `data check` incomplete.
    Refused,
    /// 4: Explicit consent flag required (`--allow`, `--yes`, `deploy.trusted`), or `data check` unresolved root.
    NeedsFlag,
    /// 5: Retryable registry/network error, or `data check` unavailable schema.
    Transient,
    /// 6: Signature, checkpoint, or quorum verification failure.
    Trust,
    /// 7: Registry request awaiting external proof.
    Pending,
    /// 65: Archive verification failure (`vendor import`).
    Rejected,
    /// 66: Named input file does not exist.
    Missing,
    /// 74: Installation has no platform host for the launcher to start.
    NoPlatformHost,
    /// 75: Busy/unreachable host, held store, cursor gap, decision required, or unavailable toolchain.
    Blocked,
    /// 104: Package or executable is not a Place.
    NotAPlace,
    /// 130: Caller interrupted the request.
    Interrupted,
    /// Forwarded guest or helper non-zero exit code (`1..=255`).
    Forwarded,
}

impl ExitClass {
    /// Canonical process exit status for this exit class (`Forwarded` defaults to `1`).
    pub const fn code(self) -> i32 {
        match self {
            Self::Ok => 0,
            Self::Negative | Self::Forwarded => 1,
            Self::Invalid => 2,
            Self::Refused => 3,
            Self::NeedsFlag => 4,
            Self::Transient => 5,
            Self::Trust => 6,
            Self::Pending => 7,
            Self::Rejected => 65,
            Self::Missing => 66,
            Self::NoPlatformHost => 74,
            Self::Blocked => 75,
            Self::NotAPlace => 104,
            Self::Interrupted => 130,
        }
    }

    /// Map a raw process exit status to its canonical [`ExitClass`].
    pub const fn from_exit(exit: i32) -> Self {
        match exit {
            0 => Self::Ok,
            1 => Self::Negative,
            2 => Self::Invalid,
            3 => Self::Refused,
            4 => Self::NeedsFlag,
            5 => Self::Transient,
            6 => Self::Trust,
            7 => Self::Pending,
            65 => Self::Rejected,
            66 => Self::Missing,
            74 => Self::NoPlatformHost,
            75 => Self::Blocked,
            104 => Self::NotAPlace,
            130 => Self::Interrupted,
            _ => Self::Forwarded,
        }
    }

    /// Human-readable default outcome kind for a refusal in this exit class.
    pub const fn refusal_outcome_kind(self) -> &'static str {
        match self {
            Self::Ok => "Observed",
            Self::Blocked => "Blocked",
            Self::Invalid | Self::Missing => "Invalid",
            Self::NeedsFlag => "NeedsFlag",
            _ => "Refused",
        }
    }
}

/// Command execution contract mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractMode {
    Read,
    Plan,
    Submit,
    Execute,
    Wait,
}

impl ContractMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Plan => "plan",
            Self::Submit => "submit",
            Self::Execute => "execute",
            Self::Wait => "wait",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read" => Some(Self::Read),
            "plan" => Some(Self::Plan),
            "submit" => Some(Self::Submit),
            "execute" => Some(Self::Execute),
            "wait" => Some(Self::Wait),
            _ => None,
        }
    }
}

/// Side-effect classification of an invocation's outcome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    #[default]
    None,
    Possible,
    Partial,
    Committed,
    Retired,
    Retiring,
    AwaitingStore,
}

impl Effect {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Possible => "possible",
            Self::Partial => "partial",
            Self::Committed => "committed",
            Self::Retired => "retired",
            Self::Retiring => "retiring",
            Self::AwaitingStore => "awaiting_store",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "possible" | "unknown" => Some(Self::Possible),
            "partial" => Some(Self::Partial),
            "committed" => Some(Self::Committed),
            "retired" => Some(Self::Retired),
            "retiring" => Some(Self::Retiring),
            "awaiting_store" => Some(Self::AwaitingStore),
            _ => None,
        }
    }
}

/// High-level outcome summary of a command invocation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub kind: String,
    pub effect: Effect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

impl Outcome {
    pub fn new(kind: impl Into<String>, effect: Effect) -> Self {
        Self {
            kind: kind.into(),
            effect,
            phase: None,
        }
    }

    pub fn observed() -> Self {
        Self::new("Observed", Effect::None)
    }

    pub fn with_phase(mut self, phase: impl Into<String>) -> Self {
        self.phase = Some(phase.into());
        self
    }
}

/// The single finite JSON envelope emitted by every `--json` command (`v: 2`, `G-99`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope<R = Value> {
    pub v: u8,
    pub command: Cow<'static, str>,
    pub contract: ContractMode,
    pub exit: i32,
    pub exit_class: ExitClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<Value>,
    pub outcome: Outcome,
    /// Per-command typed success payload (or partial evidence on refusal). `None` when none produced.
    pub result: Option<R>,
    /// Top-level diagnostics (`G-99`): `[]` on clean exit 0; may carry warnings/notes on exit 0;
    /// holds `>= 1` `DiagnosticSeverity::Error` item on every non-zero exit.
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
    /// `None` on exit 0; `Some(Refusal)` on every non-zero refusal. Never duplicates `diagnostics`.
    pub error: Option<Refusal>,
    /// Deduplicated executable follow-up actions.
    #[serde(default)]
    pub next: Vec<NextAction>,
}

impl<R> Envelope<R> {
    /// Create a clean exit-0 envelope with the given command and contract mode.
    pub fn ok(
        command: impl Into<Cow<'static, str>>,
        contract: ContractMode,
        result: Option<R>,
    ) -> Self {
        Self {
            v: SCHEMA_VERSION,
            command: command.into(),
            contract,
            exit: 0,
            exit_class: ExitClass::Ok,
            target: None,
            operation: None,
            outcome: Outcome::observed(),
            result,
            diagnostics: Vec::new(),
            error: None,
            next: Vec::new(),
        }
    }

    /// Create a clean `read` envelope with `result: None`.
    pub fn read(command: impl Into<Cow<'static, str>>) -> Self {
        Self::ok(command, ContractMode::Read, None)
    }

    /// Record a refusal and its diagnostics on this envelope, preserving the existing `outcome.effect`.
    pub fn fail(&mut self, refusal: Refusal, diagnostics: Vec<Diagnostic>) {
        self.fail_with_exit(refusal.exit_class.code(), refusal, diagnostics);
    }

    /// Record a refusal with an explicit exit status (e.g. forwarded guest exit codes).
    pub fn fail_with_exit(
        &mut self,
        exit: i32,
        refusal: Refusal,
        mut diagnostics: Vec<Diagnostic>,
    ) {
        debug_assert!(exit != 0, "fail_with_exit called with exit 0");
        if !diagnostics
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Error)
        {
            diagnostics.insert(0, Diagnostic::from_refusal(&refusal));
        }
        self.exit = exit;
        self.exit_class = refusal.exit_class;
        self.outcome = Outcome::new(
            refusal.exit_class.refusal_outcome_kind(),
            self.outcome.effect,
        );
        self.diagnostics.extend(diagnostics);
        self.error = Some(refusal);
    }

    /// Record a simple single-diagnostic refusal.
    pub fn fail_simple(
        &mut self,
        code: RefusalCode,
        exit_class: ExitClass,
        kind: DiagnosticKind,
        message: impl Into<String>,
        retry: RetryPolicy,
        field: Option<String>,
    ) {
        let message = message.into();
        let refusal = Refusal {
            code,
            exit_class,
            message: message.clone(),
            retry,
            field: field.clone(),
        };
        let mut diag = Diagnostic::error(kind, code, message);
        diag.field = field;
        self.fail(refusal, vec![diag]);
    }

    /// Ensure that if `self.exit != 0`, `self.error` and an error diagnostic are populated,
    /// and if `self.exit == 0`, `self.exit_class == ExitClass::Ok` and `self.error.is_none()`.
    pub fn normalize(&mut self) {
        self.v = SCHEMA_VERSION;
        if self.exit == 0 {
            self.exit_class = ExitClass::Ok;
            self.error = None;
            return;
        }
        if self.exit_class == ExitClass::Ok {
            self.exit_class = ExitClass::from_exit(self.exit);
        }
        let refusal = self.error.get_or_insert_with(|| {
            let code = match self.exit_class {
                ExitClass::Invalid | ExitClass::Missing => RefusalCode::InvalidInput,
                ExitClass::Blocked => RefusalCode::Unavailable,
                ExitClass::NeedsFlag => RefusalCode::NeedsFlag,
                ExitClass::Forwarded => RefusalCode::GuestFailed,
                _ => RefusalCode::Failed,
            };
            let message = if self.outcome.kind.is_empty() {
                format!("{} failed (exit {})", self.command, self.exit)
            } else {
                format!(
                    "{}: {} (exit {})",
                    self.command, self.outcome.kind, self.exit
                )
            };
            Refusal {
                code,
                exit_class: self.exit_class,
                message,
                retry: if self.exit_class == ExitClass::Blocked {
                    RetryPolicy::Read
                } else {
                    RetryPolicy::None
                },
                field: None,
            }
        });
        if refusal.exit_class == ExitClass::Ok {
            refusal.exit_class = self.exit_class;
        }
        if !self
            .diagnostics
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Error)
        {
            self.diagnostics
                .insert(0, Diagnostic::from_refusal(refusal));
        }
    }
}

/// Command-level refusal summary inside `Envelope.error` (`G-99`: never duplicates `diagnostics`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub code: RefusalCode,
    pub exit_class: ExitClass,
    pub message: String,
    pub retry: RetryPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

impl Refusal {
    pub fn new(
        code: RefusalCode,
        exit_class: ExitClass,
        message: impl Into<String>,
        retry: RetryPolicy,
        field: Option<String>,
    ) -> Self {
        Self {
            code,
            exit_class,
            message: message.into(),
            retry,
            field,
        }
    }

    /// Build a redacted refusal (no private host detail), used by remote `logs --json`.
    pub fn redacted(
        code: RefusalCode,
        exit_class: ExitClass,
        generic_message: impl Into<String>,
        retry: RetryPolicy,
    ) -> Self {
        Self {
            code,
            exit_class,
            message: generic_message.into(),
            retry,
            field: None,
        }
    }
}

/// Self-contained refusal payload for NDJSON `StreamRecord { kind: "refusal" }` (`G-99`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamRefusal {
    pub code: RefusalCode,
    pub exit_class: ExitClass,
    pub message: String,
    pub retry: RetryPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Always non-empty with at least one `DiagnosticSeverity::Error` item.
    pub diagnostics: Vec<Diagnostic>,
}

impl StreamRefusal {
    pub fn from_parts(refusal: Refusal, mut diagnostics: Vec<Diagnostic>) -> Self {
        if !diagnostics
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Error)
        {
            diagnostics.insert(0, Diagnostic::from_refusal(&refusal));
        }
        Self {
            code: refusal.code,
            exit_class: refusal.exit_class,
            message: refusal.message,
            retry: refusal.retry,
            field: refusal.field,
            diagnostics,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RetryPolicy {
    None,
    Read,
    After { after_seconds: u64 },
}

/// Executable follow-up action (`D6`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NextAction {
    Argv {
        argv: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    Fix {
        argv: Vec<String>,
        applicability: Applicability,
    },
    Explain {
        rule: String,
        argv: Vec<String>,
    },
    /// A source edit that repairs the refusal: a manifest ceiling or grant list. Its
    /// applicability says whether a tool may apply it unasked; a following `argv` reruns.
    Edit {
        fix: Fix,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    OpDecide {
        operation: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan_digest: Option<String>,
        argv: Vec<String>,
    },
}

/// NDJSON stream record kind (`dev --json`, `logs --json`, `dev trace --json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    Snapshot,
    Event,
    Gap,
    Refusal,
    End,
}

/// One newline-delimited JSON record emitted by streaming commands (`v: 2`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamRecord {
    pub v: u8,
    pub kind: StreamKind,
    pub subject: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
    pub payload: Value,
}

impl StreamRecord {
    pub fn new(kind: StreamKind, subject: Value, payload: Value) -> Self {
        Self {
            v: SCHEMA_VERSION,
            kind,
            subject,
            operation: None,
            cursor: None,
            observed_at: None,
            payload,
        }
    }

    pub fn refusal(subject: Value, refusal: StreamRefusal) -> Self {
        Self::new(
            StreamKind::Refusal,
            subject,
            serde_json::to_value(refusal).expect("StreamRefusal serializes"),
        )
    }

    /// Finish a stream, reporting a terminal refusal before its envelope when needed.
    pub fn terminal<R: Serialize>(
        subject: Value,
        envelope: &mut Envelope<R>,
    ) -> impl Iterator<Item = Self> + use<R> {
        envelope.normalize();
        let refusal = envelope.error.clone().map(|error| {
            Self::refusal(
                subject.clone(),
                StreamRefusal::from_parts(error, envelope.diagnostics.clone()),
            )
        });
        refusal.into_iter().chain([Self::end(subject, envelope)])
    }

    pub fn end<R: Serialize>(subject: Value, envelope: &Envelope<R>) -> Self {
        Self::new(
            StreamKind::End,
            subject,
            serde_json::to_value(envelope).expect("Envelope serializes"),
        )
    }
}

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod tests;
