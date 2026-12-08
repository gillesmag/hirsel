use crate::package_update::plan::Plan;
use crate::receipt::EditReceipt;
use hirsel_cli_args::{AddOption, Request};
use hirsel_cli_output::Failure as EditFailure;
use hirsel_pkg::package_content::{ARCHIVE_LIMIT, Library, PackageArchive, Root, toolchain_major};
use hirsel_pkg::package_dir::MANIFEST;
use hirsel_pkg::package_files::{Captured, walk};
use hirsel_pkg::package_lock::{Mode, parse_rows};
use hirsel_pkg::package_manifest::{Dependency, Manifest, SourceLocation};
use hirsel_pkg::package_store::{Entry, fetch_https};
use hirsel_pkg::package_workspace::{Edge, Workspace, archive_path, identity};
use hirsel_pkg_registry::package_git::Budget;
use hirsel_pkg_registry::package_git::pack_listed;
use hirsel_pkg_registry::package_lock::Lock;
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};

mod batch;
pub(crate) mod consent;
pub mod edit;
pub(crate) mod git;
#[cfg(test)]
mod laws_registry;
pub(crate) mod options;
pub(crate) mod paths;
mod prepare;
mod report;
use hirsel_pkg_registry::registry_select;

use options::{Options, Source};
use paths::{find_member, lock_scope_for, relative_to, root_relative};
use report::ClosureRow;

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

