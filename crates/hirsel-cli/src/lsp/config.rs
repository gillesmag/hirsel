use super::diagnostics::{self, Diagnostic};
use super::documents::Text;
use crate::data_check::{self, Sites, Verdict};
use hirsel_core_syntax::{ParseMode, Span};
use hirsel_data::{Descriptor, Outcome, Report};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) fn is_config(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "hcfg")
}

/// The schema an open document was last read with, for its queries.
pub(super) struct ConfigSchema {
    pub(super) schemas: Schemas,
    pub(super) sites: Option<Arc<Sites>>,
}

pub(super) enum Schemas {
    BuiltIn(Vec<&'static Descriptor>),
    Registered(Arc<Descriptor>),
}

impl Schemas {
    pub(super) fn list(&self) -> Vec<&Descriptor> {
        match self {
            Self::BuiltIn(schemas) => schemas.clone(),
            Self::Registered(schema) => vec![schema],
        }
    }
}

/// The diagnostics of reading `text` with `schemas`. A rule site resolves in
/// `sites`.
pub(super) fn check(
    path: &Path,
    text: &Text,
    schemas: &[&Descriptor],
    sites: Option<&Sites>,
) -> Vec<Diagnostic> {
    match data_check::read(&text.bytes, schemas) {
        Verdict::Report(report) => self::report(path, text, &report, sites),
        _ => Vec::new(),
    }
}

fn report(path: &Path, text: &Text, error: &Report, sites: Option<&Sites>) -> Vec<Diagnostic> {
    if error
        .issues
        .first()
        .is_some_and(|issue| issue.message == "data syntax")
    {
        let syntax = diagnostics::syntax(path, text, ParseMode::Data);
        if !syntax.is_empty() {
            return syntax;
        }
    }
    let mut diagnostics: Vec<_> = error
        .issues
        .iter()
        .map(|issue| {
            Diagnostic::document(
                path,
                issue.primary.span,
                Some(issue.code.clone()),
                data_check::message(issue),
                issue
                    .related
                    .iter()
                    .map(|origin| (path.to_owned(), origin.span, data_check::role(origin.role)))
                    .collect(),
            )
        })
        .collect();
    if let Some(message) = data_check::status(error) {
        let rule: Vec<(PathBuf, Span, &'static str)> = match &error.outcome {
            Outcome::ValidatorFault(site) => sites
                .and_then(|sites| {
                    let rule = sites.rule(&site.source)?;
                    Some((sites.files[rule.file].clone(), rule.name, "rule"))
                })
                .into_iter()
                .collect(),
            _ => Vec::new(),
        };
        diagnostics.push(Diagnostic::document(
            path,
            Span::default(),
            None,
            message,
            rule,
        ));
    }
    diagnostics
}

/// A registered root whose schema the workspace cannot name.
pub(super) fn unresolved(
    path: &Path,
    root: &data_check::DocumentRoot,
    unresolved: &data_check::Unresolved,
) -> Diagnostic {
    Diagnostic::document(
        path,
        root.span,
        Some(unresolved.code().into()),
        unresolved.to_string(),
        Vec::new(),
    )
}

/// A registered root whose schema package cannot build its witness: never a
/// previous verdict.
pub(super) fn unavailable(path: &Path, root: &data_check::DocumentRoot, why: &str) -> Diagnostic {
    Diagnostic::document(
        path,
        root.span,
        Some("data.unavailable".into()),
        format!("validation unavailable: {why}"),
        Vec::new(),
    )
}
