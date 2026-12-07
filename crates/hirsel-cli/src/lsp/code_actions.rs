use super::diagnostics::{InputOrigins, uri};
use super::documents::Encoding;
use super::navigation::range;
use super::rename::{Edit, Edits};
use super::snapshot::EditorSnapshot;
use hirsel_core_driver::CheckProduct;
use hirsel_core_driver::diagnostics::{Applicability, apply, source_name};
use hirsel_core_syntax::Span;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) struct Offer {
    primary: Span,
    code: String,
    message: String,
    description: Option<String>,
    applicability: Applicability,
    edits: Edits,
}

pub(super) fn collect(
    product: &CheckProduct,
    origins: &InputOrigins,
    wanted: &BTreeSet<PathBuf>,
    immutable: &BTreeSet<PathBuf>,
    offers: &mut BTreeMap<PathBuf, Vec<Offer>>,
) {
    let mut names = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for file in &product.files {
        let module = product.index.module_path(file.module);
        let name = source_name(file.name.as_deref(), &module);
        let origin = origins.get(&(module.package, name.clone()));
        names
            .entry(name)
            .and_modify(|entry| *entry = None)
            .or_insert(origin);
        if let Some(origin) = origin {
            sources.insert(file.file, origin);
        }
    }
    for refusal in &product.diagnostics {
        let Some(origin) = refusal
            .primary
            .source
            .and_then(|source| sources.get(&source))
        else {
            continue;
        };
        if !wanted.contains(&origin.path) || immutable.contains(&origin.path) {
            continue;
        }
        let Ok(diagnostics) = product.diagnostics_for([refusal]) else {
            continue;
        };
        for diagnostic in diagnostics {
            let Some(primary) = diagnostic.primary.as_ref().map(|site| Span {
                start: site.span.start,
                end: site.span.end,
            }) else {
                continue;
            };
            if !fits(origin.text.bytes.as_ref(), primary) {
                continue;
            }
            for fix in diagnostic.fixes {
                let description = fix.signature.clone().or_else(|| {
                    let [edit] = fix.edits.as_slice() else {
                        return None;
                    };
                    (!edit.text.is_empty() && !edit.text.contains('\n'))
                        .then(|| format!("{:?}", edit.text))
                });
                // The one applier resolves the fix: every edit's expected old text
                // matches the file the editor shows, and no two edits overlap.
                let Ok(files) = apply::resolve(&fix, |module| {
                    let target = names
                        .get(module)
                        .copied()
                        .flatten()
                        .filter(|target| !immutable.contains(&target.path))
                        .ok_or(apply::Reason::Unavailable)?;
                    Ok((&target.path, target.text.bytes.as_ref()))
                }) else {
                    continue;
                };
                let edits: Edits = files
                    .into_iter()
                    .map(|(path, edits)| {
                        let edits = edits.into_iter().map(|edit| Edit {
                            span: Span {
                                start: edit.span.start,
                                end: edit.span.end,
                            },
                            text: edit.text.clone(),
                        });
                        (path.clone(), edits.collect())
                    })
                    .collect();
                if !edits.is_empty() {
                    offers.entry(origin.path.clone()).or_default().push(Offer {
                        primary,
                        code: diagnostic.rule.clone().unwrap_or_default(),
                        message: diagnostic.message.clone(),
                        description,
                        applicability: fix.applicability,
                        edits,
                    });
                }
            }
        }
    }
}

fn fits(bytes: &[u8], span: Span) -> bool {
    std::str::from_utf8(bytes)
        .is_ok_and(|text| text.get(span.start as usize..span.end as usize).is_some())
}

impl EditorSnapshot {
    pub(super) fn code_actions(
        &self,
        path: &Path,
        requested: Span,
        context: &Value,
        encoding: Encoding,
    ) -> Vec<Value> {
        let only = context["only"].as_array();
        let wanted = |kind: &str| {
            only.is_none_or(|kinds| kinds.iter().any(|entry| entry == kind || entry == ""))
        };
        let mut actions = Vec::new();
        if wanted("quickfix") {
            actions.extend(self.quickfix_actions(path, requested, context, encoding));
        }
        if wanted("source.fixAll") {
            actions.extend(self.source_fix_all(path, encoding));
        }
        actions
    }

