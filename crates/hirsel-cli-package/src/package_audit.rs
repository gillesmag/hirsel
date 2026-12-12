use hirsel_cli_args::{AuditOption, Request};
use hirsel_pkg::package_content::{Id, Root};

use hirsel_core_driver::reachability::authority::card::{
    Card, Cards, Reached, carried_names, names,
};
use hirsel_core_driver::{CheckRequest, Driver};
use hirsel_pkg::package_lock::{Mode, Row};
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::package_lock::{Lock, make_rows};
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

type Failure = Box<dyn std::error::Error>;

#[derive(Default)]
pub(crate) struct Checked {
    pub(crate) cards: Cards,
    pub(crate) authority: Vec<String>,
    pub(crate) authority_violations:
        Vec<hirsel_core_driver::reachability::authority::AuthorityViolation>,
}

/// Typed dependency-check error carrying structured compiler `Diagnostic`s for `Envelope.diagnostics`.
#[derive(Debug)]
pub struct PackageCheckError {
    pub id: Id,
    pub diagnostics: Vec<hirsel_envelope::Diagnostic>,
}

impl std::fmt::Display for PackageCheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} does not check", self.id)
    }
}

impl std::error::Error for PackageCheckError {}

/// A surface with no envelope to carry a failed check's diagnostics writes their human renderings
/// to `out` before its one-line refusal, so the reason reaches the caller.
pub(crate) fn surface(error: Failure, out: &mut dyn std::io::Write) -> Failure {
    if let Some(failure) = error.downcast_ref::<PackageCheckError>() {
        for rendered in failure
            .diagnostics
            .iter()
            .filter_map(|d| d.rendered.as_ref())
        {
            // The refusal itself still names the package if the stream is gone.
            let _ = out.write_all(rendered.as_bytes());
        }
    }
    error
}

/// Published libraries have already been hashed and verified in this resolution.
/// Workspace and toolchain sources, including tests, are hashed from their capture.
fn check_key(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: &CheckRequest,
    verified: &BTreeMap<hirsel_core_ids::PackageId, Root>,
) -> std::io::Result<Option<hirsel_core_ids::ContentHash>> {
    let mut packages = Vec::new();
    for package in &request.inputs.packages {
        let published = verified.get(&package.package).is_some_and(|root| {
            package.namespace.as_ref().and_then(|ns| ns.root)
                == Some(hirsel_core_ids::ContentHash(root.0))
        });
        let mut sources = Vec::new();
        for source in &package.sources {
            let Some(captured) = &source.captured else {
                return Ok(None);
            };
            sources.push((
                source,
                source.name(request.manifest.as_deref())?,
                captured.test,
                (!published || captured.test)
                    .then(|| hirsel_core_ids::ContentHash::of_bytes(&captured.bytes)),
            ));
        }
        packages.push((
            &package.package,
            &package.dependencies,
            &package.namespace,
            package.toolchain,
            sources,
        ));
    }
    let inputs = hirsel_core_driver::encode(&(
        compiler.0,
        &request.inputs.core,
        &request.entry,
        packages,
        hirsel_core_driver::request_record::Limits::current(),
    ))?;
    Ok(Some(hirsel_core_ids::ContentHash::of_parts(
        "hirsel.package-authority.v3",
        [&inputs[..]],
    )))
}

#[derive(Serialize, Deserialize)]
struct Authority {
    cards: Cards,
    facts: hirsel_core_driver::reachability::authority::Facts,
}

pub(crate) fn check(
    compiler: hirsel_core_ids::CompilerIdentity,
    resolved: &Resolution,
    selected: Option<&Id>,
) -> Result<Checked, Failure> {
    check_with_libraries(
        compiler,
        resolved,
        selected,
        resolved.workspace.library_root(),
        true,
    )
}

