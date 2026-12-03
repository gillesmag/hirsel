use crate::operator_cli::{finite::Failure as EditFailure, package::EditReceipt};
use crate::package_update::plan::Plan;
use hirsel_cli_args::{AddOption, Request};
use hirsel_host_tools::fd_path;
use hirsel_pkg::package_content::{ARCHIVE_LIMIT, Library, PackageArchive, Root, toolchain_major};
use hirsel_pkg::package_dir::MANIFEST;
use hirsel_pkg::package_files::{Captured, open_directory, walk};
use hirsel_pkg::package_git::Budget;
use hirsel_pkg::package_git::pack_listed;
use hirsel_pkg::package_lock::{Lock, Mode, NAME as LOCK, parse_rows};
use hirsel_pkg::package_manifest::{Dependency, Manifest, SourceLocation};
use hirsel_pkg::package_resolve::Resolution;
use hirsel_pkg::package_store::{Entry, PackageStore, fetch_https};
use hirsel_pkg::package_workspace::{Edge, Workspace, archive_path, identity, read_manifest};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

mod consent;
pub(crate) mod edit;
pub(crate) mod git;
#[cfg(test)]
mod laws_registry;
pub(crate) mod options;
pub(crate) mod paths;
mod report;
use hirsel_pkg::registry_select;

use options::{Options, Source};
pub(crate) use paths::stage;
use paths::{find_member, lock_scope_for, relative_to, root_relative};
use report::{ClosureRow, Report};

type Failure = Box<dyn std::error::Error>;

/// A captured bundle: the archive, its source, its size, the sources a git commit's snapshot
/// made the tool contact, and the branch taken for a git source with no reference.
struct Capture {
    archive: PackageArchive,
    locator: Option<SourceLocation>,
    len: usize,
    fetched: Vec<String>,
    chose: Option<String>,
}

fn acquire(options: &Options, workspace: &Workspace, cwd: &Path) -> Result<Capture, Failure> {
    let (archive, locator, len, fetched, chose) =
        acquire_any(&options.source, &options.store, workspace, cwd)?;
    if let (Some(expected), Some(locator)) = (options.expected, &locator)
        && expected != archive.head
    {
        let spelling = locator.to_string();
        return Err(format!(
            "fetched root differs from --root\n  fetched: {}\n  expected: {expected}\n  source: {}",
            archive.head,
            spelling.split_once(':').unwrap().1
        )
        .into());
    }
    Ok(Capture {
        archive,
        locator,
        len,
        fetched,
        chose,
    })
}

pub(crate) type Acquisition = (
    PackageArchive,
    Option<SourceLocation>,
    usize,
    Vec<String>,
    Option<String>,
);

pub(crate) fn acquire_any(
    source: &Source,
    store: &PackageStore,
    workspace: &Workspace,
    cwd: &Path,
) -> Result<Acquisition, Failure> {
    let (archive, len, locator) = match source {
        Source::Store(root) => {
            let library = match store.read(*root)? {
                Entry::Present(library) => library,
                Entry::Missing => {
                    return Err(format!("root is not in the package store\n  {root}").into());
                }
                Entry::Damaged => {
                    return Err(format!("root is damaged in the package store\n  {root}").into());
                }
            };
            return Ok((
                PackageArchive {
                    head: *root,
                    entries: BTreeMap::from([(*root, library)]),
                },
                None,
                0,
                Vec::new(),
                None,
            ));
        }
        Source::Url(url) => {
            let (archive, len) = fetch_https(&store.transport, url, &mut |_| Ok(()), "")?;
            (archive, len, SourceLocation::Url(url.clone()))
        }
        Source::Git(request) => {
            let mut budget = Budget::new(String::new());
            let (git, remote, chose) = request.resolve(&store.transport, &mut budget)?;
            let (_, acquired) = pack_listed(
                store,
                &store.session,
                &mut budget,
                None,
                None,
                &git,
                remote.as_ref(),
            )?;
            let len = acquired
                .archive
                .entries
                .values()
                .map(|library| library.encoded.len())
                .sum();
            return Ok((
                acquired.archive,
                Some(SourceLocation::Git(git)),
                len,
                acquired.fetched,
                chose,
            ));
        }
        Source::Archive(path) => {
            let (from, relative) = if Path::new(path).is_absolute() {
                (
                    Path::new(""),
                    Path::new(path).strip_prefix(&workspace.directory)?,
                )
            } else {
                (cwd.strip_prefix(&workspace.directory)?, Path::new(path))
            };
            let normalized = relative
                .to_str()
                .and_then(|path| archive_path(from, path))
                .ok_or_else(|| format!("archive {path:?} is not inside the workspace root"))?;
            let (bytes, _) = walk(&workspace.root, Path::new(&normalized))
                .and_then(|file| file.read_vec(ARCHIVE_LIMIT))
                .map_err(|error| {
                    format!(
                        "archive {path:?} {}",
                        error.explain("workspace", "a regular file")
                    )
                })?;
            let len = bytes.len();
            let locator = SourceLocation::Archive(normalized);
            let archive = PackageArchive::decode_as(bytes.into(), false)
                .map_err(|error| format!("{locator} is not a package archive: {error}"))?;
            (archive, len, locator)
        }
        Source::Toolchain(_) | Source::Member(_) | Source::Registry(_) => {
            unreachable!("run_at binds the forms that fetch nothing without acquiring")
        }
    };
    Ok((archive, Some(locator), len, Vec::new(), None))
}

