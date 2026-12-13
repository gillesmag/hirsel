use super::{
    Diagnostic, Selection, Span,
    sink::{Projection, Sink},
};
use crate::{CheckProduct, CheckRequest, Driver, Meter, PackageProduct};
use hirsel_core_eval::eval_host::{EvalStatus, run_eval};
use hirsel_core_ids::{CompilerIdentity, DefPath, PackageId};
use hirsel_core_resolve::{CapturedSource, ModuleSource, PackageManifest};
use hirsel_core_syntax::{NodeKind, ParseMode, Symbols, parse};
use hirsel_data::quote;
use std::path::Path;

pub struct Evaluator {
    driver: Driver,
    image: std::sync::Arc<crate::CoreImage>,
    store: std::path::PathBuf,
    pub(super) compiler: CompilerIdentity,
}

fn diagnostic(product: &CheckProduct, site: &Span) -> Diagnostic {
    let mut error = site.error("APP-CHECK", "composition refused");
    if let Some(d) = product
        .machine_diagnostics()
        .ok()
        .and_then(|d| d.into_iter().next())
    {
        error.category = d.rule.unwrap_or_else(|| "APP-CHECK".into());
        error.message = d.message;
        if let Some(s) = d.primary {
            if !s.module.is_empty() {
                error.sites[0].source = s.module.into();
            }
            error.sites[0].line = s.line.unwrap_or(1) as u32;
            error.sites[0].column = s.column.unwrap_or(1) as u32;
            error.sites[0].start = s.span.start;
            error.sites[0].end = s.span.end;
        }
    }
    error
}

fn captured(file: &Path, module: &str, source: String, signatures: bool) -> ModuleSource {
    let mut unit = ModuleSource::disk(file.into(), vec![module.into()], signatures);
    unit.captured = Some(CapturedSource {
        on_disk: false,
        bytes: source.into_bytes().into(),
        name: Some(file.to_string_lossy().into_owned()),
        test: false,
    });
    unit
}

fn location(path: &Path, text: &str, start: u32, end: u32) -> Span {
    let before = &text[..start as usize];
    Span {
        source: path.into(),
        line: before.bytes().filter(|&b| b == b'\n').count() as u32 + 1,
        column: before.rsplit('\n').next().unwrap().chars().count() as u32 + 1,
        start,
        end,
    }
}

pub(super) struct Source {
    pub unit: ModuleSource,
    pub sites: Vec<Span>,
    pub referenced_roots: std::collections::BTreeSet<String>,
}

