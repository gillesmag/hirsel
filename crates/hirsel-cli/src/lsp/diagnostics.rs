use super::documents::{Encoding, Text, file_uri};
use hirsel_core_driver::{CheckProduct, RefusalCode};
use hirsel_core_resolve::Site;
use hirsel_core_syntax::{ParseMode, Span, Symbols, parse_bytes};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) struct Origin {
    pub(super) path: PathBuf,
    pub(super) text: Text,
}

#[derive(Clone, PartialEq, Eq)]
struct Location {
    path: PathBuf,
    span: Span,
}

#[derive(PartialEq, Eq)]
pub(super) struct Diagnostic {
    primary: Location,
    code: Option<String>,
    message: String,
    causes: Vec<(Location, &'static str)>,
}

impl Diagnostic {
    pub(super) fn configuration(path: &Path, message: String) -> Self {
        Self {
            primary: Location {
                path: path.to_owned(),
                span: Span::default(),
            },
            code: None,
            message,
            causes: Vec::new(),
        }
    }

    /// A data document diagnostic: its primary site and each related site
    /// with its role, which may lie in a schema file.
    pub(super) fn document(
        path: &Path,
        span: Span,
        code: Option<String>,
        message: String,
        causes: Vec<(PathBuf, Span, &'static str)>,
    ) -> Self {
        Self {
            primary: Location {
                path: path.to_owned(),
                span,
            },
            code,
            message,
            causes: causes
                .into_iter()
                .map(|(path, span, role)| (Location { path, span }, role))
                .collect(),
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.primary.path
    }

    pub(super) fn lsp(
        &self,
        origins: &BTreeMap<PathBuf, Text>,
        encoding: Encoding,
        uri: impl Fn(&Path) -> String,
    ) -> Option<Value> {
        let mut diagnostic = json!({
            "range": self.primary.range(origins, encoding)?,
            "severity": 1,
            "source": "hirsel",
            "message": self.message,
        });
        if let Some(code) = &self.code {
            diagnostic["code"] = json!(code);
            // `initialize` refused a toolchain whose version is unreadable, so
            // the spec URL resolves once the server runs.
            let rule = match RefusalCode::from_wire(code) {
                Some(RefusalCode::CompilerGap) => "PROG-7",
                Some(RefusalCode::CompilerResourceRefused) => "PROG-6",
                _ => code.as_str(),
            };
            if let Some(href) = hirsel_core_diag::rule(rule).and_then(|rule| {
                hirsel_core_driver::installation::spec_url(rule.spec_file, rule.anchor).ok()
            }) {
                diagnostic["codeDescription"] = json!({"href": href});
            }
        }
        if !self.causes.is_empty() {
            diagnostic["relatedInformation"] = Value::Array(
                self.causes
                    .iter()
                    .filter_map(|(site, role)| Some(json!({
                        "location": {"uri": uri(&site.path), "range": site.range(origins, encoding)?},
                        "message": role,
                    })))
                    .collect(),
            );
        }
        Some(diagnostic)
    }
}

impl Location {
    fn range(&self, origins: &BTreeMap<PathBuf, Text>, encoding: Encoding) -> Option<Value> {
        if let Some(text) = origins.get(&self.path) {
            Some(json!({
                "start": text.position(self.span.start, encoding)?,
                "end": text.position(self.span.end, encoding)?,
            }))
        } else if self.span == Span::default() {
            let origin = json!({"line": 0, "character": 0});
            Some(json!({"start": origin, "end": origin}))
        } else {
            None
        }
    }
}

pub(super) type InputOrigins = BTreeMap<(hirsel_core_ids::PackageId, String), Origin>;

pub(super) fn checked(
    product: &CheckProduct,
    origins: &InputOrigins,
    wanted: &BTreeSet<PathBuf>,
    immutable: &BTreeSet<PathBuf>,
) -> Vec<Diagnostic> {
    let by_source: BTreeMap<_, _> = product
        .files
        .iter()
        .filter_map(|file| {
            let package = product.index.module_path(file.module).package;
            let origin = origins.get(&(package, file.name.clone()?))?;
            if immutable.contains(&origin.path) {
                return None;
            }
            Some((file.file, origin))
        })
        .collect();
    let locate = |site: &Site| {
        let origin = by_source.get(&site.source?)?;
        let s = product.source_site(site).ok()?.span;
        let span = hirsel_core_syntax::Span {
            start: s.start,
            end: s.end,
        };
        (span.end as usize <= origin.text.bytes.len()).then(|| Location {
            path: origin.path.clone(),
            span,
        })
    };
    let primary = |site: &Site| locate(site).filter(|location| wanted.contains(&location.path));
    let mut diagnostics = Vec::new();
    diagnostics.extend(product.diagnostics.iter().filter_map(|refusal| {
        Some(Diagnostic {
            primary: primary(&refusal.primary)?,
            code: Some(refusal.rule.clone()),
            message: refusal.message.clone(),
            causes: refusal
                .causal
                .iter()
                .filter_map(|cause| Some((locate(&cause.site)?, cause.role.label())))
                .collect(),
        })
    }));
    diagnostics.extend(product.incomplete.iter().filter_map(|gap| {
        Some(Diagnostic {
            primary: primary(&gap.primary)?,
            code: Some(RefusalCode::CompilerGap.as_str().into()),
            message: format!("Incomplete: {}", gap.message),
            causes: gap
                .causal
                .iter()
                .filter_map(|site| Some((locate(site)?, "cause")))
                .collect(),
        })
    }));
    diagnostics.extend(product.resources.iter().filter_map(|refusal| {
        Some(Diagnostic {
            primary: primary(&refusal.primary)?,
            code: Some(RefusalCode::CompilerResourceRefused.as_str().into()),
            message: refusal.message.clone(),
            causes: Vec::new(),
        })
    }));
    diagnostics
}

pub(super) fn syntax(path: &Path, text: &Text, mode: ParseMode) -> Vec<Diagnostic> {
    let output = parse_bytes(&text.bytes, mode, &mut Symbols::default());
    let location = |span| Location {
        path: path.to_owned(),
        span,
    };
    let mut diagnostics: Vec<_> = output
        .diagnostics
        .into_iter()
        .map(|error| Diagnostic {
            primary: location(error.primary),
            code: Some(error.rule),
            message: error.message,
            causes: error
                .causal
                .into_iter()
                .map(|span| (location(span), "cause"))
                .collect(),
        })
        .collect();
    if let Some(refusal) = output.resource_refusal {
        diagnostics.push(Diagnostic {
            primary: location(refusal.site()),
            code: Some(RefusalCode::CompilerResourceRefused.as_str().into()),
            message: format!("parser resource refusal: {refusal}"),
            causes: Vec::new(),
        });
    }
    diagnostics
}

pub(super) fn uri(path: &Path, overlay: &super::documents::SourceOverlay) -> String {
    overlay
        .get(path)
        .map_or_else(|| file_uri(path), |document| document.uri.clone())
}
