//! Tool encoding of PROG-7 sites. Cached item-local anchors bind to current file bytes.
use super::*;
use hirsel_core_resolve::{CausalRole, ModulePath, Namespace, RefusalDetail};
use hirsel_core_syntax::Span;
pub use hirsel_envelope::{
    Applicability, AvailableMember, Diagnostic, DiagnosticKind, DiagnosticSeverity, Edit,
    ExplainRef, Fix, RefusalCode, RepairFact, SecondaryRole, SecondarySpan, SourceSite,
};

pub mod apply;
mod name_candidates;
pub use name_candidates::spelling_distance;
mod ownership_fixes;
mod refusal_fixes;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Incomplete {
    pub primary: Site,
    pub causal: Vec<Site>,
    pub message: String,
}

/// The implementation's resource refusal (PROG-6): a parser, resolver, layout or
/// instance-collection limit is exceeded. It names no rule and is neither a rule
/// refusal nor an unbuilt construct; the message names the amount and the limit.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceRefusal {
    pub primary: Site,
    pub message: String,
}

pub(crate) fn env_span(span: Span) -> hirsel_envelope::Span {
    hirsel_envelope::Span {
        start: span.start,
        end: span.end,
    }
}

pub(crate) fn syntax_span(span: hirsel_envelope::Span) -> Span {
    Span {
        start: span.start,
        end: span.end,
    }
}

pub(crate) fn causal_to_secondary(role: CausalRole) -> SecondaryRole {
    match role {
        CausalRole::DeclaredHere => SecondaryRole::DeclaredHere,
        CausalRole::ConflictsHere => SecondaryRole::ConflictsHere,
        CausalRole::MovedHere => SecondaryRole::MovedHere,
        CausalRole::ViewedHere => SecondaryRole::ViewedHere,
        CausalRole::LentMutHere => SecondaryRole::LentMutHere,
        CausalRole::ReservedHere => SecondaryRole::ReservedHere,
        CausalRole::OpenedHere => SecondaryRole::OpenedHere,
        CausalRole::DerivedHere => SecondaryRole::DerivedHere,
    }
}

pub(crate) fn secondary_to_causal(role: SecondaryRole) -> CausalRole {
    match role {
        SecondaryRole::DeclaredHere => CausalRole::DeclaredHere,
        SecondaryRole::ConflictsHere => CausalRole::ConflictsHere,
        SecondaryRole::MovedHere => CausalRole::MovedHere,
        SecondaryRole::ViewedHere => CausalRole::ViewedHere,
        SecondaryRole::LentMutHere => CausalRole::LentMutHere,
        SecondaryRole::ReservedHere => CausalRole::ReservedHere,
        SecondaryRole::OpenedHere => CausalRole::OpenedHere,
        _ => CausalRole::DerivedHere,
    }
}

/// Locate a byte span in its source for a structured diagnostic.
pub fn new_source_site(module: String, span: Span, bytes: Option<&[u8]>) -> SourceSite {
    let (line, column, end_line, end_column, line_text) =
        bytes.map_or((None, None, None, None, None), |text| {
            let offset = (span.start as usize).min(text.len());
            let end_offset = (span.end as usize).min(text.len());
            let (line, column) = line_column(text, offset);
            let (end_line, end_column) = line_column(text, end_offset);
            let start = text[..offset]
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |n| n + 1);
            let end = text[offset..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(text.len(), |n| offset + n);
            let row = &text[start..end];
            let row = if end < text.len() {
                row.strip_suffix(b"\r").unwrap_or(row)
            } else {
                row
            };
            (
                Some(line),
                Some(column),
                Some(end_line),
                Some(end_column),
                Some(String::from_utf8_lossy(row).into_owned()),
            )
        });
    SourceSite {
        module,
        span: env_span(span),
        line,
        column,
        end_line,
        end_column,
        line_text,
    }
}