pub(super) fn composition(
    path: &Path,
    text: &str,
    explicit: bool,
) -> Result<Option<Source>, Diagnostic> {
    let parsed = parse(text, ParseMode::Source, &mut Symbols::default());
    let syntax = &parsed.syntax;
    let tree = &syntax.tree;
    let mut entries = syntax.items().filter(|item| {
        let node = tree.node(item.root);
        node.kind == NodeKind::Function
            && node
                .token
                .is_some_and(|t| tree.token_text(text, t) == "compose")
    });
    let Some(entry) = entries.next() else {
        if explicit && parsed.diagnostics.is_empty() {
            return Ok(None);
        }
        return Err(
            location(path, text, 0, 0).error("APP-ENTRY", "expected pub fn compose() -> app.App")
        );
    };
    let site = location(path, text, entry.file_offset, entry.range.end);
    let modifiers = tree.children(entry.root);
    if entries.next().is_some()
        || !modifiers
            .iter()
            .any(|&id| tree.node(id).kind == NodeKind::Public)
        || modifiers.iter().any(|&id| match tree.node(id).kind {
            NodeKind::Parameters => !tree.children(id).is_empty(),
            NodeKind::Waits | NodeKind::Generics => true,
            _ => false,
        })
    {
        return Err(site.error(
            "APP-ENTRY",
            "expected one non-waiting pub fn compose() -> app.App",
        ));
    }
    let mut sites = vec![site];
    // Wrap constructor expressions, not list positions. A helper may run repeatedly,
    // conditionally, or in a different order than its declarations appear in source.
    let mut edits = Vec::new();
    for item in syntax.items() {
        for n in item.range.nodes.clone() {
            let node = &tree.nodes[n as usize];
            if node.kind != NodeKind::Call {
                continue;
            }
            let Some(&head) = tree.children(hirsel_core_syntax::NodeId(n)).first() else {
                continue;
            };
            let head = tree.node(head).origin.span;
            let name = &text
                [(head.start + item.file_offset) as usize..(head.end + item.file_offset) as usize];
            if !matches!(
                name,
                "app.entry"
                    | "app.host"
                    | "app.local"
                    | "app.default"
                    | "app.job"
                    | "app.bundle"
                    | "app.assets"
                    | "app.optional"
                    | "app.require"
                    | "app.expose"
                    | "app.argument"
                    | "app.sdk"
                    | "app.workdir"
                    | "app.tool"
                    | "app.class"
                    | "app.placement"
                    | "app.limits"
                    | "app.grants"
                    | "app.program_grants"
                    | "app.root_limit"
                    | "app.program_root_limit"
                    | "app.template_root_limit"
                    | "app.policy"
                    | "app.retention"
                    | "app.readiness"
                    | "app.place_assets"
                    | "app.private_env"
                    | "app.template_sdk"
                    | "app.template_sdk_from"
                    | "app.sdk_protocol"
                    | "app.local_program"
                    | "app.route_tool"
                    | "app.program_argument"
                    | "app.program_input"
                    | "http.publish"
                    | "http.private_path"
                    | "turn.publish"
            ) {
                continue;
            }
            let start = item.file_offset + node.origin.span.start;
            let end = item.file_offset + node.origin.span.end;
            edits.push((start, "std.app.located(".to_string()));
            edits.push((end, format!(", {}u64)", sites.len())));
            sites.push(location(path, text, start, end));
        }
    }
    // The isolated composition prelude imports these three std modules by their short names.
    // Qualify syntax paths only, preserving literals, comments and other packages' paths.
    let mut referenced_roots = std::collections::BTreeSet::new();
    for node in &tree.nodes {
        if !matches!(node.kind, NodeKind::Path | NodeKind::TypePath) {
            continue;
        }
        let mut tokens = tree.tokens
            [node.origin.tokens.start as usize..node.origin.tokens.end as usize]
            .iter()
            .filter(|t| !t.kind.is_trivia());
        let Some(first) = tokens.next() else { continue };
        let spelling =
            |t: &hirsel_core_syntax::Token| &text[t.span.start as usize..t.span.end as usize];
        if tokens.next().is_some_and(|t| spelling(t) == ".") {
            let root = spelling(first);
            if matches!(root, "app" | "http" | "turn") {
                edits.push((first.span.start, "std.".to_string()));
            } else if !matches!(root, "std" | "core") {
                referenced_roots.insert(root.to_owned());
            }
        }
    }
    edits.sort_by_key(|e| e.0);
    let mut source = String::new();
    let mut at = 0;
    for (pos, edit) in edits {
        source.push_str(&text[at..pos as usize]);
        source.push_str(&edit);
        at = pos as usize;
    }
    source.push_str(&text[at..]);
    Ok(Some(Source {
        unit: captured(path, "composition", source, false),
        sites,
        referenced_roots,
    }))
}

impl Evaluator {
    pub fn new(compiler: CompilerIdentity, store: &Path) -> std::io::Result<Self> {
        let image = PackageProduct::bundled_std(compiler, store, &mut Meter::new(false))?.image;
        Ok(Self {
            driver: Driver::new(compiler),
            image,
            store: store.into(),
            compiler,
        })
    }

