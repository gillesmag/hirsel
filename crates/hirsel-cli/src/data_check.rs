//! The document check `hirsel data check` and the editor share
//! (HCFG-VALIDATE-1 tooling): which schema reads a document, the package
//! witness a registered root is built from, the report and the schema sites
//! hover and definition read.
use hirsel_config_schema::{Config, pkg_v1, product_v1, toolchain_v1, user_v1, workloads_v1};
use hirsel_core_driver::CheckProduct;
use hirsel_core_ids::DefPath;
use hirsel_core_syntax::{Item, NodeKind, ParseMode, Span, Symbols, TokenKind, lex, parse};
use hirsel_data::{Descriptor, Limits, Outcome, Report, Role};
use hirsel_pkg::package_content::{Id, Source};
use hirsel_pkg::package_workspace::{Member, Workspace};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// The `alias.Type` head a document opens with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DocumentRoot {
    pub(crate) alias: String,
    pub(crate) ty: String,
    pub(crate) span: Span,
}

impl fmt::Display for DocumentRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.alias, self.ty)
    }
}

/// The document's head, read lexically so an unfinished document keeps it.
pub(crate) fn document_root(bytes: &[u8]) -> Option<DocumentRoot> {
    if bytes.len() > Limits::default().input_bytes {
        return None;
    }
    let source = std::str::from_utf8(bytes).ok()?;
    let scanned = lex(source, &mut Symbols::default());
    let mut tokens = scanned
        .tokens
        .iter()
        .filter(|token| !token.kind.is_trivia());
    let (alias, dot, ty) = (tokens.next()?, tokens.next()?, tokens.next()?);
    if (alias.kind, dot.kind, ty.kind) != (TokenKind::Ident, TokenKind::Dot, TokenKind::Ident) {
        return None;
    }
    let text = |span: Span| source[span.start as usize..span.end as usize].to_owned();
    Some(DocumentRoot {
        alias: text(alias.span),
        ty: text(ty.span),
        span: Span {
            start: alias.span.start,
            end: ty.span.end,
        },
    })
}

/// Where a document's schema comes from.
pub(crate) enum Selection {
    /// Built-in roots: a fixed-role file's own, otherwise the whole catalog.
    BuiltIn(Vec<&'static Descriptor>),
    /// A root no built-in module owns, which a workspace package may register.
    Registered(DocumentRoot),
}

/// A fixed-role file keeps its built-in roots, and a document header never
/// shadows a built-in module.
pub(crate) fn select(path: &Path, root: Option<&DocumentRoot>) -> Selection {
    let role = match path.file_name().and_then(|name| name.to_str()) {
        Some(hirsel_pkg::package_dir::MANIFEST) => {
            vec![
                pkg_v1::Package::schema(),
                pkg_v1::Workspace::schema(),
                pkg_v1::Stack::schema(),
            ]
        }
        Some(hirsel_pkg::package_lock::NAME) => vec![pkg_v1::Lock::schema()],
        Some("config.hcfg") => vec![user_v1::Config::schema()],
        Some("product.hcfg") => vec![product_v1::Product::schema()],
        Some("toolchain-packages.hcfg") => vec![toolchain_v1::Packages::schema()],
        Some("workloads.hcfg") => vec![workloads_v1::Config::schema()],
        _ => {
            let catalog = hirsel_config_schema::catalog();
            return match root {
                Some(root) if !catalog.iter().any(|schema| schema.module() == root.alias) => {
                    Selection::Registered(root.clone())
                }
                _ => Selection::BuiltIn(catalog),
            };
        }
    };
    Selection::BuiltIn(role)
}

/// A root whose schema the workspace cannot name.
#[derive(Clone, Debug)]
pub(crate) enum Unresolved {
    Unknown(String),
    Ambiguous(String, Vec<String>),
    Inaccessible(String, String),
    Mismatched(String, String, String),
    NoWorkspace(String),
}

impl Unresolved {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Unknown(_) => "data.root.unknown",
            Self::Ambiguous(..) => "data.root.ambiguous",
            Self::Inaccessible(..) => "data.root.inaccessible",
            Self::Mismatched(..) => "data.root.mismatched",
            Self::NoWorkspace(_) => "data.root.no_workspace",
        }
    }
}