pub(crate) fn check_with_libraries(
    compiler: hirsel_core_ids::CompilerIdentity,
    resolved: &Resolution,
    selected: Option<&Id>,
    libraries: Option<&Path>,
    include_tests: bool,
) -> Result<Checked, Failure> {
    let mut checked = Checked::default();
    let mut driver = Driver::for_package_check(compiler).with_diagnostic_paths(
        hirsel_core_driver::diagnostics::DiagnosticPaths::from_env(false)?,
    );
    let verified = resolved
        .published
        .iter()
        .filter(|(id, root)| {
            !resolved.workspace.members.contains_key(*id) && resolved.libraries.contains_key(*root)
        })
        .map(|(id, root)| (id.compiler_id(), *root))
        .collect();
    let store = hirsel_config_schema::user_config::compiler_store()?;
    let cache = hirsel_core_driver::Store::cas(&store)?;
    for (id, member) in &resolved.workspace.members {
        if member.supplied() || selected.is_some_and(|selected| selected != id) {
            continue;
        }
        let app = resolved.package_dir(
            id,
            include_tests,
            hirsel_core_driver::installation::installed_packages,
        )?;
        let mut request = CheckRequest::from_app(app, libraries, &store)?;
        request.inputs.normalise(request.manifest.as_deref());
        let key = check_key(compiler, &request, &verified)?;
        if let Some(key) = key
            && let Some(bytes) = cache.get(key)?
            && let Some(authority) = hirsel_core_driver::decode::<Authority>(&bytes)
        {
            let result = hirsel_core_driver::reachability::authority::enforce(
                &authority.facts,
                &request.inputs,
            );
            if !matches!(result, Ok(false)) {
                if let Err(error) = result {
                    if let Some(violations) = error
                        .get_ref()
                        .and_then(|e| {
                            e.downcast_ref::<hirsel_core_driver::reachability::authority::AuthorityViolations>()
                        })
                    {
                        checked.authority_violations.extend(violations.0.clone());
                    }
                    let error = error.to_string();
                    if !checked.authority.contains(&error) {
                        checked.authority.push(error);
                    }
                }
                hirsel_pkg::package_store::trace_work(
                    || serde_json::json!({"authority_cache_hits": 1}),
                );
                for (id, card) in authority.cards {
                    checked.cards.entry(id).or_default().merge(&card);
                }
                continue;
            }
        }
        hirsel_pkg::package_store::trace_work(|| serde_json::json!({"authority_checks": 1}));
        let product = driver.check_for_authority(request)?;
        if !product.accepted() {
            let diagnostics = product.all_machine_diagnostics()?;
            return Err(Box::new(PackageCheckError {
                id: id.clone(),
                diagnostics,
            }));
        }
        if let Some(key) = key {
            cache.put_keyed(
                key,
                &hirsel_core_driver::encode(&(
                    product.authority_cards(),
                    product.authority_facts(),
                ))?,
            )?;
        }
        if let Some(error) = product.authority_refusal()
            && !checked.authority.iter().any(|existing| existing == error)
        {
            checked.authority.push(error.to_owned());
        }
        checked
            .authority_violations
            .extend(product.authority_violations().iter().cloned());
        for (id, card) in product.authority_cards() {
            checked.cards.entry(id.clone()).or_default().merge(card);
        }
    }
    Ok(checked)
}

#[derive(Serialize)]
struct BindingRow {
    row: String,
    authority: Option<Vec<&'static str>>,
}

fn audited_packages<'a>(
    resolution: &'a Resolution,
    rows: &'a BTreeMap<Id, Row>,
    roots: &BTreeSet<&'a Id>,
) -> BTreeSet<&'a Id> {
    let mut pending: Vec<_> = roots.iter().copied().collect();
    let mut packages = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if let Some(row) = rows.get(id)
            && !row.is_toolchain()
            && packages.insert(id)
        {
            if let Some(member) = resolution.workspace.members.get(id) {
                pending.extend(
                    resolution
                        .workspace
                        .linked_aliases(member, roots.contains(id))
                        .map(|(_, child)| child),
                );
            } else {
                pending.extend(&row.edges);
            }
        }
    }
    packages
}