fn publish(
    temp: tempfile::NamedTempFile,
    directory: &File,
    name: &str,
    path: PathBuf,
    report: &mut Report,
) -> Result<File, Failure> {
    let file = temp.persist(fd_path(directory)?.join(name))?;
    report.pending.retain(|pending| *pending != path);
    if !report.committed.contains(&path) {
        report.committed.push(path);
    }
    directory.sync_all()?;
    Ok(file)
}

pub(crate) fn current_scope(cwd: &Path, scope: &File, command: &str) -> Result<Workspace, Failure> {
    current_scope_for(cwd, scope, command, false)
}

pub(crate) fn current_scope_for(
    cwd: &Path,
    scope: &File,
    command: &str,
    tolerant: bool,
) -> Result<Workspace, Failure> {
    let workspace = if tolerant {
        Workspace::discover_for_workspace_add(cwd)?
    } else {
        Workspace::discover_for(cwd, false)?
    }
    .ok_or_else(|| format!("the workspace changed while hirsel {command} ran"))?;
    if identity(&workspace.root)? != identity(scope)? {
        return Err(format!("the workspace changed while hirsel {command} ran").into());
    }
    Ok(workspace)
}

/// One manifest operation: the bytes captured before the edit and the bytes
/// to publish. Each operation leaves a valid workspace by itself.
struct ManifestWrite<'a> {
    directory: &'a File,
    relative: PathBuf,
    before: Captured,
    proposed: Captured,
}

