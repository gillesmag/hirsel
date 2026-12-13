use super::diagnostics::{InputOrigins, uri};
use super::documents::{Encoding, file_path};
use super::rename::{Edit, Edits};
use super::snapshot::EditorSnapshot;
use hirsel_core_driver::diagnostics::{Applicability, apply, source_name, verify};
use hirsel_core_driver::editor_cache::Cache;
use hirsel_core_driver::{CheckProduct, CheckRequest, Driver};
use hirsel_core_syntax::Span;
use hirsel_envelope::Verified;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn description(fix: &hirsel_core_driver::Fix) -> String {
    let Some(edit) = fix.edits.first() else {
        return "Apply fix".into();
    };
    let preview = |text: &str| {
        let short: String = text.chars().take(40).collect();
        if short.len() < text.len() {
            format!("{short:?}…")
        } else {
            format!("{short:?}")
        }
    };
    let change = match (edit.old.is_empty(), edit.text.is_empty()) {
        (true, _) => format!("Insert {}", preview(&edit.text)),
        (_, true) => format!("Delete {}", preview(&edit.old)),
        _ => format!(
            "Replace {} with {}",
            preview(&edit.old),
            preview(&edit.text)
        ),
    };
    let mut description = change;
    if fix.edits.len() > 1 {
        description.push_str(&format!(" and {} more edits", fix.edits.len() - 1));
    }
    if let Some(signature) = &fix.signature {
        description.push_str(&format!(" ({signature})"));
    }
    description
}

/// The graph, diagnostic row and original fix ordinal.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct OfferId(pub usize, pub usize, pub usize);

pub(super) type Verdicts = BTreeMap<OfferId, (Verified, bool)>;

pub(super) struct Proposals {
    pub(super) graph: usize,
    pub(super) request: CheckRequest,
    pub(super) product: Arc<CheckProduct>,
}

pub(super) struct Offer {
    id: OfferId,
    primary: Span,
    code: String,
    message: String,
    description: String,
    applicability: Applicability,
    edits: Edits,
}

pub(super) fn collect(
    product: &CheckProduct,
    origins: &InputOrigins,
    wanted: &BTreeSet<PathBuf>,
    immutable: &BTreeSet<PathBuf>,
    offers: &mut BTreeMap<PathBuf, Vec<Offer>>,
    graph: usize,
) -> bool {
    let mut has_maybe = false;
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
    for (row, refusal) in product.diagnostics.iter().enumerate() {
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
            for (index, fix) in diagnostic.fixes.into_iter().enumerate() {
                let description = description(&fix);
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
                    has_maybe |= fix.applicability == Applicability::Maybe;
                    offers.entry(origin.path.clone()).or_default().push(Offer {
                        id: OfferId(graph, row, index),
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
    has_maybe
}

pub(super) fn verify(
    proposals: Vec<Proposals>,
    driver: &mut Driver,
    cache: &Cache,
    obsolete: impl Fn() -> bool,
) -> Verdicts {
    let mut verdicts = Verdicts::new();
    let mut budget = verify::Budget {
        probes: 16,
        obsolete: &obsolete,
        pass: verify::Pass::Candidates,
    };
    let mut work = proposals
        .into_iter()
        .take_while(|_| !obsolete())
        .map(|proposal| {
            let rows = verify::rows(&proposal.product);
            (proposal, rows)
        })
        .collect::<Vec<_>>();
    for pass in [verify::Pass::Candidates, verify::Pass::Singles] {
        budget.pass = pass;
        for (proposal, rows) in &mut work {
            if budget.probes == 0 || obsolete() {
                break;
            }
            if let Ok(rows) = rows {
                let _ = driver.verify(
                    &proposal.request,
                    &proposal.product,
                    rows,
                    Some(cache.parse_cache()),
                    &mut budget,
                );
            }
        }
    }
    if obsolete() {
        return verdicts;
    }
    for (proposal, rows) in work {
        let Ok(rows) = rows else { continue };
        for (row, diagnostic) in rows.into_iter().enumerate() {
            let sole = apply::sole_clean(&diagnostic.fixes);
            for (index, fix) in diagnostic.fixes.iter().enumerate() {
                if let Some(verdict) = &fix.verified {
                    let preferred = sole.is_some_and(|chosen| std::ptr::eq(chosen, fix));
                    verdicts.insert(
                        OfferId(proposal.graph, row, index),
                        (verdict.clone(), preferred),
                    );
                }
            }
        }
    }
    verdicts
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
        defer_edits: bool,
    ) -> Vec<Value> {
        let only = context["only"].as_array();
        let wanted = |kind: &str| {
            only.is_none_or(|kinds| kinds.iter().any(|entry| entry == kind || entry == ""))
        };
        let mut actions = Vec::new();
        if wanted("quickfix") {
            actions.extend(self.quickfix_actions(path, requested, context, encoding, defer_edits));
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
        defer_edits: bool,
    ) -> Vec<Value> {
        let requested_diagnostics = context["diagnostics"].as_array();
        let mut actions = self
            .fixes
            .get(path)
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(index, offer)| {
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
                let verdict = self.verdicts.get(&offer.id);
                let preferred = (offer.applicability == Applicability::Safe
                    || verdict.is_some_and(|(_, sole)| *sole))
                    && offer
                        .edits
                        .keys()
                        .all(|path| self.inputs.overlay.contains_key(path));
                let mut title = format!("{} ({})", offer.description, offer.code);
                let order = match verdict {
                    Some((verdict, _)) if verdict.clean() => {
                        title.push_str(" ✓ compiles");
                        0
                    }
                    Some((verdict, _)) => {
                        if let Some(first) = verdict.introduced.first() {
                            title.push_str(" ✗ adds ");
                            title.push_str(first.rule.as_deref().unwrap_or("a diagnostic"));
                        } else {
                            title.push_str(" ✗ still reports ");
                            title.push_str(&offer.code);
                        }
                        2
                    }
                    None => 1,
                };
                let mut action = json!({
                    "title": title,
                    "kind": "quickfix", "diagnostics": [diagnostic], "isPreferred": preferred,
                    "data": {"applicability": offer.applicability},
                });
                if let Some((verdict, _)) = verdict {
                    action["data"]["verified"] = json!(verdict);
                }
                if defer_edits {
                    if !offer.edits.keys().all(|target| self.inputs.owns(target)) {
                        return None;
                    }
                    action["data"]["fix"] = json!({
                        "uri": uri(path, &self.inputs.overlay),
                        "index": index,
                        "generation": self.inputs.generation,
                    });
                } else {
                    action["edit"] = self.workspace_edit(&offer.edits, encoding)?;
                }
                Some((order, action))
            })
            .collect::<Vec<_>>();
        actions.sort_by_key(|(order, _)| *order);
        actions.into_iter().map(|(_, action)| action).collect()
    }

    pub(super) fn resolve_code_action(&self, action: &Value, encoding: Encoding) -> Option<Value> {
        let data = action.pointer("/data/fix")?;
        if data["generation"].as_u64()? != self.inputs.generation {
            return None;
        }
        let path = file_path(data["uri"].as_str()?)?;
        let index = usize::try_from(data["index"].as_u64()?).ok()?;
        let offer = self.fixes.get(&path)?.get(index)?;
        let mut action = action.clone();
        action["edit"] = self.workspace_edit(&offer.edits, encoding)?;
        Some(action)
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
        self.diagnostics
            .iter()
            .find(|d| d.matches_offer(path, primary, code, message))?
            .lsp(self, encoding)
    }
}
