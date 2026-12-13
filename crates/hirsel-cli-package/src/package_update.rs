use crate::package_add::{
    acquire_any, current_scope, edit, git, options::Source, paths::lock_scope,
};
use crate::receipt::EditReceipt;
use hirsel_cli_args::{Request, UpdateOption};
use hirsel_cli_output::Failure as EditFailure;
use hirsel_pkg::package_content::{Id, Root};
use hirsel_pkg::package_dir::MANIFEST;
use hirsel_pkg::package_files::{Captured, open_directory, walk};
use hirsel_pkg::package_lock::{Mode, parse_rows};
use hirsel_pkg::package_manifest::{Dependency, Manifest, SourceLocation, name};
use hirsel_pkg::package_store::Libraries;
use hirsel_pkg::package_workspace::{Workspace, archive_path};
use hirsel_pkg_registry::package_lock::Lock;
use hirsel_pkg_registry::package_resolve::{MinimumBound, MinimumBounds, Resolution, select};
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_select::YoungTrials;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};

mod graph_delta;
pub(crate) mod intent;
pub(crate) mod plan;
#[path = "package_remove.rs"]
pub mod remove;
pub(crate) mod report;
pub(crate) mod transaction;
use report::Report;
use transaction::Edit;

type Failure = Box<dyn std::error::Error>;