impl fmt::Display for Unresolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(root) => write!(
                f,
                "no built-in schema or workspace package registers document root {root}"
            ),
            Self::Ambiguous(root, packages) => write!(
                f,
                "document root {root} is registered by {}; select one with --package",
                packages.join(" and ")
            ),
            Self::Inaccessible(function, why) => {
                write!(f, "{function} cannot bind a document root: {why}")
            }
            Self::Mismatched(function, theirs, root) => {
                write!(f, "{function} witnesses {theirs}, not {root}")
            }
            Self::NoWorkspace(root) => write!(
                f,
                "document root {root} is not built in, and no workspace encloses this file to register it"
            ),
        }
    }
}

/// The package witness function that builds a document's schema.
#[derive(Clone, Debug)]
pub(crate) struct Binding {
    pub(crate) member: Id,
    pub(crate) function: DefPath,
}

/// The registration, or the explicit `--schema module.function`, that binds
/// `root` in `workspace`. `package` selects among owners; `here` is the
/// document, whose own package owns an explicit binding.
pub(crate) fn registration(
    workspace: &Workspace,
    root: &DocumentRoot,
    schema: Option<&str>,
    package: Option<&str>,
    here: &Path,
) -> Result<Binding, Unresolved> {
    let members: Vec<_> = workspace
        .members
        .iter()
        .filter(|(id, _)| package.is_none_or(|name| id.name == name || id.to_string() == name))
        .collect();
    let names = |members: &[(&Id, &Member)]| members.iter().map(|(id, _)| id.to_string()).collect();
    if let Some(schema) = schema {
        let owners: Vec<_> = match members.as_slice() {
            [one] => vec![*one],
            _ => members
                .iter()
                .filter(|(_, member)| here.starts_with(directory(member)))
                .max_by_key(|(_, member)| directory(member).components().count())
                .into_iter()
                .copied()
                .collect(),
        };
        let [(id, _)] = owners.as_slice() else {
            return Err(Unresolved::Ambiguous(root.to_string(), names(&members)));
        };
        let parts = hirsel_pkg::package_dir::module_path(schema)
            .filter(|parts| parts.len() >= 2)
            .ok_or_else(|| {
                Unresolved::Inaccessible(
                    schema.to_owned(),
                    "--schema names `module.function`".into(),
                )
            })?;
        return Ok(Binding {
            member: (*id).clone(),
            function: DefPath::from_full(&format!("{id}/{}", parts.join("/")))
                .expect("a package id and module path form a definition path"),
        });
    }
    let key = root.to_string();
    let owners: Vec<_> = members
        .into_iter()
        .filter(|(_, member)| member.package.schemas.contains_key(&key))
        .collect();
    match owners.as_slice() {
        [] => Err(Unresolved::Unknown(key)),
        [(id, member)] => Ok(Binding {
            member: (*id).clone(),
            function: member.package.schemas[&key].clone(),
        }),
        _ => Err(Unresolved::Ambiguous(key, names(&owners))),
    }
}

pub(crate) fn directory(member: &Member) -> &Path {
    member
        .manifest_path
        .parent()
        .expect("a manifest has a containing directory")
}

/// The member source file that declares `function`, by its package path.
pub(crate) fn binding_source<'m>(
    member: &'m Member,
    function: &DefPath,
) -> Result<(&'m str, &'m Source), Unresolved> {
    member
        .content
        .files
        .iter()
        .find(|(_, source)| source.module == function.0.modules)
        .map(|(name, source)| (name.as_str(), source))
        .ok_or_else(|| {
            Unresolved::Inaccessible(
                function.to_string(),
                format!(
                    "module {} is not a source module of its package",
                    function.0.modules.join(".")
                ),
            )
        })
}