/// The source line a site names under its headline, then a caret at the column
/// the site reports. Indent copies tabs so a terminal that expands a tab in the
/// line expands the caret's indent the same way, and columns count scalars
/// exactly as `line_column` does. Unavailable and blank lines have no frame.
pub fn render_frame(site: &SourceSite) -> Option<String> {
    let line = site.line_text.as_deref()?;
    let line = line.trim_end_matches(['\r', '\n']);
    if line.trim().is_empty() {
        return None;
    }
    let column = site.column.unwrap_or(1).max(1);
    let mut indent = String::new();
    for ch in line.chars().take(column - 1) {
        indent.push(if ch == '\t' { '\t' } else { ' ' });
    }
    Some(format!("\n    {line}\n    {indent}^"))
}

pub fn render_suggestions(
    fixes: &[Fix],
    members: &[AvailableMember],
    location: impl Fn(&Edit) -> String,
) -> impl Iterator<Item = String> {
    let edits = fixes.iter().filter_map(move |fix| {
        if fix.edits.is_empty() {
            return None;
        }
        let description = fix
            .edits
            .iter()
            .map(|edit| ownership_fixes::edit_description(edit, &location(edit)))
            .collect::<Vec<_>>()
            .join("; ");
        Some(match &fix.signature {
            Some(signature) => format!("{description} ({signature})"),
            None => description,
        })
    });
    edits.chain(
        members
            .iter()
            .map(|member| format!("available: {}", member.signature)),
    )
}

/// Render a human-readable diagnostic block from a unified [`Diagnostic`] and source files.
pub fn render_diagnostic_text(sources: &SourceFiles, d: &Diagnostic) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let site = d.primary.as_ref().map(|s| sources.render(s));
    match (d.kind, site.as_deref(), d.rule.as_deref()) {
        (DiagnosticKind::Refusal, Some(site), Some(rule)) => {
            write!(out, "{site}: {rule} {}", d.message).unwrap();
        }
        (DiagnosticKind::Gap, Some(site), _) => {
            write!(out, "{site}: incomplete {}", d.message).unwrap();
        }
        (DiagnosticKind::Resource, Some(site), _) => {
            write!(out, "{site}: resource {}", d.message).unwrap();
        }
        (_, Some(site), _) => {
            write!(out, "{site}: {}", d.message).unwrap();
        }
        (_, None, Some(rule)) => {
            write!(out, "{rule}: {}", d.message).unwrap();
        }
        (_, None, None) => {
            out.push_str(&d.message);
        }
    }
    if let Some(primary) = &d.primary
        && let Some(frame) = render_frame(primary)
    {
        out.push_str(&frame);
    }
    for sec in &d.secondary {
        let site = sources.render(&sec.site);
        match sec.label.as_deref() {
            Some(label) => write!(out, "\n  {}: {site}  {label}", sec.role.label()).unwrap(),
            None => write!(out, "\n  {}: {site}", sec.role.label()).unwrap(),
        }
    }
    for suggestion in render_suggestions(&d.fixes, &d.available_members, |edit| {
        sources.render_edit(edit)
    }) {
        write!(out, "\n  {suggestion}").unwrap();
    }
    if let Some(explain) = &d.explain {
        write!(out, "\n  hint: {}", explain.command).unwrap();
    }
    out
}

