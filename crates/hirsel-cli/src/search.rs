use crate::discovery_http::{RegistryOrigin, Reply};
use crate::docs::cli::{attach_overlay_warnings, score_record};
use crate::docs::library::{Authority, LocalLibraries, LocalModule, Verdict};
use crate::docs::store::{DocsError, VerifiedSidecar};
use crate::docs::truncate_chars;
use hirsel_cli_args::{Request, SearchOption};
use hirsel_cli_output::{
    Diagnostic, DiagnosticKind, Envelope, Failure, NextAction, RefusalCode, RetryPolicy,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const DEFAULT_LIMIT: usize = 10;
const MAX_LIMIT: usize = 100;
const LOCAL_HEADER: &str = "LOCAL (core / std / locked):";

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Packages,
    Symbols,
    Code,
}

struct Query<'a> {
    text: &'a str,
    mode: Mode,
    local_only: bool,
    registry_only: bool,
    origin: RegistryOrigin,
    filters: Filters<'a>,
    limit: usize,
}

#[derive(Default)]
struct Filters<'a> {
    pure: bool,
    kind: Option<&'a str>,
    allow: Option<Vec<&'a str>>,
    scope: Option<&'a str>,
}

impl Filters<'_> {
    fn accepts(&self, identity: &str, authority: &Authority) -> bool {
        self.scope.is_none_or(|scope| identity.starts_with(scope))
            && (!self.pure || authority.verdict == Verdict::Pure)
            && self
                .kind
                .is_none_or(|kind| authority.kinds.iter().any(|k| k == kind))
            && self.allow.as_ref().is_none_or(|allow| {
                authority.verdict != Verdict::Unknown
                    && authority
                        .kinds
                        .iter()
                        .all(|kind| allow.contains(&kind.as_str()))
            })
    }
}

impl<'a> Query<'a> {
    fn parse(request: &'a Request<SearchOption>) -> Result<Self, Failure> {
        use SearchOption::*;
        let text = request
            .positional
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| Failure::input("query", "search requires a nonempty QUERY"))?;
        let mut mode = Mode::Packages;
        let mut local_only = false;
        let mut registry_only = false;
        let mut limit = DEFAULT_LIMIT;
        let mut origin = None;
        let mut filters = Filters::default();
        for option in &request.options {
            match option {
                DiscoveryLocal => local_only = true,
                DiscoveryRegistry => registry_only = true,
                DiscoverySymbol | DiscoveryCode => {
                    if mode != Mode::Packages {
                        return Err(Failure::input(
                            "mode",
                            "--symbol and --code are mutually exclusive",
                        ));
                    }
                    mode = if *option == DiscoverySymbol {
                        Mode::Symbols
                    } else {
                        Mode::Code
                    };
                }
                DiscoveryPure => filters.pure = true,
                DiscoveryKind(kind) => filters.kind = Some(authority_kind(kind, "authority")?),
                DiscoveryAllow(kinds) => {
                    filters.allow = Some(
                        kinds
                            .split(',')
                            .map(str::trim)
                            .map(|kind| authority_kind(kind, "allow"))
                            .collect::<Result<_, _>>()?,
                    );
                }
                DiscoveryScope(scope) => filters.scope = Some(scope),
                DiscoveryLimit(raw) => {
                    limit = raw
                        .parse()
                        .ok()
                        .filter(|n| (1..=MAX_LIMIT).contains(n))
                        .ok_or_else(|| Failure::input("limit", "--limit must be in 1..=100"))?;
                }
                DiscoveryOrigin(raw) => origin = Some(raw.as_str()),
                Json => {}
            }
        }
        registry_only |= mode == Mode::Code;
        if local_only && registry_only {
            return Err(Failure::input(
                "mode",
                "--local conflicts with --registry and --code",
            ));
        }
        Ok(Self {
            text,
            mode,
            local_only,
            registry_only,
            origin: RegistryOrigin::parse(origin)?,
            filters,
            limit,
        })
    }

    fn remote(&self) -> Result<Reply<Vec<RegistryHit>>, Failure> {
        let mut arguments = json!({"query": self.text, "limit": self.limit});
        let mut filter = serde_json::Map::new();
        if self.filters.pure {
            filter.insert("pure_only".into(), json!(true));
        }
        if let Some(kind) = self.filters.kind {
            filter.insert("authority".into(), json!(kind));
        }
        if let Some(allow) = &self.filters.allow {
            filter.insert("authority_within".into(), json!(allow));
        }
        if let Some(scope) = &self.filters.scope {
            filter.insert("scope".into(), json!(scope));
        }
        if !filter.is_empty() {
            arguments["filter"] = Value::Object(filter);
        }
        match self.mode {
            Mode::Packages => self
                .origin
                .post::<Vec<RegistryPackage>>("search", &arguments)
                .map(|reply| reply.map(RegistryHit::Package)),
            Mode::Symbols => self
                .origin
                .post::<Hits<RegistrySymbol>>("symbol_search", &arguments)
                .map(|reply| reply.map(RegistryHit::Symbol)),
            Mode::Code => self
                .origin
                .post::<Hits<CodeHit>>("code_search", &arguments)
                .map(|reply| reply.map(RegistryHit::Code)),
        }
    }
}