/// Read `function`'s declaration without running it: a public function of no
/// arguments whose whole body is `data.witness("alias")` and whose result is
/// `data.Witness[Type]`, for `root`'s own alias and type.
pub(crate) fn check_binding(
    source: &str,
    function: &DefPath,
    root: &DocumentRoot,
) -> Result<(), Unresolved> {
    let shown = function.to_string();
    let name = function.0.name.as_str();
    let parsed = parse(source, ParseMode::Source, &mut Symbols::default());
    let item = parsed
        .syntax
        .items()
        .find(|item| {
            let node = item.tree.node(item.root);
            node.kind == NodeKind::Function
                && node
                    .token
                    .is_some_and(|token| item.tree.token_text(item.text, token) == name)
        })
        .ok_or_else(|| Unresolved::Inaccessible(shown.clone(), "no such function".into()))?;
    let words: Vec<(TokenKind, &str)> = item
        .range
        .tokens
        .clone()
        .map(|index| item.tree.tokens[index as usize])
        .filter(|token| {
            token.span.start >= item.file_offset
                && token.span.end <= item.range.end
                && !token.kind.is_trivia()
                && token.kind != TokenKind::Eof
        })
        .map(|token| {
            (
                token.kind,
                &source[token.span.start as usize..token.span.end as usize],
            )
        })
        .collect();
    let Some(rest) = words.strip_prefix(&[(TokenKind::KwPub, "pub")]) else {
        return Err(Unresolved::Inaccessible(shown, "it is not public".into()));
    };
    let texts: Vec<&str> = rest.iter().map(|(_, text)| *text).collect();
    let shape = || -> Option<(String, String)> {
        let strip_data = |at: usize| -> Option<usize> {
            let at = if texts.get(at..at + 2) == Some(&["std", "."][..]) {
                at + 2
            } else {
                at
            };
            (texts.get(at..at + 2) == Some(&["data", "."][..])).then_some(at + 2)
        };
        let expect = |at: usize, words: &[&str]| -> Option<usize> {
            (texts.get(at..at + words.len()) == Some(words)).then_some(at + words.len())
        };
        let at = expect(0, &["fn", name, "(", ")", "->"])?;
        let at = expect(strip_data(at)?, &["Witness", "["])?;
        let (TokenKind::Ident, ty) = *rest.get(at)? else {
            return None;
        };
        let at = expect(at + 1, &["]", "{"])?;
        let at = expect(strip_data(at)?, &["witness", "("])?;
        let (TokenKind::String, literal) = *rest.get(at)? else {
            return None;
        };
        let alias = literal.strip_prefix('"')?.strip_suffix('"')?;
        if alias.contains('\\') || expect(at + 1, &[")", "}"])? != texts.len() {
            return None;
        }
        Some((alias.to_owned(), ty.to_owned()))
    };
    let Some((alias, ty)) = shape() else {
        return Err(Unresolved::Inaccessible(
            shown,
            "its body is not one literal `data.witness(\"alias\")` returning `data.Witness[Type]`"
                .into(),
        ));
    };
    if alias != root.alias || ty != root.ty {
        return Err(Unresolved::Mismatched(
            shown,
            format!("{alias}.{ty}"),
            root.to_string(),
        ));
    }
    Ok(())
}