impl CheckProduct {
    pub fn source_site(&self, site: &Site) -> io::Result<SourceSite> {
        hirsel_core_ids::published::catch_io(|| self.source_site_inner(site))
    }
    fn source_site_inner(&self, site: &Site) -> io::Result<SourceSite> {
        let own = site
            .source
            .and_then(|source| self.files.iter().find(|f| f.file == source));
        let (base, name, image_source) = if let Some(file) = own {
            let base = file
                .syntax
                .items
                .get(site.item as usize)
                .map_or(0, |i| i.file_offset);
            (base, file.name.clone(), None)
        } else if let (Some(image), Some(at)) = (&self.image, item_at(site)) {
            let (name, source) = image.source_file(at.0)?;
            (image.file_offset(at)?, name, Some(source))
        } else {
            (0, None, None)
        };
        let bytes = own
            .map(|f| self.source_bytes(f))
            .or_else(|| image_source.as_deref().map(str::as_bytes));
        let id = self.index.module_path(site.module);
        Ok(new_source_site(
            name.unwrap_or_else(|| {
                format!(
                    "{}@{}/{}",
                    id.package.name,
                    id.package.version,
                    id.modules.join("/")
                )
            }),
            Span {
                start: base + site.span.start,
                end: base + site.span.end,
            },
            bytes,
        ))
    }
    /// The one-based line and scalar column of a span's start and of its end in
    /// the request file named `file`, as `hirsel check` names it.
    pub fn span_positions(&self, file: &str, span: Span) -> Option<[usize; 4]> {
        let f = self
            .files
            .iter()
            .find(|f| f.name.as_deref() == Some(file))?;
        let text = self.source_bytes(f);
        let (line, column) = line_column(text, span.start as usize);
        let (end_line, end_column) = line_column(text, span.end as usize);
        Some([line, column, end_line, end_column])
    }
    fn source_bytes<'a>(&'a self, file: &'a FileProduct) -> &'a [u8] {
        self.unparsed_sources
            .iter()
            .find_map(|(id, bytes)| (*id == file.file).then_some(bytes.as_ref()))
            .unwrap_or(file.syntax.source.as_bytes())
    }
    pub fn machine_diagnostics(&self) -> io::Result<Vec<Diagnostic>> {
        self.diagnostics_for(self.diagnostics.iter())
    }
    pub fn all_machine_diagnostics(&self) -> io::Result<Vec<Diagnostic>> {
        let mut out = self.machine_diagnostics()?;
        out.extend(self.machine_incomplete()?);
        out.extend(self.machine_resources()?);
        Ok(out)
    }
    pub fn render_refusal(&self, refusal: &Refusal) -> io::Result<String> {
        use std::fmt::Write;

        let mut text = headline(
            &self.render_site(&refusal.primary)?,
            &refusal.rule,
            &refusal.message,
        );
        if let Some(frame) = render_frame(&self.source_site(&refusal.primary)?) {
            text.push_str(&frame);
        }
        let callee_site = refusal.callee.as_deref().and_then(|callee| {
            self.headers
                .get(&callee.path)
                .map(|header| (header.site, callee.signature.as_str()))
        });
        for cause in &refusal.causal {
            let rendered_site = self.render_site(&cause.site)?;
            if let Some((site, signature)) = callee_site
                && cause.role == CausalRole::DeclaredHere
                && cause.site == site
            {
                write!(
                    text,
                    "\n  {}: {rendered_site}  {signature}",
                    cause.role.label()
                )
                .unwrap();
            } else {
                write!(text, "\n  {}: {rendered_site}", cause.role.label()).unwrap();
            }
        }
        self.render_manifest_secondary(&mut text, refusal);
        let (fixes, members) = self.suggestions(refusal)?;
        for suggestion in render_suggestions(&fixes, &members, |edit| {
            self.edit_file(edit).map_or_else(
                || self.render_manifest_edit(edit),
                |file| {
                    self.diagnostic_paths.render_edit(
                        Path::new(&edit.module),
                        self.diagnostic_files.get(&file.file).map(PathBuf::as_path),
                        self.source_bytes(file),
                        syntax_span(edit.span),
                    )
                },
            )
        }) {
            write!(text, "\n  {suggestion}").unwrap();
        }
        if hirsel_core_diag::rule(&refusal.rule).is_some() {
            write!(text, "\n  hint: hirsel explain {}", refusal.rule).unwrap();
        }
        Ok(text)
    }
    pub fn render_site(&self, site: &Site) -> io::Result<String> {
        let location = self.source_site(site)?;
        let file = site
            .source
            .and_then(|source| self.files.iter().find(|f| f.file == source));
        Ok(match file {
            Some(file) => self.diagnostic_paths.render_span(
                Path::new(&location.module),
                self.diagnostic_files.get(&file.file).map(PathBuf::as_path),
                self.source_bytes(file),
                syntax_span(location.span),
            ),
            None => location.render_named(),
        })
    }
    pub fn diagnostics_for<'a>(
        &self,
        rows: impl IntoIterator<Item = &'a Refusal>,
    ) -> io::Result<Vec<Diagnostic>> {
        rows.into_iter()
            .map(|r| {
                let (fixes, available_members) = self.suggestions(r)?;
                let mut diag = Diagnostic::error(
                    DiagnosticKind::Refusal,
                    RefusalCode::CheckRefused,
                    r.message.clone(),
                );
                diag.rule = Some(r.rule.clone());
                hirsel_core_diag::enrich(&mut diag, crate::installation::spec_url_or_main);
                diag.primary = Some(self.source_site(&r.primary)?);
                let callee_site = r.callee.as_deref().and_then(|callee| {
                    self.headers
                        .get(&callee.path)
                        .map(|header| (header.site, callee.signature.as_str()))
                });
                diag.secondary = r
                    .causal
                    .iter()
                    .map(|c| {
                        let label = callee_site
                            .filter(|(site, _)| {
                                c.role == CausalRole::DeclaredHere && c.site == *site
                            })
                            .map(|(_, signature)| signature.to_owned());
                        Ok(SecondarySpan {
                            site: self.source_site(&c.site)?,
                            role: causal_to_secondary(c.role),
                            label,
                        })
                    })
                    .collect::<io::Result<_>>()?;
                if let Some(sec) = crate::grant_check::manifest_secondary(self, r) {
                    diag.secondary.push(sec);
                }
                diag.declared = r.declared.clone();
                diag.required = r.required.clone();
                diag.repair = self.repair_fact(r, diag.primary.as_ref());
                diag.fixes = fixes;
                diag.available_members = available_members;
                diag.missing_patterns = match r.detail.as_deref() {
                    Some(RefusalDetail::MissingPattern { pattern, .. }) => vec![pattern.clone()],
                    _ => Vec::new(),
                };
                diag.rendered = Some(self.render_refusal(r)?);
                Ok(diag)
            })
            .collect()
    }
    pub fn machine_incomplete(&self) -> io::Result<Vec<Diagnostic>> {
        self.incomplete_for(self.incomplete.iter())
    }
    pub fn machine_resources(&self) -> io::Result<Vec<Diagnostic>> {
        self.resources_for(self.resources.iter())
    }
    pub fn resources_for<'a>(
        &self,
        rows: impl IntoIterator<Item = &'a ResourceRefusal>,
    ) -> io::Result<Vec<Diagnostic>> {
        rows.into_iter()
            .map(|r| {
                let primary = self.source_site(&r.primary)?;
                let mut rendered =
                    format!("{}: resource {}", self.render_site(&r.primary)?, r.message);
                if let Some(frame) = render_frame(&primary) {
                    rendered.push_str(&frame);
                }
                let mut diag = Diagnostic::error(
                    DiagnosticKind::Resource,
                    RefusalCode::CompilerResourceRefused,
                    r.message.clone(),
                );
                diag.primary = Some(primary);
                diag.rendered = Some(rendered);
                Ok(diag)
            })
            .collect()
    }
    pub fn incomplete_for<'a>(
        &self,
        rows: impl IntoIterator<Item = &'a Incomplete>,
    ) -> io::Result<Vec<Diagnostic>> {
        use std::fmt::Write;
        rows.into_iter()
            .map(|g| {
                let primary = self.source_site(&g.primary)?;
                let mut rendered = format!(
                    "{}: incomplete {}",
                    self.render_site(&g.primary)?,
                    g.message
                );
                if let Some(frame) = render_frame(&primary) {
                    rendered.push_str(&frame);
                }
                let mut secondary = Vec::with_capacity(g.causal.len());
                for s in &g.causal {
                    let site = self.source_site(s)?;
                    write!(
                        rendered,
                        "\n  {}: {}",
                        SecondaryRole::DerivedHere.label(),
                        self.render_site(s)?
                    )
                    .unwrap();
                    secondary.push(SecondarySpan {
                        site,
                        role: SecondaryRole::DerivedHere,
                        label: None,
                    });
                }
                let mut diag = Diagnostic::error(
                    DiagnosticKind::Gap,
                    RefusalCode::CompilerGap,
                    g.message.clone(),
                );
                diag.primary = Some(primary);
                diag.secondary = secondary;
                diag.rendered = Some(rendered);
                Ok(diag)
            })
            .collect()
    }
}

