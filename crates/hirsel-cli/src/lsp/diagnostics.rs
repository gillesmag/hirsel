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
    causes: Vec<(Location, String)>,
    data: Option<Box<Value>>,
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
            data: None,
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
            data: None,
            causes: causes
                .into_iter()
                .map(|(path, span, role)| (Location { path, span }, role.into()))
                .collect(),
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.primary.path
    }

    pub(super) fn matches_offer(&self, path: &Path, span: Span, code: &str, message: &str) -> bool {
        self.path() == path
            && self.primary.span == span
            && self.code.as_deref() == Some(code)
            && self.message == message
            && !self.data.as_ref().is_some_and(|d| d["projected"] == true)
    }

    pub(super) fn lsp(
        &self,
        snapshot: &super::snapshot::EditorSnapshot,
        encoding: Encoding,
    ) -> Option<Value> {
        let origins = &snapshot.origins;
        let inputs = &snapshot.inputs;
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
        if let Some(data) = &self.data {
            diagnostic["data"] = (**data).clone();
            if !inputs.related_information
                && let Some(c) = data.get("comparison").filter(|c| c.is_object())
            {
                diagnostic["message"] = json!(format!(
                    "{} (provided {}, expected {})",
                    self.message,
                    c["provided"]["value"].as_str().unwrap_or_default(),
                    c["expected"]["value"].as_str().unwrap_or_default()
                ));
            }
        }
        if snapshot.fixes.contains_key(self.path()) {
            diagnostic["data"]["generation"] = json!(inputs.generation);
        }
        if !self.causes.is_empty() {
            diagnostic["relatedInformation"] = Value::Array(
                self.causes
                    .iter()
                    .filter_map(|(site, role)| Some(json!({
                        "location": {"uri": uri(&site.path, &inputs.overlay), "range": site.range(origins, encoding)?},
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
    sources: &Path,
    snapshot: &mut super::snapshot::EditorSnapshot,
) -> std::io::Result<Vec<Diagnostic>> {
    let mut by_source: BTreeMap<_, _> = product
        .files
        .iter()
        .filter_map(|file| {
            let package = product.index.module_path(file.module).package;
            Some((file.file, origins.get(&(package, file.name.clone()?))?))
        })
        .collect();
    let rows = product
        .diagnostics
        .iter()
        .map(|r| product.diagnostic_sites(r).map(|(sites, c)| (r, sites, c)))
        .collect::<std::io::Result<Vec<_>>>()?;
    let mut installed = BTreeMap::new();
    if let Some(image) = &product.image {
        for (r, sites, _) in &rows {
            for site in std::iter::once(&r.primary).chain(sites.iter().map(|s| &s.0)) {
                let Some(id) = site.source else { continue };
                if by_source.contains_key(&id)
                    || installed.contains_key(&id)
                    || product.files.iter().any(|f| f.file == id)
                {
                    continue;
                }
                let (name, text) = image.source_file(id)?;
                let name = name.unwrap_or_else(|| {
                    let module = product.index.module_path(site.module);
                    format!(
                        "{}/{}.hirsel",
                        module.package.name,
                        module.modules.join("/")
                    )
                });
                let bytes = bytes::Bytes::from(text);
                let digest = hirsel_core_ids::ContentHash::of_bytes(&bytes);
                let Some(path) =
                    super::snapshot::immutable_path(sources, image.identity, digest, &name)
                else {
                    continue;
                };
                let text = Text::new(bytes);
                snapshot.immutable.insert(path.clone());
                snapshot.origins.insert(path.clone(), text.clone());
                installed.insert(id, Origin { path, text });
            }
        }
        by_source.extend(installed.iter().map(|(&id, origin)| (id, origin)));
    }
    let immutable = &snapshot.immutable;
    let status = &mut snapshot.diagnostic_status;
    let locate = |site: &Site| -> std::io::Result<Option<Location>> {
        let Some(origin) = site.source.and_then(|id| by_source.get(&id)) else {
            return Ok(None);
        };
        let s = product.source_site(site)?.span;
        if s.start > s.end || s.end as usize > origin.text.bytes.len() {
            return Err(std::io::Error::other("invalid diagnostic location"));
        }
        Ok(Some(Location {
            path: origin.path.clone(),
            span: Span {
                start: s.start,
                end: s.end,
            },
        }))
    };
    let editable = |site: &Location| wanted.contains(&site.path) && !immutable.contains(&site.path);
    let mut diagnostics = Vec::new();
    for (refusal, sites, comparison) in rows {
        let canonical = locate(&refusal.primary)?;
        // An open workspace dependency is checked in its own member request.
        // Let that request publish the canonical site exactly once.
        if canonical.as_ref().is_some_and(|site| {
            !wanted.contains(&site.path)
                && snapshot.inputs.overlay.contains_key(&site.path)
                && snapshot.inputs.owns(&site.path)
                && !immutable.contains(&site.path)
        }) {
            continue;
        }
        let source = product.source_site(&refusal.primary)?;
        let mut causes = Vec::new();
        let mut secondary = Vec::new();
        for (site, role, label) in sites {
            secondary.push(json!({"site":product.source_site(&site)?,"role":role,"label":label}));
            if let Some(location) = locate(&site)? {
                causes.push((location, role, label.unwrap_or_else(|| role.label().into())));
            }
        }
        let primary = canonical.clone().filter(&editable).or_else(|| {
            causes
                .iter()
                .filter(|(site, ..)| editable(site))
                .min_by_key(|(_, role, _)| match role {
                    hirsel_core_driver::SecondaryRole::ConflictsHere => 0,
                    hirsel_core_driver::SecondaryRole::DeclaredHere => 1,
                    _ => 2,
                })
                .map(|(site, ..)| site.clone())
        });
        let Some(primary) = primary else {
            if !wanted.is_empty() {
                status.insert(format!(
                    "{} {} {}",
                    source.render_named(),
                    refusal.rule,
                    refusal.message
                ));
            }
            continue;
        };
        let projected = canonical.as_ref() != Some(&primary);
        let mut causes: Vec<_> = causes
            .into_iter()
            .filter(|(site, ..)| site != &primary)
            .map(|(site, _, label)| (site, label))
            .collect();
        if projected && let Some(site) = canonical {
            causes.insert(0, (site, format!("{} at the original site", refusal.rule)));
        }
        for (site, _) in &causes {
            if immutable.contains(&site.path)
                && let Some(origin) = by_source.values().find(|o| o.path == site.path)
            {
                super::navigation::materialize(&site.path, &origin.text)?;
            }
        }
        let data = json!({"primary":source,"rule":refusal.rule,"secondary":secondary,"comparison":comparison,
            "declared":refusal.declared,"required":refusal.required,"projected":projected});
        diagnostics.push(Diagnostic {
            primary,
            code: Some(refusal.rule.clone()),
            message: refusal.message.clone(),
            causes,
            data: Some(Box::new(data)),
        });
    }
    for gap in &product.incomplete {
        if let Some(primary) = locate(&gap.primary)?.filter(&editable) {
            let mut causes = vec![];
            for site in &gap.causal {
                if let Some(site) = locate(site)? {
                    causes.push((site, "cause".to_owned()));
                }
            }
            diagnostics.push(Diagnostic {
                primary,
                code: Some(RefusalCode::CompilerGap.as_str().into()),
                message: format!("Incomplete: {}", gap.message),
                causes,
                data: None,
            });
        }
    }
    for refusal in &product.resources {
        if let Some(primary) = locate(&refusal.primary)?.filter(&editable) {
            diagnostics.push(Diagnostic {
                primary,
                code: Some(RefusalCode::CompilerResourceRefused.as_str().into()),
                message: refusal.message.clone(),
                causes: vec![],
                data: None,
            });
        }
    }
    Ok(diagnostics)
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
            data: None,
            causes: error
                .causal
                .into_iter()
                .map(|span| (location(span), "cause".into()))
                .collect(),
        })
        .collect();
    if let Some(refusal) = output.resource_refusal {
        diagnostics.push(Diagnostic {
            primary: location(refusal.site()),
            code: Some(RefusalCode::CompilerResourceRefused.as_str().into()),
            message: format!("parser resource refusal: {refusal}"),
            data: None,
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

impl super::snapshot::EditorSnapshot {
    pub(super) fn project_diagnostics(
        &mut self,
        product: &CheckProduct,
        origins: &InputOrigins,
        wanted: &BTreeSet<PathBuf>,
        sources: &Path,
    ) -> std::io::Result<()> {
        let requested = wanted
            .iter()
            .filter(|path| self.inputs.overlay.contains_key(*path))
            .cloned()
            .collect();
        for diagnostic in checked(product, origins, &requested, sources, self)? {
            if !self.diagnostics.contains(&diagnostic) {
                self.diagnostics.push(diagnostic);
            }
        }

        Ok(())
    }
}
