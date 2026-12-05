//! Tool encoding of PROG-7 sites. Cached item-local anchors bind to current file bytes.
use super::*;
use hirsel_core_resolve::{CausalRole, ModulePath, Namespace, RefusalDetail};
use hirsel_core_syntax::Span;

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

#[derive(Clone, Debug, Serialize)]
pub struct SourceSite {
    /// The file: its path relative to the request's manifest, or without a
    /// manifest its module (`app@1/main`).
    pub module: String,
    pub span: Span,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub line_text: Option<String>,
    #[serde(skip)]
    pub(crate) request_file: bool,
}
impl SourceSite {
    fn new(module: String, span: Span, bytes: Option<&[u8]>, request_file: bool) -> Self {
        let (line, column, line_text) = bytes.map_or((None, None, None), |text| {
            let offset = (span.start as usize).min(text.len());
            let (line, column) = line_column(text, offset);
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
                Some(String::from_utf8_lossy(row).into_owned()),
            )
        });
        Self {
            module,
            span,
            line,
            column,
            line_text,
            request_file,
        }
    }

    fn render_named(&self) -> String {
        format!("{} {}..{}", self.module, self.span.start, self.span.end)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    Refusal,
    Gap,
    Resource,
}

/// Derive CLI explanation command and canonical spec URL from the shared rule catalog.
pub(crate) fn rule_guidance(rule: &str) -> (Option<String>, Option<String>) {
    hirsel_core_diag::rule(rule).map_or((None, None), |e| {
        (
            Some(format!("hirsel explain {}", e.id)),
            Some(crate::installation::spec_url_or_main(e.spec_file, e.anchor)),
        )
    })
}

#[derive(Debug, Serialize)]
pub struct DiagnosticCause {
    pub site: SourceSite,
    pub role: CausalRole,
}
#[derive(Serialize)]
pub struct Diagnostic<'a> {
    pub kind: DiagnosticKind,
    pub rule: &'a str,
    pub primary: SourceSite,
    pub causal: Vec<DiagnosticCause>,
    pub declared: Option<&'a str>,
    pub required: Option<&'a str>,
    pub message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explain: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec_url: Option<String>,
    pub fixes: Vec<Fix>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub available_members: Vec<AvailableMember>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    pub missing_patterns: &'a [String],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Applicability {
    Safe,
    Maybe,
    Placeholder,
}

#[derive(Debug, Serialize)]
pub struct AvailableMember {
    pub name: String,
    pub signature: String,
}

#[derive(Debug, Serialize)]
pub struct Fix {
    pub applicability: Applicability,
    pub edits: Vec<Edit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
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
            .map(|edit| edit.description(&location(edit)))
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

/// One replacement of a fix (docs/spec/diagnostics.md, "Fixes"): `old` is the
/// text the diagnosed source holds at `span`, and `text` replaces it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Edit {
    pub module: String,
    pub span: Span,
    pub old: String,
    pub text: String,
}
impl Edit {
    fn description(&self, location: &str) -> String {
        if self.text.is_empty() {
            format!("delete {} at {location}", snippet(&self.old))
        } else if self.span.is_empty() {
            format!("insert {} at {location}", snippet(&self.text))
        } else {
            format!(
                "replace {} at {location} with {}",
                snippet(&self.old),
                snippet(&self.text)
            )
        }
    }
}

fn snippet(text: &str) -> String {
    match text.char_indices().nth(64) {
        Some((end, _)) => format!("{:?}…", &text[..end]),
        None => format!("{text:?}"),
    }
}

