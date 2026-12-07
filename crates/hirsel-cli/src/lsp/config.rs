use super::diagnostics::{self, Diagnostic};
use super::documents::Text;
use super::snapshot::EditorSnapshot;
use crate::data_check::{self, Sites, Verdict};
use hirsel_core_driver::CheckProduct;
use hirsel_core_syntax::{ParseMode, Span};
use hirsel_data::{Descriptor, Outcome, Report};
use hirsel_pkg::{package_files::open_directory, package_workspace::Workspace};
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

impl EditorSnapshot {
    pub(super) fn configuration(&mut self, path: &Path, error: impl ToString) {
        if is_config(path)
            && self
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.path() == path)
        {
            return;
        }
        let diagnostic = if is_config(path) {
            let span = self
                .origins
                .get(path)
                .and_then(|text| data_check::document_root(&text.bytes))
                .map_or_else(Default::default, |root| root.span);
            Diagnostic::document(
                path,
                span,
                Some("config.workspace".into()),
                error.to_string(),
                Vec::new(),
            )
        } else {
            Diagnostic::configuration(path, error.to_string())
        };
        self.diagnostics.push(diagnostic);
    }

    pub(super) fn authority_problem(
        &mut self,
        workspace: &Workspace,
        path: &Path,
        product: &CheckProduct,
    ) {
        let violations = product.authority_violations();
        if violations.is_empty() {
            if let Some(refusal) = product.authority_refusal() {
                self.configuration(path, refusal);
            }
            return;
        }

        for violation in violations {
            let site =
                violation
                    .row
                    .rsplit_once(": dependencies.")
                    .and_then(|(manifest, alias)| {
                        let manifest = Path::new(manifest);
                        if !workspace
                            .members
                            .values()
                            .any(|member| member.manifest_path == manifest)
                        {
                            return None;
                        }
                        let directory = open_directory(manifest.parent()?).ok()?;
                        let captured = workspace.captured_manifest(&directory).ok()??;
                        let span = authority_span(&captured.bytes, alias)?;
                        self.origins.entry(manifest.to_owned()).or_insert_with(|| {
                            Text::new(bytes::Bytes::from_owner(captured.bytes.clone()))
                        });
                        Some((manifest, span))
                    });
            let (path, span) = site.unwrap_or((path, Default::default()));
            let diagnostic = Diagnostic::document(
                path,
                span,
                Some("CAP-10".into()),
                violation.render_message(),
                Vec::new(),
            );
            if !self.diagnostics.contains(&diagnostic) {
                self.diagnostics.push(diagnostic);
            }
        }
    }
}

/// The written authority ceiling, or the dependency key when the ceiling is inherited.
fn authority_span(bytes: &[u8], alias: &str) -> Option<Span> {
    use hirsel_config_schema::{
        Config, Limits,
        PathPart::{Field, Index, Key},
        pkg_v1,
    };
    let document = hirsel_data::structure(
        bytes,
        &[pkg_v1::Package::schema(), pkg_v1::Workspace::schema()],
        Limits::default(),
    )
    .ok()?;
    let mut row = if document.schema.root() == "Workspace" {
        vec![Field("root_package".into()), Index(0)]
    } else {
        Vec::new()
    };
    row.extend([Field("dependencies".into()), Key(alias.into())]);
    let key = document.key_origin(&row)?.span;
    row.push(Field("authority".into()));
    Some(document.literal_span(&row).unwrap_or(key))
}
