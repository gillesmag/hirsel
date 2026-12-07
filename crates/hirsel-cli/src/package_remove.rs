//! `hirsel remove ALIAS`: drop one dependency row of the current package, the selections no
//! remaining edge reaches, and the lock rows only it reached, in one workspace transaction.
use super::transaction::{self, Edit};
use super::{directory, overlay, plan::Plan};
use crate::operator_cli::{finite::Failure as EditFailure, package::EditReceipt};
use crate::package_add::{current_scope, edit, paths::lock_scope};
use hirsel_cli_args::{RemoveOption, Request};
use hirsel_core_ids::CompilerIdentity;
use hirsel_pkg::package_content::{Id, Root};
use hirsel_pkg::package_dir::MANIFEST;
use hirsel_pkg::package_lock::{Lock, Mode, make_rows, parse_rows};
use hirsel_pkg::package_manifest::{Dependency, Selections};
use hirsel_pkg::package_resolve::Resolution;
use hirsel_pkg::package_store::{Entry, Libraries, PackageStore};
use hirsel_pkg::package_workspace::{Edge, Workspace};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

type Failure = Box<dyn std::error::Error>;

#[derive(Serialize)]
struct Pruned {
    id: String,
    version: Option<String>,
    root: Option<String>,
}

#[derive(Serialize)]
struct Report {
    alias: String,
    id: Option<String>,
    manifest: PathBuf,
    pruned: Vec<Pruned>,
    selections: Vec<String>,
    fetched: BTreeSet<String>,
}