fn authority_kind<'a>(kind: &'a str, field: &'static str) -> Result<&'a str, Failure> {
    if hirsel_pkg::grant::kind(kind).is_some() {
        Ok(kind)
    } else {
        Err(Failure::input(
            field,
            format!("unknown authority kind {kind:?}"),
        ))
    }
}

#[derive(Serialize)]
struct PackageHit<'a> {
    origin: &'static str,
    package: &'a str,
    module: &'a str,
    authority: Authority,
    summary: &'a str,
    exports_count: usize,
    top_exports: Vec<String>,
    doc_id: &'a str,
    use_hint: String,
}

#[derive(Serialize)]
struct SymbolHit<'a> {
    package: &'a str,
    module: &'a str,
    name: &'a str,
    definition: String,
    signature: &'a str,
    authority: &'a Authority,
    doc_id: &'a str,
}

#[derive(Serialize)]
#[serde(untagged)]
enum LocalHit<'a> {
    Package(PackageHit<'a>),
    Symbol(SymbolHit<'a>),
}

#[derive(Deserialize, Serialize)]
struct RegistryPackage {
    identity: String,
    version: String,
    root: String,
    official: bool,
    status: String,
    advisory_count: u64,
    description: String,
    #[serde(default)]
    topics: Vec<String>,
    authority: RegistryAuthority,
    modules: Vec<String>,
    exports_count: u64,
    top_exports: Vec<String>,
    install: String,
    urls: PackageUrls,
}

#[derive(Deserialize, Serialize)]
struct PackageUrls {
    overview: String,
    metadata: String,
}

#[derive(Deserialize, Serialize)]
struct RegistryAuthority {
    #[serde(flatten)]
    summary: Authority,
    reached: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct RegistrySymbol {
    identity: String,
    module: String,
    name: String,
    definition: String,
    signature: String,
    authority: RegistryAuthority,
    api_url: String,
}

#[derive(Deserialize, Serialize)]
struct CodeHit {
    identity: String,
    version: String,
    root: String,
    path: String,
    line: u64,
    column: u64,
    context: Vec<Value>,
    source_url: String,
}

#[derive(Deserialize)]
struct Hits<T> {
    hits: Vec<T>,
}

impl<T> From<Hits<T>> for Vec<T> {
    fn from(page: Hits<T>) -> Self {
        page.hits
    }
}

impl<T> Reply<T> {
    fn map<U, H>(self, project: impl FnMut(H) -> U) -> Reply<Vec<U>>
    where
        T: Into<Vec<H>>,
    {
        Reply {
            body: self.body.into().into_iter().map(project).collect(),
            release_head: self.release_head,
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum RegistryHit {
    Package(RegistryPackage),
    Symbol(RegistrySymbol),
    Code(CodeHit),
}

impl RegistryHit {
    fn identity(&self) -> &str {
        match self {
            Self::Package(hit) => &hit.identity,
            Self::Symbol(hit) => &hit.identity,
            Self::Code(hit) => &hit.identity,
        }
    }

    fn key(&self) -> (String, String) {
        let site = match self {
            Self::Package(_) => String::new(),
            Self::Symbol(hit) => hit.definition.clone(),
            Self::Code(hit) => format!("{}/{}/{}:{}", hit.root, hit.path, hit.line, hit.column),
        };
        (self.identity().to_owned(), site)
    }
}

#[derive(Serialize)]
struct Sources<'a> {
    local: LocalSource<'a>,
    registry: RegistrySource<'a>,
}

#[derive(Serialize)]
struct LocalSource<'a> {
    release: Option<&'a str>,
    locked_deps: bool,
}

#[derive(Serialize)]
struct RegistrySource<'a> {
    origin: &'a str,
    release_head: Option<String>,
    status: &'static str,
}

#[derive(Serialize)]
struct ResultCard<'a> {
    query: &'a str,
    mode: Mode,
    sources: Sources<'a>,
    local: Vec<LocalHit<'a>>,
    registry: Vec<RegistryHit>,
}

pub(crate) fn run(request: Request<SearchOption>) -> i32 {
    let machine = request.options.contains(&SearchOption::Json);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (mut env, human) = execute(&request, &cwd, || {
        VerifiedSidecar::open_current()?.load_index()
    });
    render(&mut env, machine, human)
}

pub(crate) fn execute(
    request: &Request<SearchOption>,
    cwd: &Path,
    index: impl FnOnce() -> Result<crate::docs::DocsIndex, DocsError>,
) -> (Envelope, String) {
    let mut env = Envelope::read("search");
    let query = match Query::parse(request) {
        Ok(query) => query,
        Err(failure) => return refused(env, failure),
    };
    let local = (!query.registry_only).then(|| LocalLibraries::load(index(), cwd));
    if let Some(libraries) = &local {
        attach_overlay_warnings(&mut env, &libraries.overlay.warnings);
        if let Some(error) = &libraries.sidecar_error {
            if query.local_only && libraries.overlay.dependencies.is_empty() {
                return refused(env, docs_failure(error));
            }
            env.diagnostics.push(Diagnostic::warning(
                DiagnosticKind::Runtime,
                error.refusal_code(),
                error.to_string(),
            ));
        }
    }
    let modules = local
        .as_ref()
        .map(LocalLibraries::modules)
        .unwrap_or_default();
    let mut result = ResultCard {
        query: query.text,
        mode: query.mode,
        sources: Sources {
            local: LocalSource {
                release: local
                    .as_ref()
                    .and_then(|libraries| libraries.index.as_ref())
                    .map(|index| index.release.as_str()),
                locked_deps: local
                    .as_ref()
                    .is_some_and(|libraries| libraries.overlay.locked),
            },
            registry: RegistrySource {
                origin: query.origin.as_str(),
                release_head: None,
                status: "skipped",
            },
        },
        local: local_hits(&query, &modules),
        registry: Vec::new(),
    };
    if !query.local_only {
        match query.remote() {
            Ok(reply) => {
                result.sources.registry.release_head = reply.release_head;
                result.sources.registry.status = "ok";
                result.registry = dedup_registry(query.limit, &result.local, reply.body);
            }
            Err(failure) => {
                if failure.refusal.code != RefusalCode::Network || query.registry_only {
                    result.sources.registry.status = "unavailable";
                    env.set_result(json!(result));
                    return refused(env, failure);
                }
                result.sources.registry.status = "unavailable";
                env.diagnostics.push(Diagnostic::warning(
                    DiagnosticKind::Transport,
                    RefusalCode::Network,
                    failure.refusal.message.clone(),
                ));
            }
        }
    }
    env.next = followup(&result);
    let human = format_search(&result, &query.origin);
    env.set_result(json!(result));
    (env, human)
}

fn local_hits<'a>(query: &Query<'_>, modules: &'a [LocalModule<'a>]) -> Vec<LocalHit<'a>> {
    let text = query.text.to_ascii_lowercase();
    let terms = text.split_whitespace().collect::<Vec<_>>();
    let mut hits = Vec::new();
    for module in modules {
        if query.mode == Mode::Packages {
            let scored_module = score_record(module.record, &text, &terms).map(|(score, _)| score);
            let scored_symbol = module
                .symbols
                .iter()
                .filter_map(|record| score_record(record, &text, &terms))
                .map(|(score, _)| score.saturating_sub(300))
                .max();
            if let Some(score) = scored_module.into_iter().chain(scored_symbol).max() {
                let authority = module.authority();
                if query.filters.accepts(module.identity, &authority) {
                    let top_exports = module
                        .symbols
                        .iter()
                        .filter_map(|record| record.signature.as_deref())
                        .take(3)
                        .map(compact_signature)
                        .collect();
                    hits.push((
                        score,
                        module.record.id.as_str(),
                        LocalHit::Package(PackageHit {
                            origin: module.origin(),
                            package: module.identity,
                            module: module.name,
                            authority,
                            summary: &module.record.summary,
                            exports_count: module.symbols.len(),
                            top_exports,
                            doc_id: &module.record.id,
                            use_hint: module.use_hint(),
                        }),
                    ));
                }
            }
        } else {
            for record in &module.symbols {
                let authority = module.symbol_authority(record);
                if let Some((score, _)) = score_record(record, &text, &terms)
                    && let Some(signature) = record.signature.as_deref()
                    && query.filters.accepts(module.identity, authority)
                {
                    let name = record.title.rsplit('/').next().unwrap_or(&record.title);
                    let definition = if let Some(alias) = module.alias {
                        let path = record.title.strip_prefix(alias).unwrap_or(&record.title);
                        format!("{}{path}", module.identity)
                    } else {
                        record.title.clone()
                    };
                    hits.push((
                        score,
                        record.id.as_str(),
                        LocalHit::Symbol(SymbolHit {
                            package: module.identity,
                            module: module.name,
                            name,
                            definition,
                            signature,
                            authority,
                            doc_id: &record.id,
                        }),
                    ));
                }
            }
        }
    }
    hits.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let mut seen = BTreeSet::new();
    hits.into_iter()
        .map(|(_, _, hit)| hit)
        .filter(|hit| {
            let key = match hit {
                LocalHit::Package(hit) => (hit.package, hit.module),
                LocalHit::Symbol(hit) => (hit.package, hit.doc_id),
            };
            seen.insert(key)
        })
        .take(query.limit)
        .collect()
}