impl crate::reuse::Keys {
    pub(crate) fn bind_body_refusal(&self, anchors: &BTreeMap<ItemAt, DefPath>, r: &mut Refusal) {
        self.bind_site(anchors, &mut r.primary);
        for cause in &mut r.causal {
            self.bind_site(anchors, &mut cause.site);
        }
        // A body record can survive an edit that moves another item's declaration.
        if let Some(RefusalDetail::DeclaredDefinition(path)) = r.detail.as_deref()
            && let Some(header) = self.headers.get(path)
        {
            r.causal
                .push(hirsel_core_resolve::Cause::declared(header.site));
        }
        if let Some(callee) = r.callee.as_deref()
            && let Some(header) = self.headers.get(&callee.path)
            && !r
                .causal
                .iter()
                .any(|c| c.role == CausalRole::DeclaredHere && c.site == header.site)
        {
            r.causal
                .push(hirsel_core_resolve::Cause::declared(header.site));
        }
    }
}

impl CheckProduct {
    fn suggestions(&self, refusal: &Refusal) -> io::Result<(Vec<Fix>, Vec<AvailableMember>)> {
        let (mut fixes, members) = if let Some(lookup) = refusal.unresolved.as_deref() {
            hirsel_core_ids::published::catch_io(|| self.name_candidates(refusal, lookup))?
        } else {
            (self.fixes(refusal)?, Vec::new())
        };
        // Every edit states the text it replaces. A fix that edits a source this
        // request did not read has no such text and is not a suggestion.
        fixes.retain_mut(|fix| {
            fix.edits.iter_mut().all(|edit| {
                let bytes = self.edit_bytes(edit);
                let old = bytes
                    .and_then(|bytes| bytes.get(edit.span.start as usize..edit.span.end as usize))
                    .and_then(|bytes| std::str::from_utf8(bytes).ok());
                old.is_some_and(|old| {
                    edit.old = old.to_owned();
                    if let Some(bytes) = bytes {
                        let (line, col) = line_column(bytes, edit.span.start as usize);
                        let (end_line, end_col) = line_column(bytes, edit.span.end as usize);
                        edit.line = Some(line);
                        edit.column = Some(col);
                        edit.end_line = Some(end_line);
                        edit.end_column = Some(end_col);
                    }
                    true
                })
            })
        });
        // `safe` names a diagnostic's single candidate; beside another fix the
        // choice is the author's.
        if let [_, _, ..] = fixes.as_slice() {
            for fix in &mut fixes {
                if fix.applicability == Applicability::Safe {
                    fix.applicability = Applicability::Maybe;
                }
            }
        }
        Ok((fixes, members))
    }

