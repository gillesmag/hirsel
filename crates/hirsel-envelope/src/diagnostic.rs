use crate::{Refusal, RefusalCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Severity of one diagnostic item (`G-99`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Note,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    Refusal,
    Gap,
    Resource,
    Runtime,
    Authority,
    Input,
    Transport,
    Internal,
}

/// D9 link from a rule ID to `hirsel explain` and the spec.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainRef {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }
}

/// Primary or secondary source location (includes start & end line/column).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSite {
    pub module: String,
    pub span: Span,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_column: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_text: Option<String>,
}

impl SourceSite {
    pub fn render_named(&self) -> String {
        format!("{} {}..{}", self.module, self.span.start, self.span.end)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecondaryRole {
    // Compiler PROG-7 roles
    DeclaredHere,
    ConflictsHere,
    MovedHere,
    ViewedHere,
    LentMutHere,
    ReservedHere,
    OpenedHere,
    DerivedHere,
    // Authority / capability / manifest roles
    AuthorityHop,
    ManifestEntry,
    BudgetKnob,
    // Data / hcfg roles
    RelatedValue,
    RelatedField,
    RelatedKey,
    OmittedField,
    DeclaredDefault,
    SchemaRule,
}

impl SecondaryRole {
    pub const fn label(self) -> &'static str {
        match self {
            Self::DeclaredHere => "declared here",
            Self::ConflictsHere => "conflicts here",
            Self::MovedHere => "moved here",
            Self::ViewedHere => "viewed here",
            Self::LentMutHere => "lent mut here",
            Self::ReservedHere => "reserved here",
            Self::OpenedHere => "opened here",
            Self::DerivedHere => "derived here",
            Self::AuthorityHop => "authority hop",
            Self::ManifestEntry => "manifest entry",
            Self::BudgetKnob => "budget knob",
            Self::RelatedValue => "related value",
            Self::RelatedField => "related field",
            Self::RelatedKey => "related key",
            Self::OmittedField => "omitted field",
            Self::DeclaredDefault => "declared default",
            Self::SchemaRule => "schema rule",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecondarySpan {
    pub site: SourceSite,
    pub role: SecondaryRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Ordered causal chain link (runtime PROG-3/FAIL-2 causes, CAP-10 authority hops,
/// nested dependency-check or host causes).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CauseLink {
    pub kind: CauseLinkKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<RefusalCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<SourceSite>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CauseLinkKind {
    // Closed FAIL-2 runtime causes
    Overflow,
    Bounds,
    Division,
    Unwrap,
    Fail,
    Cancelled,
    Capacity,
    OutOfTime,
    Stack,
    // Non-FAIL-2 structured chain links
    AuthorityHop,
    DependencyCheck,
    StartupGrant,
    RunStop,
    InstallRefusal,
    HostError,
    ValidatorFault,
}

/// A budget amount. Values wider than a JSON u64 keep their exact decimal bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BudgetAmount {
    Number(u64),
    Decimal(String),
}

impl From<u128> for BudgetAmount {
    fn from(amount: u128) -> Self {
        u64::try_from(amount).map_or_else(|_| Self::Decimal(amount.to_string()), Self::Number)
    }
}

/// Structured repair facts attached directly by emitters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RepairFact {
    MissingCapability {
        capability: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        param_name: Option<String>,
    },
    UntypedNumericLiteral {
        flavor: String,
        expected_types: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suffix_at: Option<u32>,
    },
    UnwritablePlace {
        place: String,
        reason: String,
    },
    MovedPlace {
        place: String,
    },
    UnparenthesizedSubject {
        span: Span,
    },
    MissingMutArg {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
    },
    MutInPattern {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<String>,
    },
    DeclaredDefinition {
        def_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    MethodAsFunction {
        names: Vec<String>,
        receiver: Span,
        callee_end: u32,
        call: Span,
        arity: usize,
    },
    OpaqueMember {
        receiver_type: String,
        member: String,
        is_method: bool,
    },
    MissingPattern {
        pattern: String,
        close: Span,
    },
    UnresolvedName {
        written: String,
    },
    WidenOperand {
        operand: Span,
    },
    MissingArguments {
        parameters: Vec<String>,
    },
    ClosureParameterTypes,
    MissingGrant {
        capability: String,
        param_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        manifest_key: Option<String>,
    },
    AuthorityExceedsCeiling {
        package: String,
        denied: Vec<String>,
        granted: Vec<String>,
        allow_values: Vec<String>,
    },
    BudgetExceeded {
        knob: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        amount: Option<BudgetAmount>,
        limit: u64,
        unit: String,
    },
    UnknownConfigField {
        field: String,
        suggestions: Vec<String>,
        legal_fields: Vec<String>,
    },
    NeedsConsentFlag {
        flag: String,
        values: Vec<String>,
    },
    UnknownCommand {
        written: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suggestion: Option<String>,
    },
    RefusedFlag {
        flag: String,
        replacement: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Applicability {
    Safe,
    Maybe,
    Placeholder,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub module: String,
    pub span: Span,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_column: Option<usize>,
    pub old: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fix {
    pub applicability: Applicability,
    pub edits: Vec<Edit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<Verified>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verified {
    pub answered: bool,
    pub introduced: Vec<Introduced>,
}

impl Verified {
    pub fn clean(&self) -> bool {
        self.answered && self.introduced.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Introduced {
    pub rule: Option<String>,
    pub message: String,
    pub module: Option<String>,
    pub span: Option<Span>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailableMember {
    pub name: String,
    pub signature: String,
}

/// References are assigned after the final order of secondary sites is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteRef {
    Primary(bool),
    Secondary(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonKind {
    Arity,
    ParameterMode,
    Effect,
    CallableKind,
    Type,
    RepeatedParameter,
    Bound,
    Unresolved,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
    pub site: SiteRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComparisonPath {
    Parameter { index: u32 },
    Result,
    Argument { name: String, index: u32 },
    TupleField { index: u32 },
    ArrayElement,
    View,
    Anchor,
    Anchored,
    Ownership,
    Effect,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonSide {
    pub value: String,
    pub path: Vec<ComparisonPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<SiteRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginKind {
    ExplicitTypeArgument,
    ExpectedResult,
    DeclaredParameter,
    Argument,
    WithinArgument,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonOrigin {
    pub kind: OriginKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<SiteRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formal: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<SiteRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comparison {
    pub kind: ComparisonKind,
    pub call: Call,
    pub provided: ComparisonSide,
    pub expected: ComparisonSide,
    pub origin: ComparisonOrigin,
    pub partial: bool,
}

impl Comparison {
    pub fn valid_sites(&self, primary: bool, secondary: usize) -> bool {
        [
            Some(self.call.site),
            self.provided.site,
            self.expected.site,
            self.origin.call,
            self.origin.site,
        ]
        .into_iter()
        .flatten()
        .all(|site| match site {
            SiteRef::Primary(value) => value && primary,
            SiteRef::Secondary(index) => index < secondary,
        })
    }
}

/// One unified diagnostic item inside top-level `Envelope.diagnostics` (or `StreamRefusal.diagnostics`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub kind: DiagnosticKind,
    pub code: RefusalCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<ExplainRef>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<SourceSite>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secondary: Vec<SecondarySpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<Box<Comparison>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<RepairFact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixes: Vec<Fix>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cause_chain: Vec<CauseLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_members: Vec<AvailableMember>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_patterns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendered: Option<String>,
}

impl Diagnostic {
    pub fn new(
        severity: DiagnosticSeverity,
        kind: DiagnosticKind,
        code: RefusalCode,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity,
            kind,
            code,
            rule: None,
            explain: None,
            message: message.into(),
            primary: None,
            secondary: Vec::new(),
            comparison: None,
            declared: None,
            required: None,
            repair: None,
            fixes: Vec::new(),
            cause_chain: Vec::new(),
            available_members: Vec::new(),
            missing_patterns: Vec::new(),
            field: None,
            rendered: None,
        }
    }

    pub fn error(kind: DiagnosticKind, code: RefusalCode, message: impl Into<String>) -> Self {
        Self::new(DiagnosticSeverity::Error, kind, code, message)
    }

    pub fn warning(kind: DiagnosticKind, code: RefusalCode, message: impl Into<String>) -> Self {
        Self::new(DiagnosticSeverity::Warning, kind, code, message)
    }

    pub fn note(kind: DiagnosticKind, code: RefusalCode, message: impl Into<String>) -> Self {
        Self::new(DiagnosticSeverity::Note, kind, code, message)
    }

    pub fn from_refusal(refusal: &Refusal) -> Self {
        let kind = match refusal.code {
            RefusalCode::CheckRefused
            | RefusalCode::BuildRefused
            | RefusalCode::SchemaRefused
            | RefusalCode::ReferenceRefused
            | RefusalCode::NewStore
            | RefusalCode::NotAPlace
            | RefusalCode::PackageCheckFailed
            | RefusalCode::DataInvalid
            | RefusalCode::DataIncomplete => DiagnosticKind::Refusal,
            RefusalCode::CompilerGap => DiagnosticKind::Gap,
            RefusalCode::CompilerResourceRefused
            | RefusalCode::FrameTooLarge
            | RefusalCode::Full
            | RefusalCode::Exhausted
            | RefusalCode::NoSpace
            | RefusalCode::RegistryTooLarge
            | RefusalCode::RegistryQuota => DiagnosticKind::Resource,
            RefusalCode::TestFailed
            | RefusalCode::GuestFailed
            | RefusalCode::LaunchFailed
            | RefusalCode::ExecutionFailed
            | RefusalCode::RuntimeFailure
            | RefusalCode::RunStop
            | RefusalCode::NotStarted
            | RefusalCode::Nondeterministic
            | RefusalCode::TimedOut
            | RefusalCode::UnobservedLaws => DiagnosticKind::Runtime,
            RefusalCode::GrantMissing
            | RefusalCode::AuthorityDenied
            | RefusalCode::AuditFindings
            | RefusalCode::NeedsAllow
            | RefusalCode::NeedsYes
            | RefusalCode::NeedsFlag
            | RefusalCode::TrustedAuthorRequired
            | RefusalCode::DecisionInputRequired
            | RefusalCode::Denied
            | RefusalCode::RegistryAuthority
            | RefusalCode::RegistryRole
            | RefusalCode::RegistryDenied
            | RefusalCode::RegistryTrust
            | RefusalCode::LifecycleDenied => DiagnosticKind::Authority,
            RefusalCode::Unavailable
            | RefusalCode::Network
            | RefusalCode::ObjectStoreUnavailable
            | RefusalCode::Busy
            | RefusalCode::Held
            | RefusalCode::Interrupted
            | RefusalCode::Deadline
            | RefusalCode::CursorGap
            | RefusalCode::Filesystem
            | RefusalCode::PinUnavailable
            | RefusalCode::DataSchemaUnavailable
            | RefusalCode::RegistryBusy
            | RefusalCode::RegistryRateLimited
            | RefusalCode::RegistryForgeUnavailable => DiagnosticKind::Transport,
            RefusalCode::Internal => DiagnosticKind::Internal,
            _ => DiagnosticKind::Input,
        };
        let mut diag = Self::error(kind, refusal.code, refusal.message.clone());
        diag.field = refusal.field.clone();
        diag
    }
}