fn bindings(
    resolution: &Resolution,
    roots: &BTreeSet<&Id>,
    packages: &BTreeSet<&Id>,
) -> BTreeMap<Id, Vec<BindingRow>> {
    let mut rows = BTreeMap::<_, Vec<_>>::new();
    for (id, member) in &resolution.workspace.members {
        if !packages.contains(id) {
            continue;
        }
        for (alias, child) in resolution
            .workspace
            .linked_aliases(member, roots.contains(id))
        {
            let (field, authority) = if member.aliases.contains_key(alias) {
                ("dependencies", member.ceilings.get(alias).copied())
            } else {
                (
                    "tests.dependencies",
                    Some(resolution.workspace.alias_allowance(member, alias, true)),
                )
            };
            rows.entry(child.clone()).or_default().push(BindingRow {
                row: format!("{}: {field}.{alias}", member.manifest_path.display()),
                authority: authority.map(names),
            });
        }
    }
    for (id, root) in &resolution.published {
        if !packages.contains(id) || resolution.workspace.members.contains_key(id) {
            continue;
        }
        for (alias, (child, _)) in &resolution.libraries[root].content.bindings {
            rows.entry(child.clone()).or_default().push(BindingRow {
                row: format!("{id}: dependencies.{alias}"),
                authority: None,
            });
        }
    }
    rows
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CarriedProjection {
    pub takes: Vec<&'static str>,
    pub returns: Vec<&'static str>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ReachedProjection<'a> {
    pub operations: &'a std::collections::BTreeSet<String>,
    pub kinds: Vec<&'static str>,
    pub provided: Vec<&'static str>,
    pub contained: &'a std::collections::BTreeSet<String>,
    pub unresolved: Option<&'a str>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CardProjection<'a> {
    pub carried: BTreeMap<&'a str, CarriedProjection>,
    pub reached: BTreeMap<&'a str, ReachedProjection<'a>>,
    pub verdict: hirsel_core_driver::reachability::authority::card::Verdict,
}

/// Reusable §11 CoreIR authority card projection shared by `hirsel audit`,
/// registry `check_library`, and Slice I's audit output.
pub fn project_card(card: &Card) -> CardProjection<'_> {
    let carried = card
        .exports
        .iter()
        .filter_map(|(export, info)| {
            let carried = info.carried;
            (carried.takes | carried.returns != 0).then(|| {
                (
                    export.as_str(),
                    CarriedProjection {
                        takes: carried_names(carried.takes),
                        returns: carried_names(carried.returns),
                    },
                )
            })
        })
        .collect::<BTreeMap<_, _>>();
    let reached = card
        .exports
        .iter()
        .map(|(export, info)| {
            (
                export.as_str(),
                ReachedProjection {
                    kinds: names(info.reached.kinds),
                    operations: &info.reached.operations,
                    provided: names(info.reached.provided),
                    contained: &info.reached.contained,
                    unresolved: info.reached.unresolved.as_deref(),
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    CardProjection {
        carried,
        reached,
        verdict: card.verdict(),
    }
}

fn witness_json(reached: &Reached) -> serde_json::Value {
    reached
        .witnesses()
        .map(|(kind, path)| (kind.to_owned(), path.into()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The card as `audit --json` prints it: the shared projection, and for the package and
/// each export the witness path of every reached kind. The package's paths are the ones
/// the `authority exceeded` refusal prints.
fn card_json(card: &Card) -> serde_json::Value {
    let mut json =
        serde_json::to_value(project_card(card)).expect("authority card projection serializes");
    json["witness"] = witness_json(&card.reached);
    for (name, export) in &card.exports {
        json["reached"][name.as_str()]["witness"] = witness_json(&export.reached);
    }
    json
}

#[derive(Clone, Copy)]
struct AuditMode {
    lock: Mode,
    include_tests: bool,
}

impl AuditMode {
    fn resolve(
        self,
        directory: &Path,
        store: PackageSources,
        libraries: Option<&Path>,
    ) -> Result<Resolution, Failure> {
        let workspace = Workspace::discover_for(directory, false)?
            .ok_or("audit requires a package manifest")?
            .with_library_root(libraries);
        let resolution = if self.include_tests {
            Resolution::resolve_tests(workspace, store, self.lock.offline)?
        } else {
            Resolution::resolve(workspace, store, self.lock.offline)?
        };
        if self.lock.locked {
            Lock::compare(&resolution, self.lock)?;
        }
        Ok(resolution)
    }

    fn check(
        self,
        compiler: hirsel_core_ids::CompilerIdentity,
        resolution: &Resolution,
    ) -> Result<Checked, Failure> {
        check_with_libraries(
            compiler,
            resolution,
            resolution.workspace.member.as_ref(),
            resolution.workspace.library_root(),
            self.include_tests,
        )
    }
}

/// The cards of the workspace's own packages at `directory`, and the rows they exceed.
fn member_cards(
    compiler: hirsel_core_ids::CompilerIdentity,
    directory: &Path,
    mode: AuditMode,
    store: PackageSources,
    libraries: Option<&Path>,
) -> Result<(BTreeMap<Id, Card>, Vec<String>), Failure> {
    let resolution = mode.resolve(directory, store, libraries)?;
    let mut checked = mode.check(compiler, &resolution)?;
    let cards = resolution
        .workspace
        .members
        .keys()
        .filter_map(|id| Some((id.clone(), checked.cards.remove(&id.compiler_id())?)))
        .collect();
    Ok((cards, checked.authority))
}

/// `audit --since REV`: the per-export diff of each of the workspace's own packages
/// between a Git revision and the working tree (packages.md section 12).
fn since(
    compiler: hirsel_core_ids::CompilerIdentity,
    directory: &Path,
    revision: &str,
    json: bool,
    mode: AuditMode,
    store: impl Fn() -> Result<PackageSources, Failure>,
    libraries: Option<&Path>,
) -> Result<i32, Failure> {
    let package = directory.canonicalize()?;
    let (head, exceeded) = member_cards(compiler, &package, mode, store()?, libraries)?;
    let captured = crate::revision::Captured::of(&package, revision)
        .map_err(|error| format!("cannot read revision {revision}: {error}"))?;
    let base_libraries = if let Some(root) = libraries {
        let root = root.canonicalize()?;
        Some(if captured.holds(&root) {
            captured.place(&root)?
        } else {
            root
        })
    } else {
        None
    };
    let (base, _) = member_cards(
        compiler,
        &captured.place(&package)?,
        // The revision's own lock is history: it is never refused as stale.
        AuditMode {
            lock: Mode {
                locked: false,
                ..mode.lock
            },
            ..mode
        },
        store()?,
        base_libraries.as_deref(),
    )
    .map_err(|error| format!("cannot audit revision {revision}: {error}"))?;
    let gone = Card::default();
    let mut refused = !exceeded.is_empty();
    let mut packages = Vec::new();
    let mut changed = false;
    let mut reasons = Vec::new();
    for id in head.keys().chain(base.keys()).collect::<BTreeSet<_>>() {
        let after = head.get(id).unwrap_or(&gone);
        let diff = crate::package_update::report::Diff::between(base.get(id), after);
        if diff.widens() {
            reasons.push(format!("{id}: authority widened since {revision}"));
        }
        if diff.removes_noalloc() {
            reasons.push(format!("{id}: public noalloc removed since {revision}"));
        }
        if let Some(unresolved) = &after.reached.unresolved {
            reasons.push(format!("{id}: unresolved authority ({unresolved})"));
        }
        refused |= diff.widens() || diff.removes_noalloc() || after.reached.unresolved.is_some();
        if diff.is_empty() {
            continue;
        }
        changed = true;
        if json {
            packages.push(serde_json::json!({"id": id.to_string(), "diff": diff}));
        } else {
            println!("{id} since {revision}");
            diff.print();
        }
    }
    if json {
        use hirsel_cli_output::{
            Diagnostic, DiagnosticKind, Envelope, ExitClass, Failure, Refusal, RefusalCode,
            RetryPolicy,
        };
        let mut env = Envelope::read("audit");
        env.set_result(serde_json::json!({"since": revision, "packages": packages}));
        if refused {
            let mut diags: Vec<Diagnostic> = exceeded
                .iter()
                .map(|e| {
                    Diagnostic::error(
                        DiagnosticKind::Authority,
                        RefusalCode::AuthorityDenied,
                        e.clone(),
                    )
                })
                .collect();
            for reason in &reasons {
                diags.push(Diagnostic::error(
                    DiagnosticKind::Refusal,
                    RefusalCode::AuditFindings,
                    reason.clone(),
                ));
            }
            let code = if !exceeded.is_empty() {
                RefusalCode::AuthorityDenied
            } else {
                RefusalCode::AuditFindings
            };
            let msg = exceeded
                .first()
                .or(reasons.first())
                .cloned()
                .unwrap_or_else(|| format!("authority audit refused changes since {revision}"));
            let refusal = Refusal::new(code, ExitClass::Invalid, msg, RetryPolicy::None, None);
            env.fail(Failure::with_diagnostics(refusal, diags));
        }
        return Ok(env.render(true));
    } else if !changed {
        println!("hirsel: authority unchanged since {revision}");
    }
    for error in &exceeded {
        eprintln!("hirsel: {error}");
    }
    Ok(if refused { 2 } else { 0 })
}

fn print_card(card: &Card) {
    println!("  carried authority");
    for (name, export) in &card.exports {
        let carried = export.carried;
        if carried.takes | carried.returns != 0 {
            println!(
                "    {name}: takes [{}], returns [{}]",
                carried_names(carried.takes).join(", "),
                carried_names(carried.returns).join(", ")
            );
        }
    }
    println!("  reached kinds");
    for (name, export) in &card.exports {
        let reached = &export.reached;
        print!("    {name}: [{}]", names(reached.kinds).join(", "));
        for op in &reached.operations {
            print!(" ({op})");
        }
        if reached.provided != 0 {
            print!(" (provides {})", names(reached.provided).join(", "));
        }
        for module in &reached.contained {
            print!(" (contained {module})");
        }
        if let Some(error) = &reached.unresolved {
            print!(" ({error})");
        }
        println!();
    }
    let verdict = match card.verdict() {
        hirsel_core_driver::reachability::authority::card::Verdict::Status(status) => {
            status.to_owned()
        }
        hirsel_core_driver::reachability::authority::card::Verdict::Kinds(kinds) => {
            kinds.join(", ")
        }
    };
    println!("  verdict: {verdict}");
}

/// The package mode `audit`'s `--locked`, `--offline` and `--frozen` give.
pub fn mode(options: &[AuditOption]) -> Mode {
    let flag = |flag| options.contains(&flag);
    Mode::of_flags(
        flag(AuditOption::Locked),
        flag(AuditOption::Offline),
        flag(AuditOption::Frozen),
    )
}

pub fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: Request<AuditOption>,
) -> Result<i32, Failure> {
    let directory = request
        .positional
        .as_deref()
        .map_or(Path::new("."), Path::new);
    let path = request
        .options
        .iter()
        .filter_map(|option| match option {
            AuditOption::PackageStore(path) => Some(PathBuf::from(path)),
            _ => None,
        })
        .last();
    let json = request.options.contains(&AuditOption::Json);
    let libraries = request
        .options
        .iter()
        .filter_map(|option| match option {
            AuditOption::Libraries(root) => Some(Path::new(root)),
            _ => None,
        })
        .last();
    let mode = AuditMode {
        lock: mode(&request.options),
        include_tests: !request.options.contains(&AuditOption::AuditRelease),
    };
    let open = || -> Result<PackageSources, Failure> {
        let mut settings = hirsel_config_schema::launch::Assignments::default();
        for option in &request.options {
            if let AuditOption::Setting(value) = option {
                settings.insert(value)?;
            }
        }
        Ok(
            PackageSources::with_transport(path.clone(), mode.lock.transport())?
                .bind_registry(settings)?,
        )
    };
    if let Some(revision) = request.options.iter().find_map(|option| match option {
        AuditOption::AuditSince(revision) => Some(revision),
        _ => None,
    }) {
        return since(compiler, directory, revision, json, mode, open, libraries);
    }
    let store = open()?;
    let mut registry = hirsel_pkg_registry::registry_select::Registry::new(&store)?;
    let resolution = mode
        .resolve(directory, store, libraries)
        .map_err(registry::audit_failure)?;
    let selected = resolution.workspace.member.as_ref();
    let findings = registry
        .graph(&resolution, selected)
        .map_err(registry::audit_failure)?;
    let affected = findings
        .values()
        .any(|f| f.status != "active" || !f.advisories.is_empty());
    let retired = findings.values().any(|finding| finding.status == "retired");
    let mut checked = mode.check(compiler, &resolution)?;
    let rows = make_rows(&resolution);
    let roots: BTreeSet<_> = resolution
        .workspace
        .members
        .iter()
        .filter(|(id, member)| {
            !member.supplied() && selected.is_none_or(|selected| selected == *id)
        })
        .map(|(id, _)| id)
        .collect();
    let audited = audited_packages(&resolution, &rows, &roots);
    let minimums: Vec<_> = roots
        .iter()
        .copied()
        .filter_map(|id| {
            let declared = resolution.minimum(id)?;
            let (requires, package) = audited_packages(&resolution, &rows, &BTreeSet::from([id]))
                .into_iter()
                .filter(|dependency| *dependency != id)
                .filter_map(|dependency| Some((resolution.minimum(dependency)?, dependency)))
                .max_by(|(a, aid), (b, bid)| a.cmp(b).then_with(|| bid.cmp(aid)))?;
            if !json {
                println!(
                    "{id}: min_hirsel {declared}; highest dependency minimum {requires} ({package})"
                );
            }
            Some(
                serde_json::json!({"member": id.to_string(), "min_hirsel": declared.to_string(),
                "dependency": package.to_string(), "requires": requires.to_string()}),
            )
        })
        .collect();
    let mut bindings = bindings(&resolution, &roots, &audited);
    let mut packages = Vec::new();
    let mut printed = false;
    for id in audited {
        let row = &rows[id];
        let (Some(version), Some(bindings)) = (row.version(), bindings.remove(id)) else {
            continue;
        };
        let finding = findings.get(id);
        let card = checked.cards.remove(&id.compiler_id());
        let assets = crate::assets::note(&resolution, id);
        if card.is_none() && finding.is_none() && assets.is_none() {
            continue;
        }
        if selected == Some(id) {
            continue;
        }
        let version = version.to_string();
        let minimum = resolution.minimum(id).map(|minimum| minimum.to_string());
        let root = row.root().map(|root: Root| root.to_string());
        let source = row.source_display();
        let tested: Vec<String> = row.tested().iter().map(ToString::to_string).collect();
        if json {
            packages.push(serde_json::json!({
                "id": id.to_string(), "version": version, "root": root, "source": source,
                "min_hirsel": minimum,
                "assets": assets, "registry": finding, "bindings": bindings, "tested": tested, "card": card.as_ref().map(card_json),
            }));
        } else {
            printed = true;
            println!(
                "{id} {version} {} ({})",
                root.as_deref().unwrap_or("member"),
                source
            );
            if let Some(minimum) = minimum {
                println!("  min_hirsel: {minimum}");
            }
            for binding in bindings {
                println!(
                    "  {}{}",
                    binding.row,
                    binding.authority.map_or_else(String::new, |kinds| {
                        format!(" authority = [{}]", kinds.join(", "))
                    })
                );
            }
            for tested in tested {
                println!("  tested: {tested}");
            }
            if let Some(finding) = finding {
                crate::package_audit::registry::report(finding, id);
            }
            if let Some(note) = assets {
                println!("  {note}");
            }
            if let Some(card) = card {
                print_card(&card);
            }
        }
    }
    let passed = !affected && checked.authority.is_empty();
    if json {
        use hirsel_cli_output::{
            Diagnostic, DiagnosticKind, Envelope, ExitClass, Failure, Refusal, RefusalCode,
            RetryPolicy,
        };
        let mut env = Envelope::read("audit");
        env.set_result(serde_json::json!({"packages": packages, "minimums": minimums}));
        if !passed {
            let mut diags: Vec<Diagnostic> = checked
                .authority_violations
                .iter()
                .map(|v| v.to_diagnostic())
                .collect();
            if diags.is_empty() {
                for error in &checked.authority {
                    diags.push(Diagnostic::error(
                        DiagnosticKind::Authority,
                        RefusalCode::AuthorityDenied,
                        error.clone(),
                    ));
                }
            }
            for (id, finding) in &findings {
                if finding.status != "active" {
                    diags.push(Diagnostic::error(
                        DiagnosticKind::Refusal,
                        RefusalCode::AuditFindings,
                        format!("{id}: status {}", finding.status),
                    ));
                }
                for (osv, _) in &finding.advisories {
                    diags.push(Diagnostic::error(
                        DiagnosticKind::Refusal,
                        RefusalCode::AuditFindings,
                        format!("{id}: advisory {osv}"),
                    ));
                }
            }
            let code = if !checked.authority.is_empty() {
                RefusalCode::AuthorityDenied
            } else {
                RefusalCode::AuditFindings
            };
            let msg = checked
                .authority
                .first()
                .cloned()
                .unwrap_or_else(|| "audit reported findings".into());
            let refusal = Refusal::new(code, ExitClass::Invalid, msg, RetryPolicy::None, None);
            let mut failure = Failure::with_diagnostics(refusal, diags);
            if retired {
                failure.diagnostics.push(Diagnostic::note(
                    DiagnosticKind::Refusal,
                    RefusalCode::AuditFindings,
                    registry::REPLACEMENT_HINT,
                ));
            }
            env.fail(failure);
        }
        return Ok(env.render(true));
    } else if passed && !printed {
        println!("Audit complete, 0 dependency rows reported.");
    }
    for error in &checked.authority {
        eprintln!("hirsel: {error}");
    }
    if retired {
        eprintln!("\nhint: {}", registry::REPLACEMENT_HINT);
    }
    Ok(if passed { 0 } else { 2 })
}

pub(crate) mod registry;

#[cfg(test)]
#[test]
fn a_surfaced_check_failure_writes_each_rendered_diagnostic_before_its_refusal() {
    use hirsel_envelope::{Diagnostic, DiagnosticKind, RefusalCode};
    let rendered = |text: &str| {
        let mut diagnostic = Diagnostic::error(
            DiagnosticKind::Refusal,
            RefusalCode::PackageCheckFailed,
            "refused",
        );
        diagnostic.rendered = Some(text.to_owned());
        diagnostic
    };
    let mut unrendered = rendered("");
    unrendered.rendered = None;
    let error: Failure = Box::new(PackageCheckError {
        id: Id {
            name: "store".into(),
            major: 1,
        },
        diagnostics: vec![
            rendered("error[OWN-14]: a.hirsel:3:5\n"),
            unrendered,
            rendered("error[CAP-4]: b.hirsel:9:1\n"),
        ],
    });
    let mut stderr = Vec::new();
    let error = surface(error, &mut stderr);
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        "error[OWN-14]: a.hirsel:3:5\nerror[CAP-4]: b.hirsel:9:1\n"
    );
    assert_eq!(error.to_string(), "store@1 does not check");
    // Any other failure passes through unwritten.
    let mut stderr = Vec::new();
    let error = surface("missing staged manifest".into(), &mut stderr);
    assert!(stderr.is_empty());
    assert_eq!(error.to_string(), "missing staged manifest");
}