    fn edit_file(&self, edit: &Edit) -> Option<&FileProduct> {
        self.files.iter().map(Arc::as_ref).find(|file| {
            let module = self.index.module_path(file.module);
            source_name(file.name.as_deref(), &module) == edit.module
        })
    }

    fn fixes(&self, r: &Refusal) -> io::Result<Vec<Fix>> {
        if matches!(
            r.detail.as_deref(),
            Some(RefusalDetail::MissingGrant { .. })
        ) {
            return Ok(crate::grant_check::manifest_fixes(self, r));
        }
        let Some(file) = self.files.iter().find(|f| Some(f.file) == r.primary.source) else {
            return Ok(vec![]);
        };
        let base = file
            .syntax
            .items
            .get(r.primary.item as usize)
            .map_or(0, |item| item.file_offset);
        let source = file.syntax.text();
        let span_text =
            |span: Span| source.get((base + span.start) as usize..(base + span.end) as usize);

        if matches!(
            r.detail.as_deref(),
            Some(RefusalDetail::UnparenthesizedSubject)
        ) {
            // A syntax refusal's span is the whole subject, in file bytes.
            let module = source_name(file.name.as_deref(), &self.index.module_path(file.module));
            let at = |offset: u32, text: &str| Edit {
                module: module.clone(),
                span: hirsel_envelope::Span {
                    start: base + offset,
                    end: base + offset,
                },
                line: None,
                column: None,
                end_line: None,
                end_column: None,
                old: String::new(),
                text: text.to_owned(),
            };
            return Ok(vec![Fix {
                applicability: Applicability::Safe,
                signature: None,
                edits: vec![at(r.primary.span.start, "("), at(r.primary.span.end, ")")],
            }]);
        }
        if let Some(RefusalDetail::MethodEdit {
            names,
            receiver,
            callee_end,
            call,
            arity,
        }) = r.detail.as_deref()
        {
            let Some(receiver_text) = span_text(*receiver) else {
                return Ok(vec![]);
            };
            // Retain the argument list and any trivia after the member name.
            let start = (base + callee_end) as usize;
            let end = (base + call.end) as usize;
            let Some(open) = file.syntax.tree.tokens.iter().find(|t| {
                t.span.start as usize >= start && (t.span.end as usize) < end && !t.kind.is_trivia()
            }) else {
                return Ok(vec![]);
            };
            let rest = &source[open.span.end as usize..end];
            let between = &source[start..open.span.start as usize];
            let separator = if *arity == 0 { "" } else { ", " };
            let module = source_name(file.name.as_deref(), &self.index.module_path(file.module));
            return Ok(names
                .iter()
                .map(|name| Fix {
                    applicability: Applicability::Maybe,
                    signature: None,
                    edits: vec![Edit {
                        module: module.clone(),
                        span: hirsel_envelope::Span {
                            start: base + call.start,
                            end: base + call.end,
                        },
                        line: None,
                        column: None,
                        end_line: None,
                        end_column: None,
                        old: String::new(),
                        text: format!("{name}{between}({receiver_text}{separator}{rest}"),
                    }],
                })
                .collect());
        }
        let edit = if r.rule == "LANG-8"
            && r.declared.as_deref() == Some("waits")
            && r.required.as_deref() == Some("not waits")
            && span_text(r.primary.span) == Some("waits")
        {
            Some((Applicability::Safe, r.primary.span, String::new()))
        } else if let Some(RefusalDetail::MissingPattern { pattern, close }) = r.detail.as_deref() {
            let close = Span {
                start: close.start,
                end: close.start,
            };
            Some((
                Applicability::Placeholder,
                close,
                format!("\n    {pattern} => fail(\"TODO: handle missing case\"),\n"),
            ))
        } else if r.causal.iter().any(|c| c.role == CausalRole::OpenedHere)
            && let Some(close @ (")" | "]" | "}")) = r.required.as_deref()
        {
            let before = base + r.primary.span.start;
            let token = file.syntax.tree.tokens.iter().rev().find(|t| {
                t.span.end <= before
                    && !t.kind.is_trivia()
                    && !matches!(t.kind, hirsel_core_syntax::TokenKind::Eof)
            });
            token.and_then(|token| {
                let end = token.span.end;
                (r.declared.as_deref() == Some("end of file")
                    || source.get(end as usize..before as usize)?.contains('\n'))
                .then_some((
                    Applicability::Maybe,
                    Span {
                        start: end - base,
                        end: end - base,
                    },
                    close.to_owned(),
                ))
            })
        } else {
            None
        };
        let Some((applicability, span, text)) = edit else {
            return Ok(self.refusal_fixes(r, file));
        };
        let module = source_name(file.name.as_deref(), &self.index.module_path(file.module));
        Ok(vec![Fix {
            applicability,
            signature: None,
            edits: vec![Edit {
                module,
                span: hirsel_envelope::Span {
                    start: base + span.start,
                    end: base + span.end,
                },
                line: None,
                column: None,
                end_line: None,
                end_column: None,
                old: String::new(),
                text,
            }],
        }])
    }
}

