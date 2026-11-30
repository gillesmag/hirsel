use super::{ErrorKind, ReadFault, Span};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Value,
    Label,
    MapKey,
    Omitted,
    DeclaredDefault,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    pub role: Role,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub code: String,
    pub message: String,
    pub path: Vec<String>,
    pub primary: Origin,
    pub related: Option<Origin>,
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Invalid({:?}) at {} (bytes {}..{})",
            self.message,
            self.path.join("."),
            self.primary.span.start,
            self.primary.span.end
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleSite {
    pub source: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Invalid,
    Limit(&'static str),
    ValidatorFault(RuleSite),
    // These two host outcomes propagate through the enclosing guest task.
    HostMemory,
    Capacity { requested: u64, available: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub outcome: Outcome,
    pub issues: Vec<Issue>,
    pub truncated: bool,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.outcome != Outcome::Invalid {
            write!(f, "{:?}", self.outcome)?;
        }
        for (i, issue) in self.issues.iter().enumerate() {
            if i > 0 || self.outcome != Outcome::Invalid {
                writeln!(f)?;
            }
            write!(f, "{issue}")?;
        }
        if self.truncated {
            write!(f, "\nadditional diagnostics omitted")?;
        }
        Ok(())
    }
}
impl std::error::Error for Report {}

impl From<ReadFault> for Report {
    fn from(fault: ReadFault) -> Self {
        let outcome = match fault.kind {
            ErrorKind::Invalid(_) => Outcome::Invalid,
            ErrorKind::Limit(kind) => Outcome::Limit(kind),
            ErrorKind::Capacity {
                requested,
                available,
            } => Outcome::Capacity {
                requested,
                available,
            },
            ErrorKind::HostMemory => Outcome::HostMemory,
        };
        let issues = match fault.kind {
            ErrorKind::Invalid(message) => vec![Issue {
                code: "data.invalid".into(),
                message: message.into(),
                path: Vec::new(),
                primary: Origin {
                    role: Role::Value,
                    span: fault.span,
                },
                related: None,
            }],
            _ => Vec::new(),
        };
        Self {
            outcome,
            issues,
            truncated: false,
        }
    }
}