fn dedup_registry(
    limit: usize,
    local: &[LocalHit<'_>],
    remote: Vec<RegistryHit>,
) -> Vec<RegistryHit> {
    let mut seen: BTreeSet<_> = local
        .iter()
        .map(|hit| match hit {
            LocalHit::Package(hit) => (hit.package.to_owned(), String::new()),
            LocalHit::Symbol(hit) => (hit.package.to_owned(), hit.definition.clone()),
        })
        .collect();
    remote
        .into_iter()
        .filter(|hit| seen.insert(hit.key()))
        .take(limit)
        .collect()
}

fn followup(result: &ResultCard<'_>) -> Vec<NextAction> {
    let action = |argv: Vec<String>| NextAction::Argv {
        argv,
        method: None,
        summary: None,
    };
    if let Some(hit) = result.local.first() {
        return vec![match hit {
            LocalHit::Package(hit) => {
                action(vec!["hirsel".into(), "info".into(), hit.use_hint.clone()])
            }
            LocalHit::Symbol(hit) => action(vec![
                "hirsel".into(),
                "docs".into(),
                "show".into(),
                hit.doc_id.into(),
            ]),
        }];
    }
    let Some(hit) = result.registry.first() else {
        return Vec::new();
    };
    let identity = hit.identity();
    if crate::info::parse_identity(identity).is_none() {
        return Vec::new();
    }
    let mut next = vec![action(vec![
        "hirsel".into(),
        "info".into(),
        identity.into(),
    ])];
    if let RegistryHit::Package(hit) = hit {
        let mut add = vec!["hirsel".into(), "add".into(), identity.into()];
        let authority = &hit.authority.summary;
        if authority.verdict == Verdict::Kinds {
            if authority.kinds.is_empty()
                || authority
                    .kinds
                    .iter()
                    .any(|kind| hirsel_pkg::grant::kind(kind).is_none())
            {
                return next;
            }
            add.extend(["--allow".into(), authority.kinds.join(",")]);
        }
        if matches!(
            authority.verdict,
            Verdict::Pure | Verdict::Kinds | Verdict::Conditional
        ) && hit.status == "active"
        {
            next.push(action(add));
        }
    }
    next
}

fn format_search(result: &ResultCard<'_>, origin: &RegistryOrigin) -> String {
    let mut out = format!("{LOCAL_HEADER}\n");
    if result.local.is_empty() {
        out.push_str("  (none)\n");
    }
    for hit in &result.local {
        match hit {
            LocalHit::Package(hit) => {
                let provenance = if hit.origin == "locked" {
                    "locked"
                } else {
                    "built-in"
                };
                writeln!(
                    out,
                    "  {}/{}  [{provenance}, {}]  {}",
                    hit.package,
                    hit.module,
                    hit.authority.label(),
                    line(hit.summary)
                )
                .unwrap();
                writeln!(
                    out,
                    "    exports ({}): {}",
                    hit.exports_count,
                    hit.top_exports.join(", ")
                )
                .unwrap();
                writeln!(
                    out,
                    "    use: import/call {}.*  (hirsel docs show {})",
                    hit.use_hint, hit.doc_id
                )
                .unwrap();
            }
            LocalHit::Symbol(hit) => {
                writeln!(
                    out,
                    "  {}  [{}]  {}",
                    line(&hit.definition),
                    hit.authority.label(),
                    compact_signature(hit.signature)
                )
                .unwrap();
                writeln!(out, "    docs: hirsel docs show {}", hit.doc_id).unwrap();
            }
        }
    }
    out.push_str("\nREGISTRY (");
    out.push_str(origin.authority());
    if let Some(head) = &result.sources.registry.release_head {
        write!(
            out,
            " @ head {}",
            line(head.split_whitespace().next().unwrap_or(head))
        )
        .unwrap();
    } else if result.sources.registry.status != "ok" {
        write!(out, " {})", result.sources.registry.status).unwrap();
        out.push_str(":\n  (none)\n");
        return out;
    }
    out.push_str("):\n");
    if result.registry.is_empty() {
        out.push_str("  (none)\n");
    }
    for hit in &result.registry {
        match hit {
            RegistryHit::Package(hit) => {
                let provenance = if hit.official {
                    "official"
                } else {
                    "community"
                };
                writeln!(
                    out,
                    "  {}  {}  [{provenance}, {}]  {}",
                    line(&hit.identity),
                    line(&hit.version),
                    line(&hit.authority.summary.label()),
                    line(&hit.description)
                )
                .unwrap();
                writeln!(
                    out,
                    "    exports ({}): {}",
                    hit.exports_count,
                    hit.top_exports
                        .iter()
                        .take(3)
                        .map(|s| compact_signature(s))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .unwrap();
                writeln!(out, "    install: {}", line(&hit.install)).unwrap();
            }
            RegistryHit::Symbol(hit) => {
                writeln!(
                    out,
                    "  {}  [{}]  {}",
                    line(&hit.definition),
                    line(&hit.authority.summary.label()),
                    compact_signature(&hit.signature)
                )
                .unwrap();
                writeln!(out, "    API: {}", line(&hit.api_url)).unwrap();
            }
            RegistryHit::Code(hit) => {
                writeln!(
                    out,
                    "  {}  {}:{}:{}",
                    line(&hit.identity),
                    line(&hit.path),
                    hit.line,
                    hit.column
                )
                .unwrap();
                if let Some(context) = hit.context.iter().find(|row| row["line"] == hit.line)
                    && let Some(text) = context["text"].as_str()
                {
                    writeln!(out, "    {}", line(text)).unwrap();
                }
            }
        }
    }
    out
}

pub(crate) fn compact_signature(signature: &str) -> String {
    let signature = signature.strip_prefix("pub ").unwrap_or(signature);
    truncate_chars(&line(signature), 160)
}

pub(crate) fn line(value: &str) -> String {
    let mut out = String::new();
    for word in value.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        for ch in word.chars() {
            if ch.is_control() {
                out.extend(ch.escape_default());
            } else {
                out.push(ch);
            }
        }
    }
    out
}

pub(crate) fn docs_failure(error: &DocsError) -> Failure {
    Failure::new(
        error.refusal_code(),
        error.exit_class(),
        error,
        RetryPolicy::None,
        None,
    )
}

pub(crate) fn refused(mut env: Envelope, failure: Failure) -> (Envelope, String) {
    env.fail(failure);
    (env, String::new())
}

pub(crate) fn render(env: &mut Envelope, machine: bool, human: String) -> i32 {
    if machine {
        return env.render(true);
    }
    hirsel_cli_args::exits::admit(&env.command, env.exit);
    for diagnostic in &env.diagnostics {
        if diagnostic.severity == hirsel_cli_output::DiagnosticSeverity::Warning {
            eprintln!("warning: {}", line(&diagnostic.message));
        }
    }
    if let Some(error) = &env.error {
        eprintln!("hirsel: {}: {}", error.code, line(&error.message));
    } else {
        print!("{human}");
    }
    env.exit
}