pub fn source_name(name: Option<&str>, module: &ModulePath) -> String {
    name.map_or_else(
        || {
            format!(
                "{}@{}/{}",
                module.package.name,
                module.package.version,
                module.modules.join("/")
            )
        },
        str::to_owned,
    )
}

pub(crate) fn resolve_method_edits(program: &hirsel_core_front::Program<'_>, rows: &mut [Refusal]) {
    use hirsel_core_front::{Def, Mode, TyKind};

    let index = program.index;
    for row in rows {
        let Some(RefusalDetail::OpaqueMethod {
            receiver_type,
            receiver,
            member,
            call,
            arity,
        }) = row.detail.as_deref()
        else {
            continue;
        };
        let Some(source) = row
            .primary
            .source
            .and_then(|id| program.modules.iter().find(|m| m.source == id))
        else {
            continue;
        };
        let path = &receiver_type.0;
        let item = source.syntax.item(row.primary.item as usize);
        let name = &item.source_text()[member.start as usize..member.end as usize];
        // Core declares its prelude types together, with their operations in
        // modules named for the types (List in the prelude, list.len in list).
        let modules = if path.package.name_is("core") && path.modules == ["core"] {
            vec![path.name.to_ascii_lowercase()]
        } else {
            path.modules.clone()
        };
        let Some(module) = index.module_at(&path.package, &modules) else {
            continue;
        };
        // A member of the written name; with none, each member whose name qualifies
        // it: `s.len()` reads `string.byte_len(s)`.
        let in_module = |symbol| {
            index
                .members_named(row.primary.module, module, symbol, Namespace::Value, false)
                .next()
                .is_some()
        };
        let suffix = format!("_{name}");
        let symbols: Vec<_> = match index.symbols.find(name).filter(|&s| in_module(s)) {
            Some(symbol) => vec![symbol],
            None => index
                .member_names_in(module)
                .filter(|&symbol| index.symbols.text(symbol).ends_with(&suffix))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect(),
        };
        // The one visible function of that name in the receiver's module whose first
        // parameter views the receiver and whose arity fits the call.
        let fits = |symbol| {
            let mut members =
                index.members_named(row.primary.module, module, symbol, Namespace::Value, false);
            let id = members.next()?;
            if members.next().is_some()
                || !index.visible_from(index.get(id), row.primary.module)
                || index.get(id).site.module != module
            {
                return None;
            }
            let Some(Def::Fn(f)) = program.by_definition[id.0 as usize] else {
                return None;
            };
            let f = &program.fns[f as usize];
            let first = f.params.first()?;
            if f.params.len() != *arity + 1 || f.is_test || first.mode != Mode::View {
                return None;
            }
            let TyKind::Adt(d, types) = program.types.kind(first.ty) else {
                return None;
            };
            (&program.decls[d.index()].path == receiver_type
                && types.iter().enumerate().all(
                    |(i, ty)| matches!(program.types.kind(*ty), TyKind::Param(p) if *p as usize == i),
                ))
            .then(|| index.symbols.text(symbol).to_owned())
        };
        let mut members: Vec<String> = symbols.into_iter().filter_map(fits).collect();
        members.sort();
        members.truncate(3);
        if members.is_empty() {
            continue;
        }
        // Find a written module path from this request's visible module heads.
        let qualified = [false, true].into_iter().find_map(|package_head| {
            let names = if package_head {
                let mut qualified = vec![path.package.name.as_str()];
                qualified.extend(modules.iter().map(String::as_str));
                qualified
            } else {
                modules.iter().map(String::as_str).collect()
            };
            let head = index.symbols.find(names.first()?)?;
            let mut resolved = index.module_head(row.primary.module, head)?;
            for segment in &names[1..] {
                resolved = index.child(resolved, index.symbols.find(segment)?)?;
            }
            (resolved == module).then(|| names.join("."))
        });
        if let Some(qualifier) = qualified {
            row.detail = Some(Box::new(RefusalDetail::MethodEdit {
                names: members
                    .into_iter()
                    .map(|member| format!("{qualifier}.{member}"))
                    .collect(),
                receiver: *receiver,
                callee_end: member.end,
                call: *call,
                arity: *arity,
            }));
        }
    }
}