enum Target<'a> {
    All,
    Alias(&'a str),
    AliasVersion(&'a str, name::Version),
    Identity(&'a str, Option<u32>),
    Version(Id, name::Version),
}

impl<'a> Target<'a> {
    fn parse(text: Option<&'a str>) -> Result<Self, Failure> {
        let Some(text) = text else {
            return Ok(Self::All);
        };
        let (package, version) = text
            .split_once('@')
            .map_or((text, None), |(p, v)| (p, Some(v)));
        if name::scoped(package) {
            return Ok(match version {
                None => Self::Identity(package, None),
                Some(major) if !major.contains('.') => {
                    Self::Identity(package, Some(major.parse()?))
                }
                Some(version) => {
                    let version =
                        name::Version::parse(version).ok_or("expected ID@MAJOR or ID@VERSION")?;
                    Self::Version(
                        Id {
                            name: package.to_owned(),
                            major: version.major,
                        },
                        version,
                    )
                }
            });
        }
        if name::alias(package) {
            return Ok(match version {
                None => Self::Alias(package),
                Some(v) => Self::AliasVersion(
                    package,
                    name::Version::parse(v).ok_or("expected ALIAS@VERSION")?,
                ),
            });
        }
        Err(format!("{text:?} is not a dependency alias or scoped identity").into())
    }

    fn version(&self) -> Option<(&Id, &name::Version)> {
        match self {
            Self::Version(id, version) => Some((id, version)),
            _ => None,
        }
    }

    fn includes(&self, id: &Id, alias: &str, scope: bool) -> bool {
        match self {
            Self::All => true,
            Self::Alias(target) | Self::AliasVersion(target, _) => scope && *target == alias,
            Self::Identity(package, major) => {
                id.name == *package && major.is_none_or(|m| m == id.major)
            }
            Self::Version(target, _) => *target == *id,
        }
    }
}

#[derive(Serialize)]
struct Rebound {
    row: String,
    old: String,
    new: String,
}

struct Refresh<'a> {
    registry: hirsel_pkg_registry::registry_select::Registry,
    constraints: hirsel_pkg_registry::registry_select::Constraints,
    bounds: MinimumBounds,
    running_bound: Option<MinimumBound>,
    blocked: BTreeMap<Id, String>,
    choices: BTreeMap<Id, BTreeSet<Root>>,
    editable: BTreeSet<(PathBuf, String, bool)>,
    workspace: &'a Workspace,
    store: &'a PackageSources,
    fetched: BTreeSet<String>,
    libraries: Libraries,
    rebound: Vec<Rebound>,
    captured: BTreeMap<SourceLocation, (Id, Root, SourceLocation)>,
    collect_refusals: bool,
    refusals: Vec<Failure>,
}

impl Refresh<'_> {
    fn capture(
        &mut self,
        source: &SourceLocation,
        id: &Id,
        before: Root,
    ) -> Result<Option<(Root, SourceLocation)>, Failure> {
        let requested = match source {
            SourceLocation::Archive(path) => Source::Archive(path.clone()),
            SourceLocation::Url(url) => Source::Url(url.clone()),
            SourceLocation::Registry(_) => unreachable!(),
            SourceLocation::Git(git) => {
                if git.reference.is_none() && self.store.cache.supplies(Some(source), before)? {
                    return Ok(None);
                }
                Source::Git(git::Request {
                    url: git.url.clone(),
                    dir: git.dir.clone(),
                    reference: Some(git.reference.clone().unwrap_or_else(|| git.rev.clone())),
                })
            }
        };

        if !self.captured.contains_key(source) {
            let (bundle, fresh, _, fetched, _) = acquire_any(
                &requested,
                self.store,
                self.workspace,
                &self.workspace.directory,
            )?;
            let actual = &bundle.entries[&bundle.head].content.id;
            hirsel_pkg::package_content::check_identity(id, bundle.head, actual)?;
            let fresh = fresh.ok_or("a refreshed bundle must have a source")?;
            self.store.cache.install(&bundle)?;
            self.store.cache.record(&fresh.to_string(), bundle.head)?;
            self.fetched.insert(fresh.to_string());
            self.captured
                .insert(source.clone(), (actual.clone(), bundle.head, fresh));
            self.libraries.extend(bundle.entries);
            self.fetched.extend(fetched);
        }
        let (actual, root, fresh) = &self.captured[source];
        hirsel_pkg::package_content::check_identity(id, *root, actual)?;
        Ok(Some((*root, fresh.clone())))
    }

    #[allow(clippy::too_many_arguments)]
    fn refresh_row(
        &mut self,
        file: &mut Edit,
        alias: &str,
        dependency: &Dependency,
        id: &Id,
        before: Root,
        source: &SourceLocation,
        target: &Target<'_>,
        shared: bool,
        alias_scope: bool,
        young: &mut YoungTrials,
    ) -> Result<(), Failure> {
        let source = match source {
            SourceLocation::Archive(path) => {
                let root_relative = archive_path(&file.relative, path)
                    .ok_or("archive is not inside the workspace")?;
                SourceLocation::Archive(root_relative)
            }
            _ => source.clone(),
        };
        let (root, fresh) = if let SourceLocation::Registry(origin) = &source {
            let exact = match target {
                Target::Version(_, v) | Target::AliasVersion(_, v) => Some(v.clone()),
                _ => None,
            };
            let query = hirsel_pkg_registry::registry_select::Query {
                name: id.name.clone(),
                major: Some(id.major),
                exact,
            };
            let mut blocked = None;
            let choice = self.registry.select(
                &query,
                Some((origin, before, if alias_scope { alias } else { &id.name })),
                |id| self.bounds.get(id).or(self.running_bound.as_ref()),
                |root, version| {
                    let accepts = self.constraints.accepts(id, root, version);
                    if !accepts && blocked.is_none() {
                        blocked = self
                            .constraints
                            .blocking_exact(id, root)
                            .map(|pin| format!("{id} {version} {root} is blocked because {pin}"));
                    }
                    accepts
                },
            );
            let choice = match (choice, blocked) {
                (Ok(choice), Some(blocked)) => {
                    self.blocked.insert(id.clone(), blocked);
                    choice
                }
                (Err(error), Some(blocked))
                    if error.is::<hirsel_pkg_registry::registry_select::NoEligible>() =>
                {
                    return Err(format!("{error}\n{blocked}").into());
                }
                (result, _) => result?,
            };
            let choice = choice.for_trial(self.store, young)?;
            self.choices
                .entry(id.clone())
                .or_default()
                .insert(choice.root);
            self.editable
                .insert((file.relative.clone(), alias.to_owned(), shared));
            self.libraries.insert(choice.root, choice.library);
            (choice.root, source.clone())
        } else {
            let Some(refresh) = self.capture(&source, id, before)? else {
                return Ok(());
            };
            refresh
        };
        if root == before && fresh == source {
            return Ok(());
        }
        let declared = match dependency {
            Dependency::Published(_, _, Some(SourceLocation::Archive(path)), _) => {
                SourceLocation::Archive(path.clone())
            }
            _ => fresh.clone(),
        };
        let form = edit::Form::Published(root, Some(&declared));
        let text = if shared {
            edit::shared(&file.after.bytes, alias, id, &form, None, false)?
        } else {
            edit::binding(&file.after.bytes, alias, id, &form, None)?
        };
        file.replace(text);
        self.rebound.push(Rebound {
            row: format!(
                "{}: {}dependencies.{alias}",
                file.relative.join(MANIFEST).display(),
                if shared { "workspace." } else { "" }
            ),
            old: before.to_string(),
            new: root.to_string(),
        });
        Ok(())
    }

    fn rows(
        &mut self,
        file: &mut Edit,
        deps: &BTreeMap<String, Dependency>,
        target: &Target<'_>,
        shared: bool,
        alias_scope: bool,
        young: &mut YoungTrials,
    ) -> Result<(), Failure> {
        for (alias, dependency) in deps {
            let Dependency::Published(id, before, Some(source), _) = dependency else {
                continue;
            };
            if !target.includes(id, alias, alias_scope) {
                continue;
            }
            if let Err(error) = self.refresh_row(
                file,
                alias,
                dependency,
                id,
                *before,
                source,
                target,
                shared,
                alias_scope,
                young,
            ) {
                if self.collect_refusals {
                    self.refusals.push(error);
                } else {
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}

fn combine_refusals(mut refusals: Vec<Failure>) -> Failure {
    if refusals.len() == 1 {
        return refusals.pop().unwrap();
    }
    let mut seen = BTreeSet::new();
    let mut unique = Vec::new();
    for error in refusals {
        let text = error.to_string();
        if seen.insert(text.clone()) {
            unique.push(text);
        }
    }
    if unique.len() == 1 {
        return unique.pop().unwrap().into();
    }
    format!(
        "{} refusals in update plan:\n{}",
        unique.len(),
        unique
            .into_iter()
            .map(|text| format!("- {}", text.replace('\n', "\n  ")))
            .collect::<Vec<_>>()
            .join("\n")
    )
    .into()
}

fn directory(workspace: &Workspace, relative: &Path) -> Result<File, Failure> {
    if relative.as_os_str().is_empty() {
        return Ok(workspace.root.try_clone()?);
    }
    let dir = walk(&workspace.root, relative)
        .and_then(|item| item.directory())
        .map_err(|err| err.explain("workspace", "a directory"))?;
    Ok(open_directory(&hirsel_host_tools::fd_path(&dir)?)?)
}

fn overlay(workspace: &Workspace, cwd: &Path, edits: &[Edit]) -> Result<Workspace, Failure> {
    let edits: Vec<_> = edits
        .iter()
        .filter(|edit| edit.changed())
        .map(|edit| (&edit.dir, &edit.after))
        .collect();
    workspace
        .with_manifests(cwd, &edits, false)?
        .ok_or("workspace changed while hirsel update ran".into())
}

pub fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: Request<UpdateOption>,
) -> Result<i32, Failure> {
    let plan = request.options.contains(&UpdateOption::PackagePlan);
    let mut receipt = EditReceipt::new(
        "update",
        plan,
        request.options.contains(&UpdateOption::Json),
    );
    let outcome = std::env::current_dir()
        .map_err(Failure::from)
        .and_then(|cwd| execute(compiler, request, &cwd, &mut receipt));
    Ok(receipt.finish(outcome))
}

pub(crate) fn execute(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: Request<UpdateOption>,
    cwd: &Path,
    receipt: &mut EditReceipt,
) -> Result<(), Failure> {
    receipt.update_intent(cwd, &request);
    let plan_only = request.options.contains(&UpdateOption::PackagePlan);
    let mut settings = hirsel_config_schema::launch::Assignments::default();
    let mut path = None;
    let mut offline = false;
    let mut libraries = None;
    for option in request.options {
        match option {
            UpdateOption::Setting(value) => settings.insert(&value)?,
            UpdateOption::Libraries(root) => libraries = Some(PathBuf::from(root)),
            UpdateOption::Locked => return Err("hirsel update refuses --locked".into()),
            UpdateOption::Frozen => return Err("hirsel update refuses --frozen".into()),
            UpdateOption::Offline => offline = true,
            UpdateOption::PackagePlan | UpdateOption::Json => {}
            UpdateOption::PackageStore(store) => path = Some(PathBuf::from(store)),
        }
    }
    let target = Target::parse(request.positional.as_deref())?;
    let mode = Mode {
        locked: false,
        offline,
    };
    let transport = crate::progress::transport("update", mode, receipt.machine());
    let store = PackageSources::with_transport(path, transport)?.bind_registry(settings)?;
    let scope = lock_scope(cwd)?;
    let workspace = current_scope(cwd, &scope, "update")?.with_library_root(libraries.as_deref());
    receipt.target(
        &workspace.directory,
        workspace.member.as_ref().map(ToString::to_string),
    )?;
    let before_lock = Lock::capture(&workspace)?;
    let before_rows = before_lock
        .as_ref()
        .map(|lock| parse_rows(&lock.bytes))
        .transpose()?;
    let config = Manifest::parse(
        &workspace
            .captured_manifest(&scope)?
            .ok_or("workspace manifest disappeared")?
            .bytes,
        &workspace.directory.join(MANIFEST),
    )?;
    let selected = workspace.member.as_ref().map(|id| &workspace.members[id]);
    let mut inherited = selected.is_none();
    if let Target::Alias(alias) | Target::AliasVersion(alias, _) = target {
        match selected.and_then(|member| member.package.dependencies.get(alias)) {
            Some(Dependency::Inherited) => inherited = true,
            Some(_) => {}
            None if config
                .workspace
                .as_ref()
                .is_some_and(|w| w.dependencies.contains_key(alias)) =>
            {
                inherited = true;
            }
            None => {
                return Err(format!(
                    "no dependency alias {alias:?} in the current package or workspace"
                )
                .into());
            }
        }
    }
    let mut refresh = Refresh {
        registry: hirsel_pkg_registry::registry_select::Registry::new(&store)?,
        choices: Default::default(),
        editable: Default::default(),
        constraints: Default::default(),
        bounds: MinimumBounds::for_workspace(&workspace, &Libraries::new()),
        running_bound: MinimumBound::running()?,
        blocked: Default::default(),
        workspace: &workspace,
        store: &store,
        fetched: BTreeSet::new(),
        libraries: Libraries::new(),
        rebound: Vec::new(),
        captured: BTreeMap::new(),
        collect_refusals: plan_only,
        refusals: Vec::new(),
    };
    let alias_version = if let Target::AliasVersion(alias, version) = &target {
        let id = selected
            .and_then(|m| m.aliases.get(*alias))
            .cloned()
            .or_else(
                || match config.workspace.as_ref()?.dependencies.get(*alias)? {
                    Dependency::Published(id, ..) => Some(id.clone()),
                    _ => None,
                },
            )
            .ok_or("exact update requires a published dependency")?;
        if id.major != version.major {
            return Err(format!("{alias} binds {id}, outside {version}").into());
        }
        Some((id, version.clone()))
    } else {
        None
    };
    let mut tried = BTreeSet::new();
    let (mut edits, rebound, young) = loop {
        refresh.choices.clear();
        refresh.blocked.clear();
        refresh.rebound.clear();
        refresh.refusals.clear();
        let mut young = YoungTrials::default();
        let mut root = Edit::new(&workspace, scope.try_clone()?, PathBuf::new())?;
        if let Some(shared) = &config.workspace {
            refresh.rows(
                &mut root,
                &shared.dependencies,
                &target,
                true,
                inherited,
                &mut young,
            )?;
        }
        let mut edits = Vec::new();
        for (id, member) in &workspace.members {
            let alias_scope = !inherited && workspace.member.as_ref() == Some(id);
            if member.directory.as_os_str().is_empty() {
                refresh.rows(
                    &mut root,
                    &member.package.dependencies,
                    &target,
                    false,
                    alias_scope,
                    &mut young,
                )?;
            } else {
                let dir = directory(&workspace, &member.directory)?;
                let mut edit = Edit::new(&workspace, dir, member.directory.clone())?;
                refresh.rows(
                    &mut edit,
                    &member.package.dependencies,
                    &target,
                    false,
                    alias_scope,
                    &mut young,
                )?;
                if edit.changed() {
                    edits.push(edit);
                }
            }
        }
        if !refresh.refusals.is_empty() {
            return Err(combine_refusals(std::mem::take(&mut refresh.refusals)));
        }
        edits.push(root);

        let rebound = overlay(&workspace, cwd, &edits)?;
        if refresh.choices.is_empty() {
            break (edits, rebound, young);
        }
        let libs = hirsel_pkg_registry::package_resolve::registry_inputs(
            &rebound,
            &store,
            std::mem::take(&mut refresh.libraries),
            &mut refresh.fetched,
        )?;
        let constraints = hirsel_pkg_registry::registry_select::Constraints::from_graph(
            &rebound,
            &libs,
            |id, alias| {
                let member = &rebound.members[id];
                let inherited = matches!(
                    member.package.dependencies.get(alias),
                    Some(Dependency::Inherited)
                );
                let at = if inherited {
                    PathBuf::new()
                } else {
                    member.directory.clone()
                };
                refresh
                    .editable
                    .contains(&(at, alias.to_owned(), inherited))
            },
        );
        let bounds = MinimumBounds::for_workspace(&rebound, &libs);
        let fits = refresh.choices.iter().all(|(id, roots)| {
            roots.iter().all(|root| {
                libs.get(root).is_none_or(|lib| {
                    constraints.accepts(id, *root, &lib.content.version)
                        && bounds
                            .get(id)
                            .is_none_or(|bound| lib.content.min_hirsel <= bound.minimum)
                })
            })
        });
        refresh.libraries = libs;
        if fits && (!tried.is_empty() || young.is_empty()) {
            break (edits, rebound, young);
        }
        if !tried.insert(refresh.choices.clone()) {
            return Err("no compatible registry selection settles the dependency graph".into());
        }
        refresh.constraints = constraints;
        refresh.bounds = bounds;
    };
    let requested = target
        .version()
        .or_else(|| alias_version.as_ref().map(|(id, v)| (id, v)));
    let unused = |id: &Id| {
        refresh.choices.contains_key(id)
            && !rebound.members.values().any(|m| m.edges.contains_key(id))
    };
    let (selections, libraries, young) = select(
        &rebound,
        &store,
        (refresh.libraries, young),
        requested.filter(|(id, _)| !unused(id)),
        &mut refresh.fetched,
        &mut refresh.registry,
        |id| target.includes(id, "", false),
    )?;
    let root = edits.last_mut().unwrap();
    let text = edit::selections(&root.after.bytes, &workspace.selections, &selections)?;
    root.replace(text);
    let overlay = overlay(&workspace, cwd, &edits)?;
    let trial = Resolution::resolve_cached(
        overlay,
        store.clone(),
        false,
        libraries,
        &mut refresh.fetched,
    )?;
    if let Target::Identity(name, major) = target
        && !trial
            .published
            .keys()
            .any(|id| id.name == name && major.is_none_or(|m| m == id.major))
        && refresh.rebound.is_empty()
    {
        return Err(format!("no dependency binds {name}").into());
    }
    let blocked: Vec<_> = refresh.blocked.into_values().collect();
    let mut findings = refresh.registry.graph(&trial, None).map_err(|error| {
        if blocked.is_empty() {
            error
        } else {
            format!("{}\n{error}", blocked.join("\n")).into()
        }
    })?;
    hirsel_pkg_registry::registry_select::require_active(&findings)?;
    let mut checked = crate::package_audit::check(compiler, &trial, None)?;
    if let Some(shared) = Manifest::parse(
        &edits.last().unwrap().after.bytes,
        &workspace.directory.join(MANIFEST),
    )?
    .workspace
    {
        for (alias, dep) in &shared.dependencies {
            let Dependency::Published(id, root, Some(SourceLocation::Registry(origin)), mask) = dep
            else {
                continue;
            };
            if target.includes(id, alias, inherited)
                && !trial.workspace.members.values().any(|m| {
                    matches!(
                        m.package.dependencies.get(alias),
                        Some(Dependency::Inherited)
                    )
                })
            {
                let (unused, unbound) = crate::package_audit::registry::unbound(
                    compiler,
                    &mut refresh.registry,
                    id,
                    (*root, young.library(*root)?),
                    origin,
                    *mask,
                    trial.workspace.library_root(),
                )?;
                findings.extend(unused);
                checked.authority.extend(unbound.authority);
                checked
                    .authority_violations
                    .extend(unbound.authority_violations);
            }
        }
    }
    let old = workspace
        .with_manifests(cwd, &[], false)?
        .and_then(|before| {
            // Reuse this command's verified captures for the old graph. A
            // cooldown trial can hold uninstalled entries, so resolve that
            // comparison against the store alone.
            let captured = if young.is_empty() {
                trial.libraries.clone()
            } else {
                Libraries::new()
            };
            Resolution::resolve_cached(before, store.clone(), true, captured, &mut BTreeSet::new())
                .ok()
        });
    let mut report = Report::new(
        &trial,
        &workspace.selections,
        before_rows.as_ref(),
        old.as_ref(),
        refresh.rebound,
        refresh.fetched,
    );
    report.registry = findings
        .into_iter()
        .map(|(id, f)| (id.to_string(), f))
        .collect();
    report.blocked = blocked;
    let prior = old
        .as_ref()
        .filter(|old| report.matches_previous(old))
        .and_then(|old| crate::package_audit::check(compiler, old, None).ok());
    report.set_diffs(
        &prior
            .as_ref()
            .map(|old| old.cards.clone())
            .unwrap_or_default(),
        &checked.cards,
    );
    let lock = Lock::compare_captured(&trial, Mode::UPDATE, before_lock.as_ref())?;
    let mut plan = plan::Plan::new(
        &workspace,
        &trial,
        edits
            .iter()
            .map(|edit| (edit.relative.join(MANIFEST), &edit.before, &edit.after)),
        before_lock.as_ref().zip(before_rows.as_ref()),
        &lock,
        old.as_ref(),
    )?;
    plan.registry = plan::registry_heads(&refresh.registry);
    plan.held = refresh.registry.held(&trial);
    let expansion = plan.authority(prior.as_ref().map(|old| &old.cards), &checked.cards);
    let change = if plan.files.is_empty() {
        "unchanged"
    } else {
        "updated"
    };
    receipt.describe(change, &plan, report.evidence())?;
    if !receipt.machine() {
        report.print(change);
    }
    if plan_only {
        let mut refusals: Vec<Failure> = Vec::new();
        if !checked.authority.is_empty() {
            refusals.push(
                crate::package_add::consent::authority_denied(
                    &checked.authority.join("\nhirsel: "),
                    &checked.authority_violations,
                    cwd,
                )
                .into(),
            );
        }
        if let Some(hint) = young.reason() {
            refusals.push(
                EditFailure::blocked(
                    hirsel_envelope::RefusalCode::RegistryCooldown,
                    &report::cooldown(hint),
                )
                .into(),
            );
        }
        if !refusals.is_empty() {
            return Err(combine_refusals(refusals));
        }
        receipt.review(expansion);
        return Ok(());
    }
    if !checked.authority.is_empty() {
        return Err(crate::package_add::consent::authority_denied(
            &checked.authority.join("\nhirsel: "),
            &checked.authority_violations,
            cwd,
        )
        .into());
    }
    if let Some(hint) = young.reason() {
        return Err(EditFailure::blocked(
            hirsel_envelope::RefusalCode::RegistryCooldown,
            &report::cooldown(hint),
        )
        .into());
    }
    if !receipt.authorize(expansion)? {
        return Ok(());
    }
    transaction::commit(
        "update",
        cwd,
        &scope,
        &workspace,
        edits
            .iter()
            .filter(|e| e.changed())
            .map(|e| (&e.dir, e.relative.as_path(), &e.after)),
        (before_lock.as_ref(), &lock),
        receipt,
        &mut |_| {},
    )
}
