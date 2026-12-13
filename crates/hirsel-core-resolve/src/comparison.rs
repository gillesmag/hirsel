//! Evidence retained by a refused body. No source ordinals or type arena IDs.
use hirsel_core_ids::DefPath;
use hirsel_core_syntax::Span;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Difference {
    Arity,
    ParameterMode,
    Effect,
    CallableKind,
    Type,
    RepeatedParameter,
    Bound,
    Unresolved,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Constraint {
    ExplicitTypeArgument,
    ExpectedResult,
    DeclaredParameter,
    Argument,
    WithinArgument,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Component {
    Parameter(u32),
    Result,
    Argument(String, u32),
    TupleField(u32),
    ArrayElement,
    View,
    Anchor,
    Anchored,
    Ownership,
    Effect,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ComparisonSite {
    /// Relative to the refused body, just like the primary.
    Local(Span),
    /// Resolve the signature component in the current request.
    Header(DefPath, Vec<Component>),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Operand {
    pub value: String,
    pub path: Vec<Component>,
    pub site: Option<ComparisonSite>,
    pub label: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CallEvidence {
    pub kind: Difference,
    pub definition: Option<DefPath>,
    pub call: Span,
    pub ordinal: Option<u32>,
    pub formal: Option<String>,
    pub producer: Option<DefPath>,
    pub provided: Operand,
    pub expected: Operand,
    pub origin: Constraint,
    pub generic: Option<u32>,
    pub other: Option<u32>,
    /// Number of exact result-to-parameter links followed on unwind.
    pub depth: u8,
    pub partial: bool,
}
