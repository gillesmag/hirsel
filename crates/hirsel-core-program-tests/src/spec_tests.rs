//! Check the source and output in the spec without maintaining a second fixture corpus.
use crate::{Checked, library_id, load_libraries, package, repo};
use hirsel_core_driver::diagnostics::{DiagnosticPaths, headline};
use hirsel_core_driver::{SourceSite, line_column};
use hirsel_core_eval as eval;
use hirsel_core_ids::DefPath;
use hirsel_core_ir::Identity;
use hirsel_core_layout::{Layout, case_of, compute};
use hirsel_core_resolve::{CorpusManifest, ModuleSource, PackageManifest};
use hirsel_core_syntax::{
    DataParseError, NodeKind, ParseMode, Symbols, TokenId, TokenKind, format, parse, parse_data,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

mod signatures;

struct Fence {
    path: PathBuf,
    line: usize,
    source: String,
    signatures: bool,
    signature_module: Option<String>,
    /// A `hirsel unbuilt` fence claims what the built checker does not do yet.
    unbuilt: bool,
    /// A `hirsel in PACKAGE/MODULE` fence is one more file of that library module.
    context: Option<(&'static str, ModuleSource)>,
    /// The packages besides `core` the fence names, each loaded with its dependencies.
    libraries: BTreeSet<&'static str>,
    entry: bool,
    /// The `// refused: RULE` markers: the fence must be refused with exactly these rules.
    rules: BTreeSet<String>,
    /// A following `text check` fence: its Markdown line and the refusal headlines it
    /// quotes, which must equal the live ones.
    quoted: Option<(usize, String)>,
    run: Option<Run>,
}

struct Run {
    stdout: String,
    outcome: ExpectedOutcome,
}

enum ExpectedOutcome {
    Success,
    Failure {
        cause: String,
        site: (u32, u32),
    },
    /// PROG-3: `main` returned `Error(e)`; `stderr` is the run's line for `e`.
    Error {
        stderr: String,
    },
}

impl Fence {
    fn location(&self) -> String {
        format!("{}:{}", self.path.display(), self.line)
    }
}

type Lines<'a> = std::iter::Enumerate<std::str::SplitInclusive<'a, char>>;

/// A fence's body, less the opening fence's indentation (as in CommonMark).
fn body(lines: &mut Lines<'_>, indent: &str, location: &str) -> String {
    let mut source = String::new();
    for (_, line) in lines {
        if line.trim() == "```" {
            return source;
        }
        source.push_str(line.strip_prefix(indent).unwrap_or(line));
    }
    panic!("{location}: unclosed fence");
}

fn expected_run(lines: &mut Lines<'_>, location: &str) -> Run {
    let (_, output) = lines
        .find(|(_, line)| line.trim_start().starts_with("```") || line.starts_with("## "))
        .unwrap_or_else(|| panic!("{location}: missing stdout fence"));
    assert_eq!(
        output.trim(),
        "```text",
        "{location}: expected stdout fence"
    );
    let indent = &output[..output.len() - output.trim_start().len()];
    let stdout = body(lines, indent, location);
    let (_, outcome) = lines
        .find(|(_, line)| !line.trim().is_empty())
        .unwrap_or_else(|| panic!("{location}: missing outcome"));
    let outcome = match outcome.trim().strip_prefix("Outcome: ") {
        Some(outcome) if outcome.starts_with("success.") => ExpectedOutcome::Success,
        Some(outcome) if outcome.starts_with("error, stderr `") => {
            let stderr = outcome
                .strip_prefix("error, stderr `")
                .and_then(|rest| rest.strip_suffix("`."))
                .unwrap_or_else(|| panic!("{location}: expected an error stderr line"));
            ExpectedOutcome::Error {
                stderr: stderr.to_owned(),
            }
        }
        Some(outcome) if outcome.starts_with("failure, primary cause `") => {
            let failure = outcome.strip_prefix("failure, primary cause `").unwrap();
            let (cause, site) = failure
                .split_once("` at ")
                .unwrap_or_else(|| panic!("{location}: expected a failure cause and site"));
            let (line, column) = site
                .trim_end_matches('.')
                .split(';')
                .next()
                .unwrap()
                .split_once(':')
                .unwrap_or_else(|| panic!("{location}: expected a failure site"));
            ExpectedOutcome::Failure {
                cause: cause.split('(').next().unwrap().to_owned(),
                site: (line.parse().unwrap(), column.parse().unwrap()),
            }
        }
        _ => panic!("{location}: unrecognized outcome {outcome:?}"),
    };
    Run { stdout, outcome }
}

/// Whether `source` names a member of the library `name` (`name.` not preceded by a
/// word character).
fn names_library(source: &str, name: &str) -> bool {
    let needle = format!("{name}.");
    source.match_indices(&needle).any(|(at, _)| {
        !source[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

/// Why an `hcfg` fence fails: its text is not HCFG, or its root's shipped schema refuses it.
enum HcfgError {
    Syntax(String),
    Schema(String),
}

fn check_hcfg(source: &str) -> Result<(), HcfgError> {
    let parsed = match parse_data(source.as_bytes()) {
        Ok(parsed) => parsed,
        Err(error @ DataParseError::Syntax(_)) => {
            // Some fences show only fields to insert into an enclosing record.
            let wrapped = format!("spec_fence.Fragment(\n{source}\n)");
            if let Ok(fragment) = parse_data(wrapped.as_bytes()) {
                let item = fragment.item();
                let fields = &item.tree.children(item.root)[1..];
                if !fields.is_empty()
                    && fields
                        .iter()
                        .all(|&field| item.tree.node(field).kind == NodeKind::LabelledArgument)
                {
                    return Ok(());
                }
            }
            return Err(HcfgError::Syntax(data_error(error)));
        }
        Err(error) => return Err(HcfgError::Syntax(data_error(error))),
    };
    let item = parsed.item();
    let head = item.tree.node(item.tree.children(item.root)[0]);
    let mut words = head
        .origin
        .tokens
        .clone()
        .filter(|&i| !item.tree.tokens[i as usize].kind.is_trivia())
        .map(|i| item.tree.token_text(item.text, TokenId(i)));
    let module = words.next().unwrap();
    let name = words.nth(1).unwrap();
    let root = format!("{module}.{name}");
    if let Some(schema) = hirsel_config_schema::schema(&root) {
        hirsel_data::decode(
            source.as_bytes(),
            &[schema],
            hirsel_config_schema::Limits::default(),
        )
        .map_err(|error| HcfgError::Schema(format!("hcfg does not validate as {root}: {error}")))?;
    }
    Ok(())
}

fn data_error(error: DataParseError) -> String {
    match error {
        DataParseError::Syntax(span) => {
            format!("data syntax at bytes {}..{}", span.start, span.end)
        }
        DataParseError::Resource(resource) => resource.to_string(),
        DataParseError::HostMemory => "host memory".to_owned(),
    }
}

/// The libraries a fence may name; each brings its dependencies.
const LIBRARIES: [&str; 4] = ["std", "store", "runner", "rtp_jitter"];

/// The registry of gated documents; `tools/doc_gate.py` checks that it is complete.
const REGISTRY: &str = "docs/gated-documents.txt";

/// Registry entries that the harness checks. Exempt and size-only entries are
/// handled by the checkout's doc gate.
fn registry() -> Vec<(PathBuf, Vec<String>)> {
    let registry = fs::read_to_string(repo().join(REGISTRY)).unwrap();
    registry
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let entry = words.next()?;
            if entry.starts_with('#') {
                return None;
            }
            let gates: Vec<_> = words.collect();
            if gates.first() == Some(&"exempt:")
                || !gates
                    .iter()
                    .any(|gate| matches!(*gate, "fences" | "fences-std" | "commands"))
            {
                return None;
            }
            let path = repo().join(entry);
            assert!(
                path.is_file(),
                "{REGISTRY}: required document {entry} is missing"
            );
            Some((path, gates.into_iter().map(str::to_owned).collect()))
        })
        .collect()
}

/// The Markdown files besides `docs/spec/*.md` whose fences this harness checks: the
/// registry's `fences` entries, and its `fences-std` ones, whose fences start from
/// `hirsel new` (which declares std).
fn documents() -> Vec<(bool, PathBuf)> {
    let mut documents = Vec::new();
    for (path, gates) in registry() {
        for gate in gates {
            if gate == "fences" || gate == "fences-std" {
                documents.push((gate == "fences-std", path.clone()));
            }
        }
    }
    documents
}

/// The file a quoted refusal names: the `main.hirsel` that `hirsel new` writes.
const QUOTED_FILE: &str = "./main.hirsel";

fn read_fences(path: &Path, std_by_default: bool, failures: &mut Vec<String>) -> Vec<Fence> {
    let markdown = fs::read_to_string(path).unwrap();
    let mut lines = markdown.split_inclusive('\n').enumerate();
    let mut fences: Vec<Fence> = Vec::new();
    // The last fence, while only blank lines follow it.
    let mut after_fence = None;
    while let Some((at, line)) = lines.next() {
        let Some(info) = line.trim().strip_prefix("```") else {
            if !line.trim().is_empty() {
                after_fence = None;
            }
            continue;
        };
        let indent = &line[..line.len() - line.trim_start().len()];
        let location = format!("{}:{}", path.display(), at + 1);
        let source = body(&mut lines, indent, &location);
        if info == "text check" {
            match fences.last_mut() {
                Some(fence) if after_fence == Some(fence.line) && !fence.rules.is_empty() => {
                    fence.quoted = Some((at + 1, source));
                }
                _ => failures.push(format!(
                    "{location}: a `text check` fence must directly follow a refusing hirsel fence"
                )),
            }
            after_fence = None;
            continue;
        }
        after_fence = None;
        let signature_module = info.strip_prefix("hirsel signatures ");
        let context = info.strip_prefix("hirsel in ").map(|module| {
            let (name, path) = module
                .split_once('/')
                .unwrap_or_else(|| panic!("{location}: expected hirsel in PACKAGE/MODULE"));
            let library = LIBRARIES
                .into_iter()
                .find(|&library| library == name)
                .unwrap_or_else(|| panic!("{location}: {name} is not a fence library"));
            let modules = path.split('/').map(str::to_owned).collect::<Vec<_>>();
            let id = library_id(library)
                .unwrap_or_else(|| panic!("{location}: unknown package {library}"));
            let host = load_libraries([id.clone()])
                .into_iter()
                .find(|manifest| manifest.package == id)
                .unwrap()
                .sources
                .into_iter()
                .find(|source| source.modules == modules)
                .unwrap_or_else(|| panic!("{location}: {library} has no module {path}"));
            (library, host)
        });
        let mode = match info {
            "hirsel" | "hirsel run" | "hirsel unbuilt" => ParseMode::Source,
            "hirsel core" => ParseMode::Signatures,
            "hcfg" | "hcfg unbuilt" => {
                match (check_hcfg(&source), info == "hcfg unbuilt") {
                    (Ok(()), false) | (Err(HcfgError::Schema(_)), true) => {}
                    (Err(HcfgError::Syntax(error)), _) => {
                        failures.push(format!("{location}: hcfg does not parse: {error}"))
                    }
                    (Err(HcfgError::Schema(error)), false) => {
                        failures.push(format!("{location}: {error}"))
                    }
                    // The shipped schema takes the document: the feature is built.
                    (Ok(()), true) => failures.push(format!(
                        "{location}: the `hcfg unbuilt` fence validates; remove the mark"
                    )),
                }
                continue;
            }
            "" | "c" | "ebnf" | "json" | "sh" | "stdout" | "text" | "toml" | "ts" => continue,
            _ if signature_module.is_some() => ParseMode::Signatures,
            _ if context.is_some() => context.as_ref().unwrap().1.mode(),
            _ => {
                failures.push(format!("{location}: unknown fence info string {info:?}"));
                continue;
            }
        };
        let signatures = mode == ParseMode::Signatures;
        let unbuilt = info == "hirsel unbuilt";
        let run = (info == "hirsel run").then(|| expected_run(&mut lines, &location));
        let mut symbols = Symbols::default();
        let parsed = parse(&source, mode, &mut symbols);
        // An unbuilt fence may use syntax the parser does not take yet.
        if !unbuilt {
            if parsed.syntax.text() != source {
                failures.push(format!("{location}: parser lost source bytes"));
            }
            if let Some(canonical) = format(&parsed) {
                let reparsed = parse(&canonical, mode, &mut Symbols::default());
                if format(&reparsed).as_deref() != Some(canonical.as_str()) {
                    failures.push(format!("{location}: formatting failed to round trip"));
                }
            }
        }
        let rules = parsed
            .syntax
            .tree
            .tokens
            .iter()
            .filter(|token| token.kind == TokenKind::LineComment)
            .filter_map(|token| {
                source[token.span.start as usize..token.span.end as usize]
                    .strip_prefix("// refused:")
            })
            .map(|comment| {
                let rule = comment
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
                if rule.split_once('-').is_some_and(|(family, number)| {
                    !family.is_empty()
                        && family.bytes().all(|c| c.is_ascii_uppercase())
                        && !number.is_empty()
                        && number.bytes().all(|c| c.is_ascii_digit())
                }) {
                    rule.to_owned()
                } else {
                    panic!("{location}: expected a rule ID after // refused:");
                }
            })
            .collect::<BTreeSet<_>>();
        let entry = !signatures
            && parsed.syntax.items().any(|item| {
                let root = item.tree.node(item.root);
                root.kind == NodeKind::Function
                    && root
                        .token
                        .is_some_and(|t| symbols.text(item.symbol(t)) == "main")
                    && item
                        .tree
                        .children(item.root)
                        .iter()
                        .any(|&child| item.tree.node(child).kind == NodeKind::Public)
            });
        if run.is_some() {
            assert!(
                entry && rules.is_empty(),
                "{location}: run fence needs a public main and no refusal annotations"
            );
        }
        fences.push(Fence {
            path: path.to_owned(),
            line: at + 2,
            libraries: LIBRARIES
                .into_iter()
                .filter(|&name| {
                    (name == "std" && std_by_default)
                        || names_library(&source, name)
                        || context
                            .as_ref()
                            .is_some_and(|(library, _)| *library == name)
                })
                .collect(),
            context,
            source,
            signatures: info == "hirsel core",
            signature_module: signature_module.map(str::to_owned),
            unbuilt,
            entry,
            rules,
            quoted: None,
            run,
        });
        after_fence = Some(at + 2);
    }
    fences
}

fn diagnostic_location(fence: Option<&Fence>, site: &SourceSite) -> String {
    if let Some(fence) = fence {
        let (line, col) = line_column(fence.source.as_bytes(), site.span.start as usize);
        format!("{}:{}:{col}", fence.path.display(), fence.line + line - 1)
    } else {
        format!("{} at byte {}", site.module, site.span.start)
    }
}

/// Checks `fences` as one corpus. Each failure names the fence it belongs to, if any.
fn check_fences<'a>(fences: &[&'a Fence]) -> Vec<(Option<&'a Fence>, String)> {
    let mut failures = Vec::new();
    let files = tempfile::tempdir().unwrap();
    let core = package("core");
    let mut library =
        PackageManifest::directory(&repo().join("core/core"), core.clone(), true).unwrap();
    let mut packages = Vec::new();
    let mut origins = BTreeMap::new();
    let mut libraries = Vec::new();
    let mut hosted = None;
    let mut entry = None;
    for (i, &fence) in fences.iter().enumerate() {
        let sample = format!("spec_{i}");
        let file = files.path().join(format!("{sample}.hirsel"));
        fs::write(&file, &fence.source).unwrap();
        let source = ModuleSource {
            package_path: None,
            foreign: None,
            captured: None,
            file,
            modules: vec![sample.clone()],
            signatures: fence.signatures,
        };
        let pkg = if let Some((name, host)) = &fence.context {
            assert_eq!(fences.len(), 1, "a package-context fence is checked alone");
            let pkg = library_id(name).unwrap();
            let module = format!("{}@{}/{}", pkg.name, pkg.version, host.modules.join("/"));
            origins.insert(module, fence);
            let file = source.file;
            libraries.push(pkg.clone());
            hosted = Some((
                pkg,
                ModuleSource {
                    package_path: None,
                    captured: None,
                    file,
                    ..host.clone()
                },
            ));
            continue;
        } else if fence.signatures {
            library.sources.push(source);
            core.clone()
        } else {
            let name = package(&sample);
            let mut dependencies = vec![core.clone()];
            dependencies.extend(fence.libraries.iter().map(|&library| {
                library_id(library)
                    .unwrap_or_else(|| panic!("{}: unknown package {library}", fence.location()))
            }));
            libraries.extend(dependencies.iter().skip(1).cloned());
            packages.push(PackageManifest {
                comptime: Default::default(),
                namespace: None,
                package: name.clone(),
                sources: vec![source],
                dependencies,
                toolchain: false,
            });
            name
        };
        let module = format!("{}@{}/{sample}", pkg.name, pkg.version);
        if fence.entry {
            assert_eq!(fences.len(), 1, "a check request selects a single entry");
            entry = DefPath::from_full(&format!("{module}/main"));
            assert!(entry.is_some());
        }
        origins.insert(module, fence);
    }
    packages.extend(load_libraries(libraries));
    if let Some((pkg, source)) = hosted {
        let host = packages.iter_mut().find(|p| p.package == pkg).unwrap();
        host.sources.push(source);
    }
    packages.push(library);
    let checked = Checked::check(CorpusManifest { core, packages }, files, entry.clone());
    let product = &checked.product;
    let mut seen = BTreeSet::new();
    let mut headlines = BTreeMap::<String, Vec<String>>::new();
    for diagnostic in product.machine_diagnostics().unwrap() {
        let primary = diagnostic.primary.as_ref().unwrap();
        let rule = diagnostic.rule.as_deref().unwrap_or("");
        let fence = origins.get(&primary.module).copied();
        if let Some(fence) = fence {
            let site = DiagnosticPaths::default().render_span(
                Path::new(QUOTED_FILE),
                None,
                fence.source.as_bytes(),
                hirsel_core_syntax::Span {
                    start: primary.span.start,
                    end: primary.span.end,
                },
            );
            headlines
                .entry(primary.module.clone())
                .or_default()
                .push(headline(&site, rule, &diagnostic.message));
        }
        if fence.is_some_and(|f| f.rules.contains(rule)) {
            seen.insert((primary.module.clone(), rule.to_owned()));
        } else {
            failures.push((
                fence,
                format!(
                    "{}: unexpected {} ({})",
                    diagnostic_location(fence, primary),
                    rule,
                    diagnostic.message
                ),
            ));
        }
    }
    for (module, fence) in &origins {
        for rule in &fence.rules {
            if !seen.contains(&(module.clone(), rule.clone())) {
                let location = fence.location();
                failures.push((
                    Some(fence),
                    format!("{location}: stale marker: the fence is not refused with {rule}"),
                ));
            }
        }
        if let Some((line, quoted)) = &fence.quoted {
            let live = headlines
                .get(module)
                .map_or(String::new(), |lines| lines.join("\n"));
            if quoted.trim_end() != live {
                let path = fence.path.display();
                failures.push((
                    Some(fence),
                    format!("{path}:{line}: quoted refusal differs from live output:\n{live}"),
                ));
            }
        }
    }
    for gap in product.machine_incomplete().unwrap() {
        let primary = gap.primary.as_ref().unwrap();
        let fence = origins.get(&primary.module).copied();
        if fence.is_none_or(|f| f.rules.is_empty()) {
            failures.push((
                fence,
                format!(
                    "{}: incomplete check ({})",
                    diagnostic_location(fence, primary),
                    gap.message
                ),
            ));
        }
    }
    for resource in product.machine_resources().unwrap() {
        let primary = resource.primary.as_ref().unwrap();
        let fence = origins.get(&primary.module).copied();
        failures.push((
            fence,
            format!(
                "{}: resource refusal ({})",
                diagnostic_location(fence, primary),
                resource.message
            ),
        ));
    }
    if let Some(run) = fences.first().and_then(|fence| fence.run.as_ref()) {
        let location = fences[0].location();
        if !product.accepted() {
            failures.push((
                Some(fences[0]),
                format!("{location}: run skipped after check failure"),
            ));
        } else if let Err(error) = evaluate(product, entry.unwrap(), run) {
            failures.push((Some(fences[0]), format!("{location}: {error}")));
        }
    }
    failures
}

fn evaluate(
    product: &hirsel_core_driver::CheckProduct,
    entry: DefPath,
    run: &Run,
) -> Result<(), String> {
    const ROOT_LIMIT: u64 = 1_048_576;
    const INSTRUCTIONS: u64 = 1_000_000_000;
    let root = Identity::plain(entry.clone());
    let units = product
        .units(
            [root.clone()],
            hirsel_core_driver::InstanceLimit::fixed(65_536),
        )
        .map_err(|e| format!("{e:?}"))?;
    let revisions = units
        .revisions()
        .ok_or("missing revisions for the reached units")?
        .into_iter()
        .map(|(identity, revision)| (identity.digest(), revision))
        .collect();
    let (module, function) =
        hirsel_core_materialize::join(&units.modules().map_err(|e| e.to_string())?, &root)?;
    hirsel_core_ir::wf::module(&module).map_err(|e| format!("invalid IR: {e}"))?;

    let signature = &module.signatures[module.functions[function.index()].signature.index()];
    let layouts = compute(&module.types).map_err(|e| format!("invalid layout: {e:?}"))?;
    let result = signature.dest.ok_or("main has no Result destination")?;
    let Layout::Fixed(layout) = &layouts[result.index()].layout else {
        return Err("main's Result has no fixed layout".into());
    };
    let tag = layout.tag.ok_or("main's Result has no variant tag")?;
    let mut destination = vec![0; layout.size as usize];
    // Each declared capability receives its model provider's first handle.
    let grants = vec![0; signature.params.len()];
    let sources = product
        .native_sources(&hirsel_core_ir::source::anchored_items(&module))
        .map_err(|e| e.to_string())?;
    let sites = sources
        .item_sites(&module.items)
        .map_err(|e| e.to_string())?;
    let show = product.entry_error_text(&entry, &module, result.index())?;
    let mut text = None;
    let evaluated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        eval::run_entry(
            &module,
            function,
            &grants,
            ROOT_LIMIT,
            eval::Nans::Canonical,
            Some(&mut destination),
            INSTRUCTIONS,
            &revisions,
            false,
            &sites,
            None,
            show.as_ref().map(|show| (show, &mut text)),
        )
        .0
    }));
    let report = evaluated.map_err(|panic| {
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("unknown panic payload");
        format!("evaluator panicked: {message}")
    })?;
    let mut errors = Vec::new();
    if report.stdout != run.stdout.as_bytes() {
        errors.push(format!(
            "stdout was {:?}, expected {:?}",
            String::from_utf8_lossy(&report.stdout),
            run.stdout
        ));
    }
    match (&run.outcome, &report.outcome) {
        (ExpectedOutcome::Success, eval::Outcome::Returned(_)) => {
            let mut word = [0; 8];
            let width = tag.width as usize;
            let start = tag.offset as usize;
            word[..width].copy_from_slice(&destination[start..start + width]);
            let case = case_of(&tag, u64::from_le_bytes(word));
            if case != 0 {
                errors.push(format!("main returned Result case {case}, expected Ok"));
            }
        }
        (ExpectedOutcome::Error { stderr }, eval::Outcome::Returned(_)) => {
            let actual = text.as_ref().map(|text| format!("error: {text}"));
            if actual.as_deref() != Some(stderr.as_str()) {
                errors.push(format!("error line was {actual:?}, expected {stderr:?}"));
            }
        }
        (ExpectedOutcome::Failure { cause, site }, eval::Outcome::Failed(causes)) => {
            let actual_site = report.sites.first().copied().flatten().and_then(|anchor| {
                sources
                    .positions()
                    .position(&module.items[anchor.item.index()], anchor.start)
                    .map(|(_, line, column)| (line, column))
            });
            if causes.first() != Some(cause) || actual_site != Some(*site) {
                errors.push(format!(
                    "failure was {causes:?} at {actual_site:?}, expected {cause} at {}:{}",
                    site.0, site.1
                ));
            }
        }
        _ => errors.push(format!("unexpected run outcome {:?}", report.outcome)),
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Checks fragments together and each entry alone, as one request selects one entry.
fn check_all<'a>(fences: &[&'a Fence]) -> Vec<(Option<&'a Fence>, String)> {
    let (entries, fragments): (Vec<_>, Vec<_>) = fences
        .iter()
        .partition(|fence| fence.entry || fence.context.is_some());
    let mut failures = check_fences(&fragments);
    for entry in entries {
        failures.extend(check_fences(&[entry]));
    }
    failures
}