/// Terminal path policy, bound to the working directory of this request.
/// A relative input path already includes any package or member directory.
#[derive(Clone, Default)]
pub struct DiagnosticPaths(Option<PathBuf>);

impl DiagnosticPaths {
    pub fn from_env(json: bool) -> io::Result<Self> {
        match std::env::var_os("HIRSEL_DIAGNOSTIC_PATHS") {
            None => Ok(Self::default()),
            Some(value) if value == "absolute" && json => Ok(Self::default()),
            Some(value) if value == "absolute" => Ok(Self(Some(std::env::current_dir()?))),
            Some(_) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "HIRSEL_DIAGNOSTIC_PATHS must be unset or `absolute`",
            )),
        }
    }

    pub(crate) fn absolute(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn display(&self, label: &Path, disk_path: Option<&Path>) -> String {
        match (&self.0, disk_path) {
            (Some(root), Some(path)) => root.join(path).display().to_string(),
            _ => label.display().to_string(),
        }
    }

    pub fn render_span(
        &self,
        label: &Path,
        disk_path: Option<&Path>,
        text: &[u8],
        span: Span,
    ) -> String {
        let (line, column) = line_column(text, span.start as usize);
        let (end_line, end_column) = line_column(text, span.end as usize);
        let path = self.display(label, disk_path);
        if span.end <= span.start || (line, column) == (end_line, end_column) {
            format!("{path}:{line}:{column}")
        } else if line == end_line {
            format!("{path}:{line}:{column}-{end_column}")
        } else {
            format!("{path}:{line}:{column}-{end_line}:{end_column}")
        }
    }

    fn render_edit(
        &self,
        label: &Path,
        disk_path: Option<&Path>,
        text: &[u8],
        span: Span,
    ) -> String {
        let (line, column) = line_column(text, span.start as usize);
        format!("{}:{line}:{column}", self.display(label, disk_path))
    }
}

