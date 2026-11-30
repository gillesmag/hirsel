use super::diagnostics::{self, Diagnostic};
use super::documents::Text;
use hirsel_config_schema::{
    Config, Descriptor, pkg_v1, product_v1, toolchain_v1, user_v1, workloads_v1,
};
use hirsel_core_syntax::ParseMode;
use hirsel_data::{Limits, Outcome};
use std::path::Path;

pub(super) fn is_config(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "hcfg")
}

pub(super) fn schemas(path: &Path) -> Vec<&'static Descriptor> {
    match path.file_name().and_then(|name| name.to_str()) {
        Some(hirsel_pkg::package_dir::MANIFEST) => {
            vec![pkg_v1::Package::schema(), pkg_v1::Workspace::schema()]
        }
        Some("config.hcfg") => vec![user_v1::Config::schema()],
        Some("product.hcfg") => vec![product_v1::Product::schema()],
        Some("toolchain-packages.hcfg") => vec![toolchain_v1::Packages::schema()],
        Some("workloads.hcfg") => vec![workloads_v1::Config::schema()],
        _ => hirsel_config_schema::catalog(),
    }
}

pub(super) fn check(path: &Path, text: &Text) -> Vec<Diagnostic> {
    let limits = Limits {
        diagnostics: Limits::default().collection,
        ..Limits::default()
    };
    let Err(error) = hirsel_data::decode(&text.bytes, &schemas(path), limits) else {
        return Vec::new();
    };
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
            let message = if issue.path.is_empty() {
                issue.message.clone()
            } else {
                format!("{}: {}", issue.path.join("."), issue.message)
            };
            Diagnostic::data(
                path,
                issue.primary.span,
                message,
                issue.related.map(|origin| origin.span),
            )
        })
        .collect();
    let status = match error.outcome {
        Outcome::Invalid if error.truncated => Some("Additional diagnostics omitted".into()),
        Outcome::Invalid => None,
        Outcome::Limit(kind) => Some(format!("Configuration exceeded the {kind} limit")),
        kind => Some(format!("Configuration resource refusal: {kind:?}")),
    };
    if let Some(message) = status {
        diagnostics.push(Diagnostic::data(path, Default::default(), message, None));
    }
    diagnostics
}
