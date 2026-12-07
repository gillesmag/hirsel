use super::{Edit, ErrorKind, Field, ReadFault, Span};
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
    pub hint: Option<String>,
    /// A spelling repair of the source label, where the candidate is unwritten.
    pub fix: Option<Edit>,
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            write!(f, "{}", self.message)?;
        } else {
            write!(f, "{}: {}", self.path.join("."), self.message)?;
        }
        if self.primary.span.start != 0 || self.primary.span.end != 0 {
            write!(
                f,
                " (bytes {}..{})",
                self.primary.span.start, self.primary.span.end
            )?;
        }
        if let Some(hint) = &self.hint {
            write!(f, "\n  hint: {hint}")?;
        }
        Ok(())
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

impl Outcome {
    fn prose(&self) -> Option<String> {
        match self {
            Self::Invalid => None,
            Self::Limit(kind) => Some(format!("the {kind} limit was reached")),
            Self::ValidatorFault(site) => Some(format!("validation rule {} faulted", site.source)),
            Self::HostMemory => Some("host memory was refused".into()),
            Self::Capacity {
                requested,
                available,
            } => Some(format!(
                "capacity exceeded ({requested} bytes requested, {available} available)"
            )),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub outcome: Outcome,
    pub issues: Vec<Issue>,
    pub truncated: bool,
}

impl Report {
    /// Render this report as human-readable prose with optional file path,
    /// 1-based `line:column`, offending source line, field path, and hints.
    pub fn render(&self, path: Option<&std::path::Path>, source: &[u8]) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        if let Some(prose) = self.outcome.prose() {
            if let Some(path) = path {
                let _ = write!(out, "{}: {prose}", path.display());
            } else {
                out.push_str(&prose);
            }
        }
        for issue in &self.issues {
            if !out.is_empty() {
                out.push('\n');
            }
            let (line, column, line_text, col_chars) = line_context(source, issue.primary.span);
            if let Some(path) = path {
                let _ = write!(out, "{}:{line}:{column}: ", path.display());
            } else {
                let _ = write!(out, "line {line}, column {column}: ");
            }
            if !issue.path.is_empty() {
                let _ = write!(out, "{}: ", issue.path.join("."));
            }
            let label_slice = if issue.code == "data.unknown_field" {
                span_slice(source, issue.primary.span)
            } else {
                None
            };
            if let Some(label) = label_slice {
                let _ = write!(out, "unknown field `{label}`");
            } else {
                out.push_str(&issue.message);
            }
            if !line_text.is_empty() {
                let caret_len = span_caret_len(source, issue.primary.span, &line_text, col_chars);
                let _ = write!(
                    out,
                    "\n  {line_text}\n  {}{}",
                    " ".repeat(col_chars),
                    "^".repeat(caret_len)
                );
            }
            if let Some(hint) = &issue.hint {
                let _ = write!(out, "\n  hint: {hint}");
            }
        }
        if self.truncated {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("additional diagnostics omitted");
        }
        out
    }
}

fn span_slice(source: &[u8], span: Span) -> Option<&str> {
    let start = span.start as usize;
    let end = span.end as usize;
    if start < end && end <= source.len() {
        std::str::from_utf8(&source[start..end])
            .ok()
            .filter(|s| !s.is_empty() && !s.contains('\n'))
    } else {
        None
    }
}

fn line_context(source: &[u8], span: Span) -> (usize, usize, String, usize) {
    let offset = (span.start as usize).min(source.len());
    let line = 1 + source[..offset].iter().filter(|&&b| b == b'\n').count();
    let start = source[..offset]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |n| n + 1);
    let end = source[offset..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(source.len(), |n| offset + n);
    let row = &source[start..end];
    let row = if end < source.len() {
        row.strip_suffix(b"\r").unwrap_or(row)
    } else {
        row
    };
    let prefix = String::from_utf8_lossy(&source[start..offset]);
    let col_chars = prefix.chars().count();
    let column = col_chars + 1;
    let line_text = String::from_utf8_lossy(row).into_owned();
    (line, column, line_text, col_chars)
}

fn span_caret_len(source: &[u8], span: Span, line_text: &str, col_chars: usize) -> usize {
    let start = (span.start as usize).min(source.len());
    let end = (span.end as usize).min(source.len());
    if end <= start {
        return 1;
    }
    let raw = &source[start..end];
    let first_line = raw
        .iter()
        .position(|&b| b == b'\n')
        .map_or(raw, |n| &raw[..n]);
    let chars = String::from_utf8_lossy(first_line).chars().count();
    let max_on_line = line_text.chars().count().saturating_sub(col_chars).max(1);
    chars.max(1).min(max_on_line)
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut wrote = false;
        if let Some(prose) = self.outcome.prose() {
            write!(f, "{prose}")?;
            wrote = true;
        }
        for issue in &self.issues {
            if wrote {
                writeln!(f)?;
            }
            write!(f, "{issue}")?;
            wrote = true;
        }
        if self.truncated {
            if wrote {
                writeln!(f)?;
            }
            write!(f, "additional diagnostics omitted")?;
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
                hint: None,
                fix: None,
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

pub(crate) fn unknown_field_advice(
    name: &str,
    fields: &[Field],
) -> (Option<String>, Option<usize>) {
    if fields.is_empty() {
        return (None, None);
    }
    let legal = fields
        .iter()
        .map(|f| f.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if matches!(name, "contexts" | "default_context")
        && fields.iter().any(|f| f.name == "routes")
        && fields.iter().any(|f| f.name == "cache")
    {
        return (
            Some(format!(
                "operator contexts were removed from user_v1.Config; remove `{name}` from config.hcfg (legal fields: {legal})"
            )),
            None,
        );
    }
    let nearest = nearest_field(name, fields);
    let hint = match nearest {
        Some(i) => format!("did you mean `{}`? legal fields: {legal}", fields[i].name),
        None => format!("legal fields: {legal}"),
    };
    (Some(hint), nearest)
}

fn nearest_field(name: &str, fields: &[Field]) -> Option<usize> {
    if name.len() < 2 {
        return None;
    }
    let max_distance = match name.len() {
        2..=4 => 1,
        5..=8 => 2,
        _ => 3,
    };
    let mut best: Option<(usize, usize)> = None;
    for (i, field) in fields.iter().enumerate() {
        let dist = edit_distance(name, &field.name);
        if dist > 0 && dist <= max_distance && best.is_none_or(|(_, d)| dist < d) {
            best = Some((i, dist));
        }
    }
    best.map(|(candidate, _)| candidate)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (m, n) = (a.len(), b.len());
    let mut prev2 = vec![0usize; n + 1];
    let mut prev1: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];
    for i in 1..=m {
        curr[0] = i;
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut val = (prev1[j] + 1).min(curr[j - 1] + 1).min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                val = val.min(prev2[j - 2] + 1);
            }
            curr[j] = val;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut curr);
    }
    prev1[n]
}