fn acquire(
    source: &Source,
    options: &Options,
    workspace: &Workspace,
    cwd: &Path,
) -> Result<Capture, Failure> {
    let (archive, locator, len, fetched, chose) =
        acquire_any(source, &options.store, workspace, cwd)?;
    if let Some(expected) = options.expected
        && expected != archive.head
    {
        let spelling = match (&locator, source) {
            (Some(locator), _) => locator.to_string().split_once(':').unwrap().1.to_owned(),
            (None, Source::Archive(path)) => path.clone(),
            (None, _) => unreachable!("--root applies only to a fetched source"),
        };
        return Err(format!(
            "fetched root differs from --root\n  fetched: {}\n  expected: {expected}\n  source: {spelling}",
            archive.head,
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
    store: &PackageSources,
    workspace: &Workspace,
    cwd: &Path,
) -> Result<Acquisition, Failure> {
    let (archive, len, locator) = match source {
        Source::Store(root) => {
            let library = match store.cache.read(*root)? {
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
                    docs: None,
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
            let request = request.located(cwd)?;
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
            // An archive in the workspace is bound by its path from the manifest; one outside
            // it is imported into the store and bound to the store.
            let absolute = cwd.join(path);
            let inside = absolute
                .strip_prefix(&workspace.directory)
                .ok()
                .and_then(Path::to_str)
                .and_then(|relative| archive_path(Path::new(""), relative));
            let (bytes, locator) = match inside {
                Some(normalized) => {
                    let (file, _) = walk(&workspace.root, Path::new(&normalized))
                        .and_then(|file| file.reader())
                        .map_err(|error| {
                            format!(
                                "archive {path:?} {}",
                                error.explain("workspace", "a regular file")
                            )
                        })?;
                    (
                        read_archive(file, path)?,
                        Some(SourceLocation::Archive(normalized)),
                    )
                }
                None => (read_outside(&absolute, path)?, None),
            };
            let len = bytes.len();
            let archive = PackageArchive::decode_as(bytes.into(), false)
                .map_err(|error| format!("{path} is not a package archive: {error}"))?;
            return Ok((archive, locator, len, Vec::new(), None));
        }
        Source::Toolchain(_) | Source::Member(_) | Source::Registry(_) => {
            unreachable!("run_at binds the forms that fetch nothing without acquiring")
        }
    };
    Ok((archive, Some(locator), len, Vec::new(), None))
}

/// The bytes of an archive outside the workspace: a regular file of at most the archive limit.
fn read_outside(absolute: &Path, path: &str) -> Result<Vec<u8>, Failure> {
    let file = File::open(absolute).map_err(|error| format!("archive {path:?}: {error}"))?;
    if !file.metadata()?.is_file() {
        return Err(format!("archive {path:?} is not a regular file").into());
    }
    read_archive(file, path)
}

fn read_archive(file: File, path: &str) -> Result<Vec<u8>, Failure> {
    use std::io::Read;
    let limit = ARCHIVE_LIMIT as u64;
    let reported = file.metadata()?.len();
    let refusal = |amount| {
        EditFailure::budget(
            "archive",
            format!(
                "archive {path:?} exceeds the limit of {limit} bytes (observed {amount} bytes). Pack fewer files or smaller files"
            ),
            None,
            u128::from(amount),
            limit,
            "bytes",
        )
    };
    if reported > limit {
        return Err(refusal(reported).into());
    }
    let mut bytes = Vec::new();
    file.take(ARCHIVE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > ARCHIVE_LIMIT {
        return Err(refusal(bytes.len() as u64).into());
    }
    Ok(bytes)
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
/// to publish with the rest of the workspace edit.
struct ManifestWrite {
    directory: File,
    relative: PathBuf,
    before: Captured,
    proposed: Captured,
}

impl ManifestWrite {
    fn path(&self) -> PathBuf {
        self.relative.join(MANIFEST)
    }

    fn changes(&self) -> bool {
        self.before.bytes != self.proposed.bytes
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Checkpoint {
    ArchiveCaptured,
    IntentRecorded,
    TargetPublished,
}

pub fn run(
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
    let options = Options::read(invocation, receipt.machine())?;
    let scope = lock_scope_for(cwd, options.workspace)?;
    let libraries = options.libraries.as_ref().map(|root| cwd.join(root));
    let workspace = current_scope_for(cwd, &scope, "add", options.workspace)?
        .with_library_root(libraries.as_deref());
    receipt.target(
        &workspace.directory,
        workspace.member.as_ref().map(ToString::to_string),
    )?;
    let mut registry = registry_select::Registry::new(&options.store)?;
    let mut authority_refusal = None;
    loop {
        let run = if options.sources.len() > 1 {
            batch::add
        } else {
            add
        };
        match run(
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
    let old_lock = Lock::capture(workspace)?;
    let source = &options.sources[0];
    let prepare::Prepared {
        id,
        root,
        locator,
        ceiling,
        needs_package,
        entries,
        writes,
        mut report,
    } = prepare::binding(source, options, cwd, scope, workspace, registry, checkpoint)?;
    let alias = report.alias.as_str();
    let unchanged = writes.iter().all(|write| !write.changes());
    let edits: Vec<(&File, &Captured)> = writes
        .iter()
        .filter(|write| write.changes())
        .map(|write| (&write.directory, &write.proposed))
        .collect();
    let overlay = workspace
        .with_manifests_for(cwd, &edits, needs_package, options.workspace)?
        .ok_or("the workspace changed while hirsel add ran")?;
    let named_root = root.filter(|_| matches!(source, Source::Registry(_)));
    let trial = registry
        .resolve_add(entries, named_root, overlay, &mut report.fetched)
        .map_err(|error| report.with_fetches(error))?;
    let mut checked = None;
    if let (Source::Registry(_), Some(SourceLocation::Registry(origin)), Some(root)) =
        (source, &locator, root)
    {
        let (findings, audit) = crate::package_audit::registry::check_add(
            compiler,
            registry,
            &trial,
            &id,
            root,
            origin,
            options.workspace.then_some(options.allow),
            alias,
        )?;
        report.registry = findings;
        let card = audit.cards.get(&id.compiler_id());
        let facts = registry.release_facts(&id.name, origin, root)?;
        let version = trial.libraries[&root].content.version.to_string();
        let shared = if options.workspace {
            let captured = workspace
                .captured_manifest(scope)?
                .ok_or("missing workspace manifest")?;
            Manifest::parse_tolerant(&captured.bytes, &workspace.directory.join(MANIFEST))?
                .workspace
        } else {
            None
        };
        let names = consent::bound_names(workspace, shared.as_ref());
        let card_view = consent::Consent::new(&id, version, root, facts, card, &names);
        receipt.consent(serde_json::to_value(&card_view)?, card_view.text());
        if !audit.authority.is_empty() {
            let error = consent::refusal(
                &id,
                card,
                options.allow,
                &audit.authority,
                &audit.authority_violations,
                cwd,
            );
            if matches!(source, Source::Registry(query) if query.exact.is_none()) {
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
            crate::package_audit::check(compiler, &trial, None).map_err(|error| {
                match error.downcast::<crate::package_audit::PackageCheckError>() {
                    Ok(pkg_err) => {
                        let refusal = hirsel_envelope::Refusal::new(
                            hirsel_envelope::RefusalCode::PackageCheckFailed,
                            hirsel_envelope::ExitClass::Negative,
                            pkg_err.to_string(),
                            hirsel_envelope::RetryPolicy::None,
                            None,
                        );
                        EditFailure::with_diagnostics(refusal, pkg_err.diagnostics)
                    }
                    Err(error) => EditFailure::negative(
                        hirsel_envelope::RefusalCode::PackageCheckFailed,
                        &error.to_string(),
                    ),
                }
            })?,
        );
    }
    plan.registry = crate::package_update::plan::registry_heads(registry);
    plan.held = registry.held(&trial);
    let mut denial = None;
    if let Some(checked) = checked {
        let prior = baseline
            .as_ref()
            .and_then(|old| crate::package_audit::check(compiler, old, None).ok());
        plan.authority(prior.as_ref().map(|old| &old.cards), &checked.cards);
        if !checked.authority.is_empty() {
            let card = checked.cards.get(&id.compiler_id());
            let allow = ceiling.unwrap_or(0);
            denial = Some(consent::refusal(
                &id,
                card,
                allow,
                &checked.authority,
                &checked.authority_violations,
                cwd,
            ));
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
    crate::package_update::transaction::commit(
        "add",
        cwd,
        scope,
        workspace,
        writes
            .iter()
            .filter(|w| w.changes())
            .map(|w| (&w.directory, w.relative.as_path(), &w.proposed)),
        (old_lock.as_ref(), &lock),
        receipt,
        checkpoint,
    )
    .map_err(|error| {
        if error.is::<EditFailure>() {
            error
        } else {
            report.with_fetches(error)
        }
    })?;
    Ok(Attempt::Complete)
}