impl ManifestWrite<'_> {
    fn path(&self) -> PathBuf {
        self.relative.join(MANIFEST)
    }

    fn changes(&self) -> bool {
        self.before.bytes != self.proposed.bytes
    }

    /// Whether the directory and manifest on disk are still the captured ones.
    fn current(&self, workspace: &Path) -> bool {
        let at = workspace.join(&self.relative);
        open_directory(&at)
            .ok()
            .and_then(|dir| identity(&dir).ok())
            .is_some_and(|dir| identity(self.directory).ok() == Some(dir))
            && read_manifest(self.directory, &at).ok().flatten().as_ref() == Some(&self.before)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Checkpoint {
    ArchiveCaptured,
    ManifestCommitted,
}

/// Derives `hirsel.lock` from the committed manifests and commits it.
#[allow(clippy::too_many_arguments)]
fn settle(
    cwd: &Path,
    scope: &File,
    published: Option<(&File, &Captured, &Path)>,
    store: PackageStore,
    libraries: BTreeMap<Root, Library>,
    report: &mut Report,
    planned_lock: Option<&[u8]>,
    tolerant: bool,
) -> Result<(PackageStore, BTreeMap<Root, Library>), Failure> {
    let actual = current_scope_for(cwd, scope, "add", tolerant)?;
    if let Some((target, published, path)) = published
        && actual.captured_manifest(target)? != Some(published)
    {
        return Err(format!("{} changed while hirsel add ran", path.display()).into());
    }
    if actual.incomplete {
        report.pending.retain(|path| path != Path::new(LOCK));
        return Ok((store, libraries));
    }
    let resolved =
        Resolution::resolve_cached(actual, store, false, libraries, &mut report.fetched)?;
    let prior = Lock::capture(&resolved.workspace)?;
    let lock = Lock::compare_captured(&resolved, Mode::UPDATE, prior.as_ref())?;
    if let Some(planned) = planned_lock
        && lock
            .pending()
            .map(|(bytes, _)| bytes.as_bytes())
            .or_else(|| prior.as_ref().map(|file| file.bytes.as_ref()))
            != Some(planned)
    {
        return Err("resolved hirsel.lock differs from the planned lock".into());
    }
    match lock.pending() {
        None => {
            report.pending.retain(|path| path != Path::new(LOCK));
        }
        Some((bytes, _)) => {
            let staged = stage(scope, LOCK, bytes.as_bytes())?;
            if Lock::capture(&resolved.workspace)? != prior {
                return Err("hirsel.lock changed while hirsel add ran".into());
            }
            publish(staged, scope, LOCK, LOCK.into(), report)?;
        }
    };
    Ok((resolved.store, resolved.libraries))
}

/// Publishes each changed manifest in order, deriving the lock after each.
#[allow(clippy::too_many_arguments)]
fn commit(
    cwd: &Path,
    scope: &File,
    writes: &[ManifestWrite<'_>],
    trial: Resolution,
    before: &Workspace,
    previous_lock: Option<&Captured>,
    planned_lock: &Lock,
    report: &mut Report,
    checkpoint: &mut dyn FnMut(Checkpoint),
) -> Result<(), Failure> {
    let workspace_path = trial.workspace.directory.clone();
    let tolerant = before.incomplete;
    let current = current_scope_for(cwd, scope, "add", tolerant)?;
    if !before.same_manifests(&current) || Lock::capture(&current)?.as_ref() != previous_lock {
        return Err(
            "a manifest or hirsel.lock changed while hirsel add ran; nothing was written".into(),
        );
    }
    let final_lock = planned_lock
        .pending()
        .map(|(bytes, _)| bytes.as_bytes())
        .or_else(|| previous_lock.map(|file| file.bytes.as_ref()));
    for write in writes {
        if !write.current(&workspace_path) {
            return Err(format!(
                "{} changed while hirsel add ran; nothing was written",
                write.path().display()
            )
            .into());
        }
    }
    let (mut store, mut libraries) = (trial.store, trial.libraries);
    let changing: Vec<_> = writes.iter().filter(|write| write.changes()).collect();
    if changing.is_empty() {
        settle(
            cwd, scope, None, store, libraries, report, final_lock, tolerant,
        )?;
        return Ok(());
    }
    for (index, write) in changing.iter().enumerate() {
        let path = write.path();
        let staged = stage(write.directory, MANIFEST, &write.proposed.bytes)?;
        if !write.current(&workspace_path)
            || !fs::symlink_metadata(fd_path(write.directory)?.join(MANIFEST))
                .is_ok_and(|metadata| metadata.is_file())
        {
            let written = if report.committed.is_empty() {
                "; nothing was written"
            } else {
                ""
            };
            return Err(format!("{} changed while hirsel add ran{written}", path.display()).into());
        }
        let file = publish(staged, write.directory, MANIFEST, path.clone(), report)?;
        checkpoint(Checkpoint::ManifestCommitted);
        let published = Captured {
            bytes: write.proposed.bytes.clone(),
            identity: identity(&file)?,
        };
        let last = index + 1 == changing.len();
        (store, libraries) = settle(
            cwd,
            scope,
            Some((write.directory, &published, &path)),
            store,
            libraries,
            report,
            final_lock.filter(|_| last),
            tolerant,
        )?;
        if !last && !report.pending.iter().any(|p| p == Path::new(LOCK)) {
            report.pending.push(LOCK.into());
        }
    }
    Ok(())
}

pub(crate) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<AddOption>,
) -> Result<i32, Failure> {
    let mut receipt = EditReceipt::new(
        "add",
        invocation.options.contains(&AddOption::PackagePlan),
        invocation.options.contains(&AddOption::Json),
    );
    let outcome = std::env::current_dir()
        .map_err(Failure::from)
        .and_then(|cwd| execute(compiler, invocation, &cwd, &mut |_| {}, &mut receipt));
    Ok(receipt.finish(outcome))
}

#[cfg(test)]
pub(crate) fn run_at(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<AddOption>,
    cwd: &Path,
    mut checkpoint: impl FnMut(Checkpoint),
) -> Result<i32, Failure> {
    let mut receipt = EditReceipt::new("add", false, false);
    let outcome = execute(compiler, invocation, cwd, &mut checkpoint, &mut receipt);
    if outcome.is_err() && !receipt.has_publication() {
        return outcome.map(|()| 0);
    }
    Ok(receipt.finish(outcome))
}

pub(crate) fn execute(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<AddOption>,
    cwd: &Path,
    checkpoint: &mut dyn FnMut(Checkpoint),
    receipt: &mut EditReceipt,
) -> Result<(), Failure> {
    receipt.add_intent(cwd, &invocation);
    let options = Options::read(invocation)?;
    let scope = lock_scope_for(cwd, options.workspace)?;
    let workspace = current_scope_for(cwd, &scope, "add", options.workspace)?;
    receipt.target(
        &workspace.directory,
        workspace.member.as_ref().map(ToString::to_string),
    )?;
    let mut registry = registry_select::Registry::new(&options.store)?;
    let mut authority_refusal = None;
    loop {
        match add(
            compiler,
            &options,
            cwd,
            &scope,
            &workspace,
            &mut registry,
            checkpoint,
            receipt,
        ) {
            Ok(Attempt::Complete) => return Ok(()),
            Ok(Attempt::Denied(root, error)) if registry.deny(root) => {
                // The newest denied release names the refusal and keeps its card.
                if authority_refusal.is_none() {
                    authority_refusal = Some((error, receipt.take_consent()));
                }
            }
            Ok(Attempt::Denied(_, error)) => return Err(error),
            Err(e) => {
                return Err(match authority_refusal {
                    Some((refusal, consent))
                        if e.downcast_ref::<registry_select::NoEligible>().is_some() =>
                    {
                        receipt.restore_consent(consent);
                        refusal
                    }
                    _ => e,
                });
            }
        }
    }
}

enum Attempt {
    Complete,
    Denied(Root, Failure),
}

fn add(
    compiler: hirsel_core_ids::CompilerIdentity,
    options: &Options,
    cwd: &Path,
    scope: &File,
    workspace: &Workspace,
    registry: &mut registry_select::Registry,
    checkpoint: &mut dyn FnMut(Checkpoint),
    receipt: &mut EditReceipt,
) -> Result<Attempt, Failure> {
    let root_manifest = workspace.directory.join(MANIFEST);
    let root_captured = workspace
        .captured_manifest(scope)?
        .cloned()
        .ok_or("the workspace changed while hirsel add ran")?;
    let selected = workspace.member.clone();
    if selected.is_none() && !options.workspace {
        return Err(format!(
            "{}: no package manifest here; pass --workspace to declare it for the workspace",
            root_manifest.display()
        )
        .into());
    }
    let member = selected.as_ref().map(|id| &workspace.members[id]);
    let shared = if options.workspace {
        let declared = Manifest::parse_tolerant(&root_captured.bytes, &root_manifest)?;
        Some(declared.workspace.ok_or_else(|| {
            format!(
                "{}: no workspace record; hirsel add does not create a workspace boundary",
                member
                    .map_or(&root_manifest, |member| &member.manifest_path)
                    .display()
            )
        })?)
    } else {
        None
    };
    let member_target = member
        .map(|member| -> Result<File, Failure> {
            Ok(open_directory(&fd_path(
                &walk(&workspace.root, &member.directory)
                    .and_then(|file| file.directory())
                    .map_err(|error| error.explain("workspace", "a directory"))?,
            )?)?)
        })
        .transpose()?;
    let old_lock = Lock::capture(&workspace)?;

    let (mut fetched_early, mut chose) = (Vec::new(), None);
    let (archive, locator, _len, local) = match &options.source {
        Source::Registry(query) => {
            let libs = hirsel_pkg::package_resolve::registry_inputs(
                workspace,
                registry.store(),
                BTreeMap::new(),
                &mut BTreeSet::new(),
            )?;
            let chosen = registry
                .add_candidate(
                    query,
                    &libs,
                    options.alias.as_deref(),
                    options.workspace,
                    workspace,
                )
                .map_err(|error| options.cooldown(error))?;
            let root = chosen.root;
            let len = chosen.library.encoded.len();
            let locator = SourceLocation::Registry(chosen.origin);
            let archive = PackageArchive {
                head: root,
                entries: [(root, chosen.library)].into(),
            };
            (Some(archive), Some(locator), len, None)
        }
        Source::Toolchain(id) => {
            if toolchain_major(&id.name) != Some(id.major) {
                return Err(crate::toolchain::no_supplier(id).into());
            }
            (None, None, 0, Some((id.clone(), None)))
        }
        Source::Member(path) => {
            let (id, found) = find_member(workspace, cwd, path)?;
            (
                None,
                None,
                0,
                Some((id.clone(), Some(found.directory.clone()))),
            )
        }
        _ => {
            let capture = acquire(options, workspace, cwd)?;
            fetched_early = capture.fetched;
            chose = capture.chose;
            (Some(capture.archive), capture.locator, capture.len, None)
        }
    };
    checkpoint(Checkpoint::ArchiveCaptured);
    let root = archive.as_ref().map(|archive| archive.head);
    let id = match (&archive, &local) {
        (Some(archive), _) => archive.entries[&archive.head].content.id.clone(),
        (None, Some((id, _))) => id.clone(),
        (None, None) => unreachable!("every source names an archive or a local package"),
    };
    if let (Some(source), Some(root)) = (&locator, root) {
        edit::check_source(workspace, source, root, &id)?;
    }

    // A head with a local name is refused: only a workspace member has one (packages.md section 7).
    if local.is_none() && hirsel_pkg::package_manifest::name::local(&id.name) {
        return Err(format!("{id} has a local name; only a workspace member can have one").into());
    }
    let alias = options
        .alias
        .as_deref()
        .unwrap_or_else(|| hirsel_core_resolve::short_name(&id.name));
    if matches!(options.source, Source::Toolchain(_)) && alias != id.name {
        return Err(format!("a toolchain package must use its bare name {id}").into());
    }
    let prior = member.and_then(|member| member.package.dependencies.get(alias));
    let bound = member.and_then(|member| {
        let bound = member.aliases.get(alias)?;
        member.edges.get_key_value(bound)
    });
    if let Some((name, _)) = bound
        && let Some(member) = member
        && *name != id
    {
        return Err(edit::alias_taken(
            &member.manifest_path,
            "dependencies",
            alias,
            name,
        ));
    }
    let bound_root = bound.and_then(|(_, edge)| match edge {
        Edge::Published(root, _) => Some(*root),
        _ => None,
    });
    let directory = local
        .as_ref()
        .and_then(|(_, directory)| directory.as_deref());
    let edge = match (directory, root) {
        (Some(_), _) => Edge::Member,
        (None, Some(root)) => Edge::Published(root, locator.clone()),
        (None, None) => Edge::Toolchain,
    };
    // Every add writes the binding's ceiling as exactly the `--allow` set; a toolchain
    // binding has none.
    let ceiling = (!matches!(edge, Edge::Toolchain)).then_some(options.allow);
    let mut writes = Vec::new();
    let (updated, previous_root, needs_package);
    if let Some(shared) = &shared {
        let entry = shared.dependencies.get(alias);
        let same = match (entry, &edge) {
            (
                Some(Dependency::Published(declared, old_root, old_source, mask)),
                Edge::Published(..),
            ) => {
                *declared == id
                    && Some(*old_root) == root
                    && old_source.as_ref().and_then(root_relative) == locator
                    && *mask == options.allow
            }
            (Some(Dependency::Member(declared, _, mask)), Edge::Member) => {
                *declared == id && *mask == options.allow
            }
            (Some(Dependency::Toolchain(declared)), Edge::Toolchain) => *declared == id,
            _ => false,
        };
        if let Some(entry) = entry {
            let removed = matches!(
                entry,
                Dependency::Toolchain(old) if toolchain_major(&old.name) != Some(old.major)
            );
            let existing = match entry {
                Dependency::Toolchain(id)
                | Dependency::Member(id, ..)
                | Dependency::Published(id, ..) => id,
                Dependency::Inherited => unreachable!("workspace rows cannot inherit"),
            };
            if !removed && *existing != id {
                return Err(edit::alias_taken(
                    &root_manifest,
                    "workspace.dependencies",
                    alias,
                    existing,
                ));
            }
        }
        let authority = |dependency: &Dependency| match dependency {
            Dependency::Published(_, _, _, mask) | Dependency::Member(_, _, mask) => *mask,
            _ => 0,
        };
        let own = prior.filter(|dependency| !matches!(dependency, Dependency::Inherited));
        if let (Some(dependency), Some(member), Some((name, old))) = (own, member, bound)
            && (old != &edge || authority(dependency) != entry.map_or(0, authority))
        {
            return Err(format!(
                "{}: dependencies.{} differs from the workspace binding; edit the local binding before inheriting it
  {} = {}
  {} = {}",
                member.manifest_path.display(),
                alias,
                member.manifest_path.display(),
                edit::spelling(name, old),
                root_manifest.display(),
                edit::spelling(&id, &edge),
            )
            .into());
        }
        let root_package = member.is_some_and(|member| member.directory.as_os_str().is_empty());
        let path = directory.map(|directory| relative_to(Path::new(""), directory));
        let proposed = if same && (!root_package || matches!(prior, Some(Dependency::Inherited))) {
            root_captured.clone()
        } else {
            Captured {
                bytes: edit::shared(
                    &root_captured.bytes,
                    alias,
                    &id,
                    &edit::form(path.as_deref(), root, locator.as_ref()),
                    ceiling,
                    root_package,
                )?
                .into_bytes()
                .into(),
                identity: root_captured.identity,
            }
        };
        writes.push(ManifestWrite {
            directory: scope,
            relative: PathBuf::new(),
            before: root_captured.clone(),
            proposed,
        });
        if let (Some(member), Some(target)) = (member, &member_target)
            && !root_package
        {
            let before = workspace
                .captured_manifest(target)?
                .expect("the selected manifest was captured")
                .clone();
            let proposed = if matches!(prior, Some(Dependency::Inherited)) {
                before.clone()
            } else {
                Captured {
                    bytes: edit::inherit(&before.bytes, alias)?.into_bytes().into(),
                    identity: before.identity,
                }
            };
            writes.push(ManifestWrite {
                directory: target,
                relative: member.directory.clone(),
                before,
                proposed,
            });
        }
        let replaced = match entry {
            Some(Dependency::Published(_, old_root, ..)) if !same => Some(*old_root),
            _ => None,
        };
        previous_root = replaced.or(own.and(bound_root));
        updated = (entry.is_some() && !same) || own.is_some();
        needs_package = member.is_some();
    } else {
        let member = member.expect("a package was selected");
        let target = member_target.as_ref().expect("a package was selected");
        let relative = &member.directory;
        let declared = match &locator {
            Some(SourceLocation::Archive(path)) => Some(SourceLocation::Archive(relative_to(
                relative,
                Path::new(path),
            ))),
            other => other.clone(),
        };
        let path = directory.map(|directory| relative_to(relative, directory));
        let inherited = matches!(prior, Some(Dependency::Inherited));
        let unchanged = match (prior, &edge) {
            (Some(Dependency::Inherited), _)
            | (Some(Dependency::Toolchain(_)), Edge::Toolchain) => true,
            (Some(Dependency::Published(_, _, _, mask)), Edge::Published(..))
            | (Some(Dependency::Member(_, _, mask)), Edge::Member) => *mask == options.allow,
            _ => false,
        } && bound.is_some_and(|(_, existing)| *existing == edge);
        if inherited && !unchanged {
            return Err(format!(
                "{}: dependencies.{} inherits the workspace binding; pass --workspace to change its declaration or run hirsel update {alias}",
                member.manifest_path.display(),
                alias
            )
            .into());
        }
        let before = workspace
            .captured_manifest(target)?
            .expect("the selected manifest was captured")
            .clone();
        let proposed = if unchanged {
            before.clone()
        } else {
            Captured {
                bytes: edit::binding(
                    &before.bytes,
                    alias,
                    &id,
                    &edit::form(path.as_deref(), root, declared.as_ref()),
                    ceiling,
                )?
                .into_bytes()
                .into(),
                identity: before.identity,
            }
        };
        writes.push(ManifestWrite {
            directory: target,
            relative: relative.clone(),
            before,
            proposed,
        });
        previous_root = bound_root;
        updated = prior.is_some();
        needs_package = true;
    }
    let unchanged = writes.iter().all(|write| !write.changes());

    let mut report = Report {
        result: if unchanged {
            "unchanged"
        } else if updated {
            "updated"
        } else {
            "added"
        },
        alias: alias.to_owned(),
        id: id.to_string(),
        root: root.map(|root| root.to_string()),
        source: match (&locator, &local) {
            (Some(locator), _) => locator.to_string(),
            (None, Some((_, None))) => "toolchain".into(),
            (None, Some((_, Some(directory)))) => {
                let dir = directory.to_str().ok_or("member directory is not UTF-8")?;
                format!("member:{}", if dir.is_empty() { "." } else { dir })
            }
            (None, None) => "store".into(),
        },
        committed: Vec::new(),
        pending: Vec::new(),
        previous_root: previous_root.map(|root| root.to_string()),
        registry: BTreeMap::new(),
        cache: "complete",
        fetched: fetched_early.into_iter().collect(),
        closure: Vec::new(),
        chose,
    };
    let mut entries = BTreeMap::<Root, Library>::new();
    for (entry_root, library) in archive.into_iter().flat_map(|archive| archive.entries) {
        let new = if locator.is_some() {
            options
                .store
                .install_entry(entry_root, &library.encoded)
                .map_err(|error| format!("package store: {error}\n  cache: partial"))?
        } else {
            false
        };
        report.closure.push(ClosureRow {
            id: library.content.id.to_string(),
            root: entry_root.to_string(),
            new,
        });
        entries.insert(entry_root, library);
    }
    if let (Some(source), Some(root)) = (&locator, root) {
        let recorded = options.store.record(&source.to_string(), root);
        recorded.map_err(|error| format!("package store: {error}\n  cache: partial"))?;
    }
    let edits: Vec<(&File, &Captured)> = writes
        .iter()
        .filter(|write| write.changes())
        .map(|write| (write.directory, &write.proposed))
        .collect();
    let overlay = workspace
        .with_manifests_for(cwd, &edits, needs_package, options.workspace)?
        .ok_or("the workspace changed while hirsel add ran")?;
    let named_root = root.filter(|_| matches!(options.source, Source::Registry(_)));
    let trial = registry
        .resolve_add(entries, named_root, overlay, &mut report.fetched)
        .map_err(|error| report.with_fetches(error))?;
    let mut checked = None;
    if let (Source::Registry(_), Some(SourceLocation::Registry(origin)), Some(root)) =
        (&options.source, &locator, root)
    {
        let (findings, audit) = crate::package_audit::registry::check_add(
            compiler,
            registry,
            &trial,
            &id,
            root,
            origin,
            shared.as_ref().map(|_| options.allow),
            alias,
        )?;
        report.registry = findings;
        let card = audit.cards.get(&id.compiler_id());
        let facts = registry.release_facts(&id.name, origin, root)?;
        let version = trial.libraries[&root].content.version.to_string();
        let names = consent::bound_names(workspace, shared.as_ref());
        let card_view = consent::Consent::new(&id, version, root, facts, card, &names);
        receipt.consent(serde_json::to_value(&card_view)?, card_view.text());
        if !audit.authority.is_empty() {
            let error = consent::refusal(&id, card, options.allow, &audit.authority);
            if matches!(&options.source, Source::Registry(query) if query.exact.is_none()) {
                return Ok(Attempt::Denied(root, error));
            }
            return Err(error);
        }
        checked = Some(audit);
    }
    let lock = if trial.workspace.incomplete {
        Lock::unchanged(old_lock.as_ref())
    } else {
        Lock::compare_captured(&trial, Mode::UPDATE, old_lock.as_ref())?
    };
    let baseline = (!workspace.incomplete)
        .then(|| workspace.with_manifests(cwd, &[], false))
        .transpose()?
        .flatten()
        .and_then(|before| {
            Resolution::resolve_cached(
                before,
                trial.store.clone(),
                true,
                Default::default(),
                &mut BTreeSet::new(),
            )
            .ok()
        });
    let old_rows = old_lock
        .as_ref()
        .map(|lock| parse_rows(&lock.bytes))
        .transpose()?;
    let mut plan = Plan::new(
        workspace,
        &trial,
        writes
            .iter()
            .map(|write| (write.path(), &write.before, &write.proposed)),
        old_lock.as_ref().zip(old_rows.as_ref()),
        &lock,
        baseline.as_ref(),
    )?;
    // A changed non-toolchain binding changes its ceiling, so the check always runs.
    if !trial.workspace.incomplete
        && checked.is_none()
        && (plan.checks_authority || (!unchanged && ceiling.is_some()))
    {
        checked = Some(
            crate::package_audit::check(compiler, &trial, None)
                .map_err(|error| EditFailure::negative("PackageCheckFailed", &error.to_string()))?,
        );
    }
    plan.registry = crate::package_update::plan::registry_heads(&registry);
    let mut denial = None;
    if let Some(checked) = checked {
        let prior = baseline
            .as_ref()
            .and_then(|old| crate::package_audit::check(compiler, old, None).ok());
        plan.authority(prior.as_ref().map(|old| &old.cards), &checked.cards);
        if !checked.authority.is_empty() {
            let card = checked.cards.get(&id.compiler_id());
            let allow = ceiling.unwrap_or(0);
            denial = Some(consent::refusal(&id, card, allow, &checked.authority));
        }
    }
    receipt.describe(report.result, &plan, serde_json::to_value(&report)?)?;
    receipt.summary(report.summary(options, &writes[0].path()));
    if let Some(denial) = denial {
        return Err(denial);
    }
    // `--allow` is the consent: the written ceiling covers the reach, so nothing is held.
    if options.plan {
        return Ok(Attempt::Complete);
    }
    let mut pending: Vec<_> = plan.paths().map(Path::to_path_buf).collect();
    if matches!(options.source, Source::Registry(_)) {
        if let Some(failure) = crate::package_update::transaction::commit(
            "add",
            cwd,
            scope,
            workspace,
            writes
                .iter()
                .filter(|w| w.changes())
                .map(|w| (w.directory, &w.before, &w.proposed)),
            old_lock.as_ref(),
            &lock,
        )? {
            receipt.apply(&failure.committed, &failure.pending);
            return Err(EditFailure::negative("PartialPublication", &failure.detail).into());
        }
        receipt.apply(&pending, &[]);
        return Ok(Attempt::Complete);
    }
    report.pending.append(&mut pending);
    let result = commit(
        cwd,
        scope,
        &writes,
        trial,
        workspace,
        old_lock.as_ref(),
        &lock,
        &mut report,
        checkpoint,
    );
    receipt.apply(&report.committed, &report.pending);
    match result {
        Ok(()) => Ok(Attempt::Complete),
        Err(error) if report.committed.is_empty() => Err(report.with_fetches(error)),
        Err(error) => Err(EditFailure::negative(
            "PartialPublication",
            &report.with_fetches(error).to_string(),
        )
        .into()),
    }
}