    pub(super) fn evaluate(
        &mut self,
        source: &Source,
        selection: &Selection,
        mut helpers: Vec<PackageManifest>,
    ) -> Result<Projection, Diagnostic> {
        let site = &source.sites[0];
        let error = |e: std::io::Error| site.error("APP-CHECK", e.to_string());
        let mut request = CheckRequest::library_request(None, &self.store).map_err(error)?;
        let head = PackageId::v1("local/composition");
        let members = selection
            .members
            .iter()
            .map(|k| quote(k))
            .collect::<Vec<_>>()
            .join(",");
        let attached = selection
            .attached
            .iter()
            .map(|a| {
                format!(
                    "std.app.Attachment(key: {}, slot: {}, protocol: std.app.{:?})",
                    quote(&a.key),
                    quote(&a.slot),
                    a.protocol
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let wrapper = format!(
            "fn receive(_value: std.app.Projection) {{}}\npub fn evaluate() {{\n    let value: std.app.App = composition.compose()\n    receive(std.app.project(value, std.app.Selection(command: std.app.{:?}, members: [{members}], attached: [{attached}], disconnected: {}, offline: {})))\n}}\n",
            selection.command, selection.disconnected, selection.offline
        );
        let mut dependencies = vec![crate::package("core"), crate::package("std")];
        dependencies.extend(helpers.iter().map(|p| p.package.clone()));
        request.inputs.packages.append(&mut helpers);
        request.inputs.packages.push(PackageManifest {
            package: head,
            comptime: Default::default(),
            dependencies,
            namespace: None,
            toolchain: false,
            sources: vec![
                source.unit.clone(),
                captured(Path::new("adapter.hirsel"), "adapter", wrapper, true),
            ],
        });
        request.use_image(self.image.clone()).map_err(error)?;
        let checked = self
            .driver
            .check(request, &mut Meter::new(false))
            .map_err(|e| {
                if let Some(r) = e
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<crate::checked::RejectedCheck>())
                {
                    diagnostic(&r.product, site)
                } else {
                    error(e)
                }
            })?;
        if !checked.accepted() {
            return Err(diagnostic(&checked, site));
        }
        let entry = DefPath::from_full("local/composition@1/adapter/evaluate").unwrap();
        let def = DefPath::from_full("local/composition@1/adapter/receive").unwrap();
        let (module, func) = checked
            .eval_code(&entry, crate::host::HOST_TARGET.into(), &[&def.to_string()])
            .map_err(|e| site.error("APP-ADMIT", format!("pure composition refused: {e:?}")))?;
        let mut sink = Sink { def, result: None };
        let outcome = run_eval(module, func, 16_777_216, 64 << 20, 1024, &mut sink);
        if outcome.status != EvalStatus::Returned {
            return Err(site.error(
                "APP-EVAL",
                match outcome.status {
                    EvalStatus::OutOfTime => "compose exceeded its step limit",
                    EvalStatus::Capacity | EvalStatus::HostMemory => {
                        "compose exceeded its byte limit"
                    }
                    EvalStatus::Activations => "compose exceeded its activation limit",
                    _ => "composition failed or returned an invalid projection",
                },
            ));
        }
        let result = sink
            .result
            .ok_or_else(|| site.error("APP-EVAL", "no composition result"))?;
        if !result.error.is_empty() {
            let mut d = site.error("APP-RESOLVE", &result.error);
            d.sites.clear();
            for index in [result.first, result.second] {
                if let Some((r, origin)) = result.rows.get(index) {
                    if d.sites.is_empty() {
                        d.key = r.key.clone();
                        d.slot = r.slot.clone()
                    }
                    d.sites
                        .push(source.sites.get(*origin).unwrap_or(site).clone());
                }
            }
            if d.sites.is_empty() {
                d.sites.push(site.clone())
            }
            if !result.selected.is_empty() {
                d.message
                    .push_str(&format!(" ({})", result.selected.join(", ")))
            }
            return Err(d);
        }
        Ok(result)
    }
}