    fn quickfix_actions(
        &self,
        path: &Path,
        requested: Span,
        context: &Value,
        encoding: Encoding,
    ) -> Vec<Value> {
        let requested_diagnostics = context["diagnostics"].as_array();
        self.fixes
            .get(path)
            .into_iter()
            .flatten()
            .filter_map(|offer| {
                if offer.primary.start > requested.end || requested.start > offer.primary.end {
                    return None;
                }
                let diagnostic = self.diagnostic_for(
                    path,
                    offer.primary,
                    &offer.code,
                    &offer.message,
                    encoding,
                )?;
                if requested_diagnostics.is_some_and(|rows| {
                    !rows.is_empty()
                        && !rows.iter().any(|row| {
                            ["data", "range", "code", "message"]
                                .iter()
                                .all(|key| row[key] == diagnostic[key])
                        })
                }) {
                    return None;
                }
                let preferred = offer.applicability == Applicability::Safe
                    && offer
                        .edits
                        .keys()
                        .all(|path| self.inputs.overlay.contains_key(path));
                let title = match offer.applicability {
                    Applicability::Safe => "Apply fix",
                    Applicability::Maybe => "Review suggested fix",
                    Applicability::Placeholder => "Insert placeholder",
                };
                Some(json!({
                    "title": match &offer.description {
                    Some(description) => format!("{title} ({description}) for {}", offer.code),
                    None => format!("{title} for {}", offer.code),
                },
                    "kind": "quickfix", "diagnostics": [diagnostic], "isPreferred": preferred,
                    "data": {"applicability": offer.applicability},
                    "edit": self.workspace_edit(&offer.edits, encoding)?,
                }))
            })
            .collect()
    }

    /// The one `source.fixAll` action of a document: every safe fix whose edits
    /// do not overlap a fix already taken, resolved through the one applier.
    fn source_fix_all(&self, path: &Path, encoding: Encoding) -> Option<Value> {
        let mut edits = Edits::new();
        let mut diagnostics = Vec::new();
        for offer in self.fixes.get(path).into_iter().flatten() {
            if offer.applicability != Applicability::Safe
                || offer.edits.iter().any(|(target, offered)| {
                    edits.get(target).is_some_and(|taken| {
                        offered.iter().any(|edit| {
                            taken.iter().any(|other| {
                                !(edit.span.start != other.span.start
                                    && (edit.span.end <= other.span.start
                                        || other.span.end <= edit.span.start))
                            })
                        })
                    })
                })
            {
                continue;
            }
            let Some(diagnostic) =
                self.diagnostic_for(path, offer.primary, &offer.code, &offer.message, encoding)
            else {
                continue;
            };
            for (target, offered) in &offer.edits {
                edits
                    .entry(target.clone())
                    .or_default()
                    .extend(offered.iter().cloned());
            }
            diagnostics.push(diagnostic);
        }
        let edit = self.workspace_edit(&edits, encoding)?;
        let count = diagnostics.len();
        (!diagnostics.is_empty()).then(|| {
            json!({
                "title": format!(
                    "Apply {count} safe {}",
                    if count == 1 { "fix" } else { "fixes" }
                ),
                "kind": "source.fixAll",
                "diagnostics": diagnostics,
                "edit": edit,
            })
        })
    }

    fn diagnostic_for(
        &self,
        path: &Path,
        primary: Span,
        code: &str,
        message: &str,
        encoding: Encoding,
    ) -> Option<Value> {
        let primary = range(self.origins.get(path)?, primary, encoding)?;
        let mut diagnostic = self
            .diagnostics
            .iter()
            .filter(|d| d.path() == path)
            .filter_map(|d| {
                d.lsp(&self.origins, encoding, |path| {
                    uri(path, &self.inputs.overlay)
                })
            })
            .find(|d| d["range"] == primary && d["code"] == code && d["message"] == message)?;
        diagnostic["data"] = json!({"generation": self.inputs.generation});
        Some(diagnostic)
    }
}