impl Report {
    fn summary(&self, plan: bool) -> String {
        let verb = if plan { "would remove" } else { "removed" };
        let binding = match &self.id {
            Some(id) => format!("{} = {id}", self.alias),
            None => self.alias.clone(),
        };
        let mut lines = vec![format!(
            "hirsel: {verb} {binding} from {}",
            self.manifest.display()
        )];
        for row in &self.pruned {
            let detail = [row.version.as_deref(), row.root.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            lines.push(format!("dropped {} {detail} from hirsel.lock", row.id));
        }
        for id in &self.selections {
            lines.push(format!("removed selection {id}"));
        }
        for source in &self.fetched {
            lines.push(format!("hirsel: fetched {source}"));
        }
        lines.join("\n")
    }
}

pub(crate) fn run(
    compiler: CompilerIdentity,
    request: Request<RemoveOption>,
) -> Result<i32, Failure> {
    let mut receipt = EditReceipt::new(
        "remove",
        request.options.contains(&RemoveOption::PackagePlan),
        request.options.contains(&RemoveOption::Json),
    );
    let outcome = std::env::current_dir()
        .map_err(Failure::from)
        .and_then(|cwd| execute(compiler, request, &cwd, &mut receipt));
    Ok(receipt.finish(outcome))
}

/// The selections some edge of `workspace` still reaches. Unreached selections never decide a
/// root, so dropping them leaves the resolution as it was. A library the store cannot read keeps
/// every selection: the walk cannot prove a row unused.
fn reached(workspace: &Workspace, store: &PackageStore) -> Selections {
    let mut kept = Selections::new();
    let mut seen = BTreeSet::new();
    let mut pending: Vec<(Id, Root)> = workspace
        .members
        .values()
        .flat_map(|member| member.edges.iter())
        .filter_map(|(id, edge)| match edge {
            Edge::Published(root, _) => Some((id.clone(), *root)),
            Edge::Member | Edge::Toolchain => None,
        })
        .collect();
    while let Some((id, recorded)) = pending.pop() {
        if workspace.members.contains_key(&id) {
            continue;
        }
        let root = match workspace.selections.get(&id) {
            Some(selection) => {
                kept.insert(id.clone(), selection.clone());
                selection.0
            }
            None => recorded,
        };
        if !seen.insert(root) {
            continue;
        }
        let Ok(Entry::Present(library)) = store.read(root) else {
            return workspace.selections.clone();
        };
        pending.extend(
            library
                .content
                .bindings
                .values()
                .filter_map(|(id, binding)| Some((id.clone(), binding.root()?))),
        );
    }
    kept
}

pub(crate) fn execute(
    compiler: CompilerIdentity,
    request: Request<RemoveOption>,
    cwd: &Path,
    receipt: &mut EditReceipt,
) -> Result<(), Failure> {
    receipt.remove_intent(cwd, &request);
    let plan_only = request.options.contains(&RemoveOption::PackagePlan);
    let mut settings = crate::launch_settings::Assignments::default();
    let mut path = None;
    let mut offline = false;
    let mut libraries = None;
    for option in &request.options {
        match option {
            RemoveOption::Setting(value) => settings.insert(value)?,
            RemoveOption::Libraries(root) => libraries = Some(Path::new(root)),
            RemoveOption::Offline => offline = true,
            RemoveOption::PackageStore(store) => path = Some(PathBuf::from(store)),
            RemoveOption::PackagePlan | RemoveOption::Json => {}
        }
    }
    let alias = request
        .positional
        .as_deref()
        .ok_or("hirsel remove needs the alias of a dependency")?;
    let mode = Mode {
        locked: false,
        offline,
    };
    let store = PackageStore::with_transport(path, mode.transport())?.bind_registry(settings)?;
    let scope = lock_scope(cwd)?;
    let workspace = current_scope(cwd, &scope, "remove")?.with_library_root(libraries);
    receipt.target(
        &workspace.directory,
        workspace.member.as_ref().map(ToString::to_string),
    )?;
    let member = workspace
        .member
        .as_ref()
        .map(|id| &workspace.members[id])
        .ok_or("hirsel remove edits a package; run it in a member's directory")?;
    let manifest = member.directory.join(MANIFEST);
    let id = match member.package.dependencies.get(alias) {
        Some(Dependency::Inherited) => member.aliases.get(alias).map(ToString::to_string),
        Some(
            Dependency::Published(id, ..) | Dependency::Member(id, ..) | Dependency::Toolchain(id),
        ) => Some(id.to_string()),
        None => {
            return Err(format!("no dependency alias {alias:?} in {}", manifest.display()).into());
        }
    };
    let before_lock = Lock::capture(&workspace)?;
    let before_rows = before_lock
        .as_ref()
        .map(|lock| parse_rows(&lock.bytes))
        .transpose()?;

    let mut root = Edit::new(&workspace, scope.try_clone()?, PathBuf::new())?;
    let mut edits = Vec::new();
    if member.directory.as_os_str().is_empty() {
        let text = edit::remove(&root.after.bytes, alias)?;
        root.replace(text);
    } else {
        let dir = directory(&workspace, &member.directory)?;
        let mut file = Edit::new(&workspace, dir, member.directory.clone())?;
        let text = edit::remove(&file.after.bytes, alias)?;
        file.replace(text);
        edits.push(file);
    }
    edits.push(root);
    let kept = reached(&overlay(&workspace, cwd, &edits)?, &store);
    let root = edits.last_mut().expect("the workspace root edit");
    let text = edit::selections(&root.after.bytes, &workspace.selections, &kept)?;
    root.replace(text);

    let mut fetched = BTreeSet::new();
    let trial = Resolution::resolve_cached(
        overlay(&workspace, cwd, &edits)?,
        store.clone(),
        offline,
        Libraries::new(),
        &mut fetched,
    )?;
    let old = workspace
        .with_manifests(cwd, &[], false)?
        .and_then(|before| {
            Resolution::resolve_cached(
                before,
                store.clone(),
                true,
                trial.libraries.clone(),
                &mut BTreeSet::new(),
            )
            .ok()
        });
    let checked = crate::package_audit::check(compiler, &trial, None)?;
    let lock = Lock::compare_captured(&trial, Mode::UPDATE, before_lock.as_ref())?;
    let mut plan = Plan::new(
        &workspace,
        &trial,
        edits
            .iter()
            .map(|edit| (edit.relative.join(MANIFEST), &edit.before, &edit.after)),
        before_lock.as_ref().zip(before_rows.as_ref()),
        &lock,
        old.as_ref(),
    )?;
    let prior = old
        .as_ref()
        .and_then(|old| crate::package_audit::check(compiler, old, None).ok());
    let expansion = plan.authority(prior.as_ref().map(|old| &old.cards), &checked.cards);

    let next = make_rows(&trial);
    let report = Report {
        alias: alias.to_owned(),
        id,
        manifest,
        pruned: before_rows
            .unwrap_or_default()
            .into_iter()
            .filter(|(id, _)| !next.contains_key(id))
            .map(|(id, row)| Pruned {
                id: id.to_string(),
                version: row.version().map(ToString::to_string),
                root: row.root().map(|root| root.to_string()),
            })
            .collect(),
        selections: workspace
            .selections
            .keys()
            .filter(|id| !kept.contains_key(*id))
            .map(ToString::to_string)
            .collect(),
        fetched,
    };
    receipt.describe("removed", &plan, serde_json::to_value(&report)?)?;
    receipt.summary(report.summary(plan_only));
    if !checked.authority.is_empty() {
        let detail = checked.authority.join("\nhirsel: ");
        let failure = if checked.authority_violations.is_empty() {
            EditFailure::negative(hirsel_envelope::RefusalCode::AuthorityDenied, &detail)
        } else {
            let refusal = hirsel_envelope::Refusal::new(
                hirsel_envelope::RefusalCode::AuthorityDenied,
                hirsel_envelope::ExitClass::Negative,
                detail,
                hirsel_envelope::RetryPolicy::None,
                None,
            );
            let diagnostics = checked
                .authority_violations
                .iter()
                .map(|v| v.to_diagnostic())
                .collect();
            EditFailure::with_diagnostics(refusal, diagnostics)
        };
        return Err(failure.into());
    }
    if plan_only {
        receipt.review(expansion);
        return Ok(());
    }
    if !receipt.authorize(expansion)? {
        return Ok(());
    }
    if let Some(error) = transaction::commit(
        "remove",
        cwd,
        &scope,
        &workspace,
        edits
            .iter()
            .filter(|e| e.changed())
            .map(|e| (&e.dir, &e.before, &e.after)),
        before_lock.as_ref(),
        &lock,
    )? {
        receipt.apply(&error.committed, &error.pending);
        return Err(EditFailure::negative(
            hirsel_envelope::RefusalCode::PartialPublication,
            &error.detail,
        )
        .into());
    }
    receipt.apply(
        &plan.paths().map(Path::to_path_buf).collect::<Vec<_>>(),
        &[],
    );
    Ok(())
}