#[test]
fn every_live_spec_fence_checks_its_claim() {
    hirsel_core_eval::validate::install();
    let spec = repo().join("docs/spec");
    let mut paths = fs::read_dir(&spec)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "md"))
        // Unicode documents std extensions under the core names `char` and `string`.
        .map(|path| {
            (
                path.file_name().is_some_and(|name| name == "unicode.md"),
                path,
            )
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths.extend(documents());
    let mut failures = Vec::new();
    let fences = paths
        .iter()
        .flat_map(|(uses_std, path)| read_fences(path, *uses_std, &mut failures))
        .collect::<Vec<_>>();
    let (unbuilt, live): (Vec<_>, Vec<_>) = fences.iter().partition(|fence| fence.unbuilt);
    let (api, live): (Vec<_>, Vec<_>) = live
        .into_iter()
        .partition(|fence| fence.signature_module.is_some());
    let refused = live.iter().filter(|fence| !fence.rules.is_empty()).count();
    let runs = live.iter().filter(|fence| fence.run.is_some()).count();
    let positive = live.len() - refused - runs;
    println!(
        "spec fences: {refused} refused, {positive} positive, {runs} run, {} API listings, {} unbuilt",
        api.len(),
        unbuilt.len()
    );
    assert!(
        refused > 0 && positive > 0 && runs > 0,
        "spec corpus is incomplete"
    );
    failures.extend(check_all(&live).into_iter().map(|(_, failure)| failure));
    failures.extend(signatures::check(&api));
    // A `hirsel unbuilt` fence that already checks as its comments say (refused for
    // each rule it cites, or accepted) shows a built feature: its mark is stale.
    let unbuilt_failures = check_all(&unbuilt);
    if unbuilt_failures.iter().all(|(fence, _)| fence.is_some()) {
        for fence in &unbuilt {
            if !unbuilt_failures
                .iter()
                .any(|(failed, _)| failed.is_some_and(|f| std::ptr::eq(f, *fence)))
            {
                let claim = if fence.rules.is_empty() {
                    "accepted".to_owned()
                } else {
                    format!(
                        "refused for {}",
                        Vec::from_iter(fence.rules.iter().cloned()).join(", ")
                    )
                };
                failures.push(format!(
                    "{}: the `hirsel unbuilt` fence is {claim} as it says; remove the mark",
                    fence.location()
                ));
            }
        }
    } else {
        failures.extend(
            unbuilt_failures
                .into_iter()
                .filter(|(fence, _)| fence.is_none())
                .map(|(_, failure)| format!("unbuilt fences: {failure}")),
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The `hirsel ...` commands a document teaches: inline code spans outside fences, and
/// lines of shell or untagged fences, each cut at comments and shell separators.
fn taught_commands(markdown: &str) -> Vec<(usize, String)> {
    let mut commands = Vec::new();
    let mut fence = None;
    for (at, line) in markdown.lines().enumerate() {
        let trimmed = line.trim();
        if let Some(info) = trimmed.strip_prefix("```") {
            fence = if fence.is_some() {
                None
            } else {
                Some(info.to_owned())
            };
            continue;
        }
        let segments = match fence.as_deref() {
            None => line.split('`').skip(1).step_by(2).collect(),
            Some("" | "sh" | "console") => vec![trimmed.strip_prefix("$ ").unwrap_or(trimmed)],
            Some(_) => Vec::new(),
        };
        for segment in segments {
            let segment = segment.split(" #").next().unwrap();
            for part in segment.split(['|', ';', '&']) {
                let part = part.trim();
                if part.starts_with("hirsel ") {
                    commands.push((at + 1, part.to_owned()));
                }
            }
        }
    }
    commands
}

/// Shell-style words: whitespace splits them, and single or double quotes group them.
fn shell_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = None::<String>;
    let mut quote = None;
    for c in command.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// Why a taught `hirsel` command does not name a live command and its flags, if it does
/// not. The command table and its flags come from `hirsel-cli-args`, which the CLI parses
/// with; placeholders such as `DIR` or `<RULE>` stand where positionals go.
fn command_error(command: &str) -> Option<String> {
    let words = shell_words(command);
    let mut args = &words[1..];
    if args.first().is_some_and(|word| word == "help") {
        args = &args[1..];
        if args.is_empty() || args[0].starts_with('<') {
            return None;
        }
    }
    let first = args.first()?;
    if first == "--version" || first == "--help" {
        return None;
    }
    if let Err(error) = hirsel_cli_args::named(first) {
        return Some(error);
    }
    let path = hirsel_cli_args::command_path(args);
    let spec = hirsel_cli_args::describe(hirsel_cli_args::named(path).unwrap());
    let rest = &args[path.split(' ').count()..];
    let subcommands = spec["subcommands"].as_array().unwrap();
    if let Some(word) = rest.first().filter(|word| {
        !subcommands.is_empty()
            && word.bytes().all(|c| c.is_ascii_lowercase() || c == b'-')
            && !word.starts_with('-')
    }) {
        return Some(format!("`{path}` has no subcommand `{word}`"));
    }
    let names = spec["options"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|option| option["names"].as_array().unwrap())
        .map(|name| name.as_str().unwrap())
        .collect::<BTreeSet<_>>();
    for word in rest {
        let word = word
            .trim_start_matches(['[', '('])
            .trim_end_matches([']', ')']);
        if word == "--" || word.ends_with("...") {
            break;
        }
        let flag = word.split('=').next().unwrap();
        if flag.starts_with('-') && flag.len() > 1 && !names.contains(flag) {
            return Some(format!("`{path}` has no flag `{flag}`"));
        }
    }
    None
}

/// The `commands` gate: a document that teaches a retired command or flag sends agents to
/// a CLI that refuses it. (`docs/building.md` once taught `hirsel primer`.)
#[test]
fn every_taught_command_names_a_live_command() {
    let mut failures = Vec::new();
    for (path, gates) in registry() {
        if !gates.iter().any(|gate| gate == "commands") {
            continue;
        }
        let markdown = fs::read_to_string(&path).unwrap();
        for (line, command) in taught_commands(&markdown) {
            if let Some(error) = command_error(&command) {
                failures.push(format!("{}:{line}: {command}: {error}", path.display()));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