#[derive(Serialize)]
pub struct IncompleteDiagnostic<'a> {
    pub kind: DiagnosticKind,
    pub primary: SourceSite,
    pub causal: Vec<DiagnosticCause>,
    pub message: &'a str,
}
/// A resource refusal (PROG-6) names no rule: only its site and the limit it passes.
#[derive(Serialize)]
pub struct ResourceDiagnostic<'a> {
    pub kind: DiagnosticKind,
    pub primary: SourceSite,
    pub message: &'a str,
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
        Ok(SourceSite::new(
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
            own.is_some(),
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
    pub fn machine_diagnostics(&self) -> io::Result<Vec<Diagnostic<'_>>> {
        self.diagnostics_for(self.diagnostics.iter())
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
        for cause in &refusal.causal {
            write!(
                text,
                "\n  {}: {}",
                cause.role.label(),
                self.render_site(&cause.site)?
            )
            .unwrap();
        }
        let (fixes, members) = self.suggestions(refusal)?;
        for suggestion in render_suggestions(&fixes, &members, |edit| {
            self.edit_file(edit).map_or_else(
                || edit.module.clone(),
                |file| {
                    self.diagnostic_paths.render_edit(
                        Path::new(&edit.module),
                        self.diagnostic_files.get(&file.file).map(PathBuf::as_path),
                        self.source_bytes(file),
                        edit.span,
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
                location.span,
            ),
            None => location.render_named(),
        })
    }
    pub fn diagnostics_for<'a>(
        &self,
        rows: impl IntoIterator<Item = &'a Refusal>,
    ) -> io::Result<Vec<Diagnostic<'a>>> {
        rows.into_iter()
            .map(|r| {
                let (fixes, available_members) = self.suggestions(r)?;
                let (explain, spec_url) = rule_guidance(&r.rule);
                Ok(Diagnostic {
                    kind: DiagnosticKind::Refusal,
                    rule: &r.rule,
                    primary: self.source_site(&r.primary)?,
                    causal: r
                        .causal
                        .iter()
                        .map(|c| {
                            Ok(DiagnosticCause {
                                site: self.source_site(&c.site)?,
                                role: c.role,
                            })
                        })
                        .collect::<io::Result<_>>()?,
                    declared: r.declared.as_deref(),
                    required: r.required.as_deref(),
                    message: &r.message,
                    explain,
                    spec_url,
                    fixes,
                    available_members,
                    missing_patterns: match r.detail.as_deref() {
                        Some(RefusalDetail::MissingPattern { pattern, .. }) => {
                            std::slice::from_ref(pattern)
                        }
                        _ => &[],
                    },
                })
            })
            .collect()
    }
    pub fn machine_incomplete(&self) -> io::Result<Vec<IncompleteDiagnostic<'_>>> {
        self.incomplete_for(self.incomplete.iter())
    }
    pub fn machine_resources(&self) -> io::Result<Vec<ResourceDiagnostic<'_>>> {
        self.resources_for(self.resources.iter())
    }
    pub fn resources_for<'a>(
        &self,
        rows: impl IntoIterator<Item = &'a ResourceRefusal>,
    ) -> io::Result<Vec<ResourceDiagnostic<'a>>> {
        rows.into_iter()
            .map(|r| {
                Ok(ResourceDiagnostic {
                    kind: DiagnosticKind::Resource,
                    primary: self.source_site(&r.primary)?,
                    message: &r.message,
                })
            })
            .collect()
    }
    pub fn incomplete_for<'a>(
        &self,
        rows: impl IntoIterator<Item = &'a Incomplete>,
    ) -> io::Result<Vec<IncompleteDiagnostic<'a>>> {
        rows.into_iter()
            .map(|g| {
                Ok(IncompleteDiagnostic {
                    kind: DiagnosticKind::Gap,
                    primary: self.source_site(&g.primary)?,
                    causal: g
                        .causal
                        .iter()
                        .map(|s| {
                            Ok(DiagnosticCause {
                                site: self.source_site(s)?,
                                role: CausalRole::DerivedHere,
                            })
                        })
                        .collect::<io::Result<_>>()?,
                    message: &g.message,
                })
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
                let old = self
                    .edit_file(edit)
                    .map(|file| self.source_bytes(file))
                    .and_then(|bytes| bytes.get(edit.span.start as usize..edit.span.end as usize))
                    .and_then(|bytes| std::str::from_utf8(bytes).ok());
                old.is_some_and(|old| {
                    edit.old = old.to_owned();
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

        if r.rule == "LANG-5"
            && r.message
                .starts_with("subject cannot end in an unparenthesized block")
        {
            // A syntax refusal's span is the whole subject, in file bytes.
            let module = source_name(file.name.as_deref(), &self.index.module_path(file.module));
            let at = |offset: u32, text: &str| Edit {
                module: module.clone(),
                span: Span {
                    start: base + offset,
                    end: base + offset,
                },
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
                        span: Span {
                            start: base + call.start,
                            end: base + call.end,
                        },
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
                span: Span {
                    start: base + span.start,
                    end: base + span.end,
                },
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
        let disk_path = (*on_disk && site.request_file).then_some(path.as_path());
        self.paths.render_span(path, disk_path, text, site.span)
    }

    pub fn render_edit(&self, edit: &Edit) -> String {
        let Some((_, path, on_disk, text)) =
            self.files.iter().find(|(name, ..)| *name == edit.module)
        else {
            return edit.module.clone();
        };
        self.paths
            .render_edit(path, on_disk.then_some(path), text, edit.span)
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