/// The schema `function` builds in a checked package: its compiler witness
/// and rule image, read on the host's canonical evaluator.
pub(crate) fn witness(product: &CheckProduct, function: &DefPath) -> Result<Descriptor, String> {
    if let Some(refusal) = product
        .diagnostics
        .first()
        .map(|refusal| refusal.message.clone())
        .or_else(|| product.incomplete.first().map(|gap| gap.message.clone()))
        .or_else(|| {
            product
                .resources
                .first()
                .map(|refusal| refusal.message.clone())
        })
    {
        return Err(format!("the schema package does not check: {refusal}"));
    }
    hirsel_core_eval::validate::install();
    let target = hirsel_core_layout::BuildTarget::Native(hirsel_core_driver::host::HOST_TARGET);
    let (witness, rules) = product.witness_artifact(function, target)?;
    Descriptor::validated(&witness, rules).map_err(|fault| Report::from(fault).to_string())
}

/// The one budget the CLI and the editor read a document with, so both give
/// the same report.
pub(crate) fn limits() -> Limits {
    Limits {
        diagnostics: Limits::default().collection,
        ..Limits::default()
    }
}

/// What a check concluded.
pub(crate) enum Verdict {
    Valid,
    Report(Report),
    Unresolved(Unresolved),
    Unavailable(String),
}

impl Verdict {
    /// Distinct non-success exits: a rule or structure failure, an incomplete
    /// check, an unresolved root and an unavailable schema.
    pub(crate) fn exit(&self) -> i32 {
        match self {
            Self::Valid => 0,
            Self::Report(report) if report.outcome == Outcome::Invalid => 1,
            Self::Report(_) => 3,
            Self::Unresolved(_) => 4,
            Self::Unavailable(_) => 5,
        }
    }
}

pub(crate) fn read(bytes: &[u8], schemas: &[&Descriptor]) -> Verdict {
    match hirsel_data::decode(bytes, schemas, limits()) {
        Ok(_) => Verdict::Valid,
        Err(report) => Verdict::Report(report),
    }
}

/// An issue's message as both the CLI and the editor show it.
pub(crate) fn message(issue: &hirsel_data::Issue) -> String {
    if issue.path.is_empty() {
        issue.message.clone()
    } else {
        format!("{}: {}", issue.path.join("."), issue.message)
    }
}

pub(crate) fn role(role: Role) -> &'static str {
    match role {
        Role::Value => "related value",
        Role::Label => "related field",
        Role::MapKey => "related key",
        Role::Omitted => "omitted field",
        Role::DeclaredDefault => "declared default",
    }
}

/// Why a report is incomplete, or that it omits issues.
pub(crate) fn status(report: &Report) -> Option<String> {
    match &report.outcome {
        Outcome::Invalid if report.truncated => Some("additional diagnostics omitted".into()),
        Outcome::Invalid => None,
        Outcome::Limit(kind) => Some(format!("incomplete check: the {kind} limit was reached")),
        Outcome::ValidatorFault(site) => Some(format!(
            "incomplete check: validation rule {} faulted",
            site.source
        )),
        Outcome::HostMemory => Some("incomplete check: host memory was refused".into()),
        Outcome::Capacity {
            requested,
            available,
        } => Some(format!(
            "incomplete check: {requested} bytes requested, {available} available"
        )),
    }
}

/// Where a schema's declarations, fields, cases and functions are written,
/// with their `///` documentation.
#[derive(Default)]
pub(crate) struct Sites {
    pub(crate) files: Vec<PathBuf>,
    declarations: BTreeMap<(String, String), Declaration>,
    functions: BTreeMap<(String, String), Site>,
}

#[derive(Clone, Debug)]
pub(crate) struct Site {
    pub(crate) file: usize,
    pub(crate) span: Span,
    pub(crate) name: Span,
    pub(crate) doc: Option<String>,
}

struct Declaration {
    site: Site,
    /// By (case, field): a field, a case, or a case's labelled payload field.
    members: BTreeMap<(Option<String>, Option<String>), Site>,
}