/// A refusal's first line: its primary site, rule code and message.
pub fn headline(site: &str, rule: &str, message: &str) -> String {
    format!("{site}: {rule} {message}")
}

/// Source snapshots used to render PROG-7 sites, including request record hits.
pub struct SourceFiles {
    paths: DiagnosticPaths,
    files: Vec<(String, PathBuf, bool, bytes::Bytes)>,
}

impl SourceFiles {
    pub fn of(request: &CheckRequest, paths: DiagnosticPaths) -> Self {
        let mut files = Vec::new();
        for package in &request.inputs.packages {
            for source in &package.sources {
                let Some(captured) = &source.captured else {
                    continue;
                };
                let name = captured.name.clone().unwrap_or_else(|| {
                    format!(
                        "{}@{}/{}",
                        package.package.name,
                        package.package.version,
                        source.modules.join("/")
                    )
                });
                files.push((
                    name,
                    source.file.clone(),
                    captured.on_disk,
                    captured.bytes.clone(),
                ));
            }
        }
        if let Some(dir) = &request.manifest {
            let path = dir.join(hirsel_pkg::package_dir::MANIFEST);
            if let Ok(raw) = std::fs::read(&path) {
                files.push((
                    hirsel_pkg::package_dir::MANIFEST.to_owned(),
                    path,
                    true,
                    bytes::Bytes::from(raw),
                ));
            }
        }
        Self { paths, files }
    }

    /// The disk path and checked bytes of the request file `module` names,
    /// when the request read it from a file its caller owns.
    pub fn disk_file(&self, module: &str) -> Option<(&Path, &[u8])> {
        self.files
            .iter()
            .find(|(name, _, on_disk, _)| *on_disk && name == module)
            .map(|(_, path, _, text)| (path.as_path(), text.as_ref()))
    }

    pub fn render(&self, site: &SourceSite) -> String {
        let Some((_, path, on_disk, text)) =
            self.files.iter().find(|(name, ..)| *name == site.module)
        else {
            return site.render_named();
        };
        let disk_path = (*on_disk && site.line.is_some()).then_some(path.as_path());
        self.paths
            .render_span(path, disk_path, text, syntax_span(site.span))
    }

    pub fn render_edit(&self, edit: &Edit) -> String {
        let Some((_, path, on_disk, text)) =
            self.files.iter().find(|(name, ..)| *name == edit.module)
        else {
            return edit.module.clone();
        };
        self.paths
            .render_edit(path, on_disk.then_some(path), text, syntax_span(edit.span))
    }
}

/// The 1-based line and column of byte `offset` (docs/spec/diagnostics.md,
/// "Terminal sites"). Lines end at LF; a CR immediately before that LF belongs
/// to the line end, not to a column. Columns count Unicode scalar values: every
/// byte except a UTF-8 continuation byte starts one, so an invalid byte counts
/// as one column.
pub fn line_column(text: &[u8], offset: usize) -> (usize, usize) {
    let prefix = &text[..offset.min(text.len())];
    let line_start = prefix
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |at| at + 1);
    let line = 1 + prefix.iter().filter(|&&b| b == b'\n').count();
    let mut columns = &prefix[line_start..];
    if columns.last() == Some(&b'\r') && text.get(prefix.len()) == Some(&b'\n') {
        columns = &columns[..columns.len() - 1];
    }
    let column = 1 + columns.iter().filter(|&&b| b & 0xc0 != 0x80).count();
    (line, column)
}

pub mod interface;

#[cfg(test)]
mod tests;