impl Sites {
    /// The built-in module's shipped schema files, placed under `directory`.
    pub(crate) fn built_in(
        module: &str,
        directory: &Path,
    ) -> Option<(Self, Vec<(PathBuf, &'static str)>)> {
        let files = hirsel_config_schema::schema_sources(module)?;
        let mut sites = Self::default();
        let mut placed = Vec::new();
        for (name, text) in files {
            let path = directory.join(module).join(name);
            sites.add(path.clone(), text, &[module.to_owned()]);
            placed.push((path, *text));
        }
        Some((sites, placed))
    }

    /// Index one schema source file under each of the module names a
    /// descriptor may give its types.
    pub(crate) fn add(&mut self, path: PathBuf, text: &str, modules: &[String]) {
        let file = self.files.len();
        self.files.push(path);
        let parsed = parse(text, ParseMode::Source, &mut Symbols::default());
        for item in parsed.syntax.items() {
            let node = item.tree.node(item.root);
            let Some(token) = node.token else { continue };
            let name = item.tree.token_text(item.text, token).to_owned();
            let site = site(item, file, item.root, token);
            match node.kind {
                NodeKind::TypeDecl => {
                    let mut members = BTreeMap::new();
                    for &child in item.tree.children(item.root) {
                        let child_node = item.tree.node(child);
                        match child_node.kind {
                            NodeKind::Fields => {
                                for &field in item.tree.children(child) {
                                    if let Some(token) = item.tree.node(field).token {
                                        let label = item.tree.token_text(item.text, token);
                                        members.insert(
                                            (None, Some(label.to_owned())),
                                            self::site(item, file, field, token),
                                        );
                                    }
                                }
                            }
                            NodeKind::Variants => {
                                for &variant in item.tree.children(child) {
                                    let Some(token) = item.tree.node(variant).token else {
                                        continue;
                                    };
                                    let case = item.tree.token_text(item.text, token).to_owned();
                                    for &payload in item.tree.children(variant) {
                                        if let Some(label) = item.tree.node(payload).token {
                                            members.insert(
                                                (
                                                    Some(case.clone()),
                                                    Some(
                                                        item.tree
                                                            .token_text(item.text, label)
                                                            .to_owned(),
                                                    ),
                                                ),
                                                self::site(item, file, payload, label),
                                            );
                                        }
                                    }
                                    members.insert(
                                        (Some(case), None),
                                        self::site(item, file, variant, token),
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                    for module in modules {
                        self.declarations.insert(
                            (module.clone(), name.clone()),
                            Declaration {
                                site: site.clone(),
                                members: members.clone(),
                            },
                        );
                    }
                }
                NodeKind::Function => {
                    for module in modules {
                        self.functions
                            .insert((module.clone(), name.clone()), site.clone());
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn declaration(&self, module: &str, ty: &str) -> Option<&Site> {
        Some(
            &self
                .declarations
                .get(&(module.to_owned(), ty.to_owned()))?
                .site,
        )
    }

    pub(crate) fn member(
        &self,
        module: &str,
        ty: &str,
        case: Option<&str>,
        field: Option<&str>,
    ) -> Option<&Site> {
        self.declarations
            .get(&(module.to_owned(), ty.to_owned()))?
            .members
            .get(&(case.map(str::to_owned), field.map(str::to_owned)))
    }

    /// The hook function a `ValidatorFault` rule site (`module.function`) names.
    pub(crate) fn rule(&self, source: &str) -> Option<&Site> {
        let (module, function) = source.rsplit_once('.')?;
        self.functions
            .get(&(module.to_owned(), function.to_owned()))
    }
}

fn site(
    item: Item<'_>,
    file: usize,
    node: hirsel_core_syntax::NodeId,
    token: hirsel_core_syntax::TokenId,
) -> Site {
    let span = item.tree.node(node).origin.span;
    let span = Span {
        start: item.file_offset + span.start,
        end: item.file_offset + span.end,
    };
    Site {
        file,
        span,
        name: item.tree.tokens[token.0 as usize].span,
        doc: doc(item, span.start),
    }
}

/// The `///` lines directly before `start`, joined.
fn doc(item: Item<'_>, start: u32) -> Option<String> {
    let mut lines = Vec::new();
    let mut next = start as usize;
    for index in item.range.tokens.clone().rev() {
        let token = item.tree.tokens[index as usize];
        if token.span.end as usize > next {
            continue;
        }
        let gap = &item.text[token.span.end as usize..next];
        if token.kind != TokenKind::DocLine || gap.bytes().filter(|&b| b == b'\n').count() > 1 {
            break;
        }
        let raw = &item.text[token.span.start as usize..token.span.end as usize];
        let body = raw.strip_prefix("///").unwrap_or(raw);
        lines.push(
            body.strip_prefix(' ')
                .unwrap_or(body)
                .trim_end_matches('\r'),
        );
        next = token.span.start as usize;
    }
    (!lines.is_empty()).then(|| {
        lines.reverse();
        lines.join("\n")
    })
}

/// The `hirsel data check` result of one document.
pub(crate) struct Checked {
    pub(crate) path: PathBuf,
    pub(crate) text: Vec<u8>,
    pub(crate) root: Option<DocumentRoot>,
    pub(crate) schema: Option<Value>,
    pub(crate) verdict: Verdict,
    /// The schema sites a fault's rule site resolves in, with their texts.
    pub(crate) sites: Option<(Sites, BTreeMap<PathBuf, Vec<u8>>)>,
}

impl Checked {
    pub(crate) fn json(&self) -> Value {
        let span = |text: &[u8], span: Span| {
            let (line, column) = line_column(text, span.start);
            json!({"start": span.start, "end": span.end, "line": line, "column": column})
        };
        let mut out = json!({
            "file": self.path.display().to_string(),
            "root": self.root.as_ref().map(ToString::to_string),
            "schema": self.schema,
        });
        match &self.verdict {
            Verdict::Valid => out["verdict"] = json!("valid"),
            Verdict::Report(report) => {
                out["verdict"] = json!(if report.outcome == Outcome::Invalid {
                    "invalid"
                } else {
                    "incomplete"
                });
                out["outcome"] = match &report.outcome {
                    Outcome::Invalid => json!("invalid"),
                    Outcome::Limit(kind) => json!({"limit": kind}),
                    Outcome::ValidatorFault(site) => {
                        let mut fault = json!({"rule": site.source});
                        if let Some((sites, texts)) = &self.sites
                            && let Some(rule) = sites.rule(&site.source)
                        {
                            let file = &sites.files[rule.file];
                            fault["site"] = span(&texts[file], rule.name);
                            fault["site"]["file"] = json!(file.display().to_string());
                        }
                        json!({"validator_fault": fault})
                    }
                    Outcome::HostMemory => json!("host_memory"),
                    Outcome::Capacity {
                        requested,
                        available,
                    } => json!({"capacity": {"requested": requested, "available": available}}),
                };
                out["issues"] = report
                    .issues
                    .iter()
                    .map(|issue| {
                        let mut row = json!({
                            "code": issue.code,
                            "message": issue.message,
                            "path": issue.path,
                            "primary": span(&self.text, issue.primary.span),
                        });
                        row["primary"]["role"] = json!(format!("{:?}", issue.primary.role));
                        if let Some(related) = issue.related {
                            row["related"] = span(&self.text, related.span);
                            row["related"]["role"] = json!(format!("{:?}", related.role));
                        }
                        if let Some(hint) = &issue.hint {
                            row["hint"] = json!(hint);
                        }
                        row
                    })
                    .collect();
                out["truncated"] = json!(report.truncated);
            }
            Verdict::Unresolved(unresolved) => {
                out["verdict"] = json!("unresolved");
                out["unresolved"] =
                    json!({"code": unresolved.code(), "message": unresolved.to_string()});
            }
            Verdict::Unavailable(why) => {
                out["verdict"] = json!("unavailable");
                out["unavailable"] = json!(why);
            }
        }
        out
    }

    pub(crate) fn text(&self) -> String {
        let shown = self.path.display();
        let at = |span: Span| {
            let (line, column) = line_column(&self.text, span.start);
            format!("{shown}:{line}:{column}")
        };
        let mut out = String::new();
        match &self.verdict {
            Verdict::Valid => out.push_str(&format!("{shown}: valid\n")),
            Verdict::Report(report) => {
                for issue in &report.issues {
                    out.push_str(&format!(
                        "{}: {}: {}\n",
                        at(issue.primary.span),
                        issue.code,
                        message(issue)
                    ));
                    if let Some(related) = issue.related {
                        out.push_str(&format!("  {}: {}\n", at(related.span), role(related.role)));
                    }
                    if let Some(hint) = &issue.hint {
                        out.push_str(&format!("  hint: {hint}\n"));
                    }
                }
                if let Some(status) = status(report) {
                    out.push_str(&format!("{shown}: {status}\n"));
                }
                if let Outcome::ValidatorFault(site) = &report.outcome
                    && let Some((sites, texts)) = &self.sites
                    && let Some(rule) = sites.rule(&site.source)
                {
                    let file = &sites.files[rule.file];
                    let (line, column) = line_column(&texts[file], rule.name.start);
                    out.push_str(&format!("  {}:{line}:{column}: rule\n", file.display()));
                }
            }
            Verdict::Unresolved(unresolved) => out.push_str(&format!(
                "{}: {}: {unresolved}\n",
                self.root
                    .as_ref()
                    .map_or_else(|| format!("{shown}"), |root| at(root.span)),
                unresolved.code()
            )),
            Verdict::Unavailable(why) => {
                out.push_str(&format!("{shown}: validation unavailable: {why}\n"))
            }
        }
        out
    }
}

/// One-based line and UTF-8 character column of a byte offset.
fn line_column(text: &[u8], offset: u32) -> (usize, usize) {
    let before = &text[..(offset as usize).min(text.len())];
    let line_start = before
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |at| at + 1);
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let column = String::from_utf8_lossy(&before[line_start..])
        .chars()
        .count()
        + 1;
    (line, column)
}

/// `hirsel data check FILE`: read the document with its built-in schema, or
/// with the package witness its workspace registers for its root (or that
/// `schema` names), compiling that package from the frozen lock.
pub(crate) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    file: &Path,
    schema: Option<&str>,
    package: Option<&str>,
) -> Result<Checked, Box<dyn std::error::Error>> {
    let path = std::path::absolute(file)?;
    let text = std::fs::read(&path)?;
    let root = document_root(&text);
    let mut checked = Checked {
        path: path.clone(),
        text,
        root: root.clone(),
        schema: None,
        verdict: Verdict::Valid,
        sites: None,
    };
    let selection = match (schema, &root) {
        (Some(_), Some(root)) => Selection::Registered(root.clone()),
        (Some(_), None) => {
            return Err("--schema needs a document that opens with `alias.Type`".into());
        }
        (None, _) => select(&path, root.as_ref()),
    };
    let root = match selection {
        Selection::BuiltIn(schemas) => {
            checked.schema = root.as_ref().map(|root| json!({"built_in": root.alias}));
            checked.verdict = read(&checked.text, &schemas);
            if let Some(root) = &root
                && let Some((sites, files)) = Sites::built_in(&root.alias, Path::new("<built-in>"))
            {
                checked.sites = Some((
                    sites,
                    files
                        .into_iter()
                        .map(|(path, text)| (path, text.as_bytes().to_vec()))
                        .collect(),
                ));
            }
            return Ok(checked);
        }
        Selection::Registered(root) => root,
    };
    let folder = path
        .parent()
        .ok_or("a document has a containing directory")?;
    let Some(workspace) = hirsel_pkg::package_workspace::Workspace::discover_for(folder, false)
        .map_err(|error| error.to_string())?
    else {
        checked.verdict = Verdict::Unresolved(Unresolved::NoWorkspace(root.to_string()));
        return Ok(checked);
    };
    let binding = match registration(&workspace, &root, schema, package, &path) {
        Ok(binding) => binding,
        Err(unresolved) => {
            checked.verdict = Verdict::Unresolved(unresolved);
            return Ok(checked);
        }
    };
    checked.schema = Some(json!({
        "package": binding.member.to_string(),
        "function": binding.function.to_string(),
    }));
    let member = &workspace.members[&binding.member];
    let resolved = binding_source(member, &binding.function).and_then(|(_, source)| {
        let text = std::str::from_utf8(&source.bytes).map_err(|_| {
            Unresolved::Inaccessible(
                binding.function.to_string(),
                "its source is not UTF-8".into(),
            )
        })?;
        check_binding(text, &binding.function, &root)
    });
    if let Err(unresolved) = resolved {
        checked.verdict = Verdict::Unresolved(unresolved);
        return Ok(checked);
    }
    let mut sites = Sites::default();
    let mut texts = BTreeMap::new();
    let package_id = binding.member.compiler_id();
    for (name, source) in &member.content.files {
        let file = directory(member).join(name);
        let mut modules = vec![format!(
            "{}@{}/{}",
            package_id.name,
            package_id.version,
            source.module.join(".")
        )];
        if source.module == binding.function.0.modules {
            modules.push(root.alias.clone());
        }
        if let Ok(text) = std::str::from_utf8(&source.bytes) {
            sites.add(file.clone(), text, &modules);
        }
        texts.insert(file, source.bytes.to_vec());
    }
    checked.sites = Some((sites, texts));
    checked.verdict = match compile(compiler, workspace, &binding.member)
        .map_err(|error| error.to_string())
        .and_then(|(product, _store)| witness(&product, &binding.function))
    {
        Ok(descriptor) => read(&checked.text, &[&descriptor]),
        Err(why) => Verdict::Unavailable(why),
    };
    Ok(checked)
}

/// Check `member` from the workspace's frozen lock, in a scratch store. The
/// product reads its bodies from that store, so it is returned alongside.
fn compile(
    compiler: hirsel_core_ids::CompilerIdentity,
    workspace: Workspace,
    member: &Id,
) -> Result<(std::sync::Arc<CheckProduct>, tempfile::TempDir), Box<dyn std::error::Error>> {
    use hirsel_pkg::package_lock::{Lock, Mode};
    let resolution = hirsel_pkg::package_resolve::Resolution::resolve(
        workspace,
        hirsel_pkg::package_store::PackageStore::with_transport(None, Mode::FROZEN.transport())?,
        true,
    )?;
    Lock::compare(&resolution, Mode::FROZEN)?;
    let app = resolution.package_dir(
        member,
        false,
        hirsel_core_driver::installation::installed_packages,
    )?;
    let store = tempfile::tempdir()?;
    let needs_std = app.needs_std();
    let mut request = hirsel_core_driver::CheckRequest::from_app(app, None, store.path())?;
    request.entry = None;
    let mut meter = hirsel_core_driver::Meter::new(false);
    // The schema package reads std through the toolchain's own image, as the
    // editor does, so both build the same witness.
    if needs_std {
        let image = hirsel_core_driver::PackageProduct::bundled_std(
            compiler,
            &store.path().join("std"),
            &mut meter,
        )?
        .image;
        if !request.use_image(image)? {
            return Err("toolchain std image does not match the requested libraries".into());
        }
    }
    let mut driver = hirsel_core_driver::Driver::new(compiler);
    // The editor's check builds every body, so the CLI and the editor read
    // the same witness from the same product.
    let product = driver.check_for_editor(
        request,
        &mut hirsel_core_driver::editor_cache::Cache::default(),
        &mut hirsel_core_driver::editor_cache::Check::default(),
    )?;
    Ok((product, store))
}
