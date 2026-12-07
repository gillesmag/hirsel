//! The invoker's library root supplies toolchain packages from source (`--libraries`).
//!
//! A toolchain package the closure binds resolves to `<root>/programs/<name>` when the root
//! holds that directory, and to the installed copy only when it does not. A held package that
//! cannot stand in for the binding is refused, never passed over for the installed copy.

type Failure = Box<dyn std::error::Error>;
use crate::package_content::Id;
use crate::package_files::open_directory;
use crate::package_workspace::{Edge, Workspace, identity};
use std::collections::BTreeSet;

/// Add to `workspace` each package of `bound` the library root holds, with the toolchain
/// packages its path dependencies name. Returns whether it added any.
pub fn supply<'a>(
    workspace: &mut Workspace,
    bound: impl IntoIterator<Item = &'a Id>,
) -> Result<bool, Failure> {
    let Some(root) = workspace.library_root.clone() else {
        return Ok(false);
    };
    let mut pending: Vec<Id> = bound.into_iter().cloned().collect();
    let mut added = false;
    while let Some(id) = pending.pop() {
        if id.name == "std" || workspace.members.contains_key(&id) {
            continue;
        }
        let directory = root.join("programs").join(&id.name);
        if !directory.is_dir() {
            continue;
        }
        let refuse = |reason: String| -> Failure {
            format!(
                "{id}: --libraries {} cannot supply it: {reason}",
                root.display()
            )
            .into()
        };
        let held = identity(&open_directory(&directory)?)?;
        let mut tree = Workspace::discover_library(&directory, &root.join("programs"))
            .map_err(|error| refuse(error.to_string()))?
            .ok_or_else(|| refuse(format!("{} has no package manifest", directory.display())))?;
        let found = tree
            .members
            .iter()
            .find(|(_, member)| member.directory_id == Some(held))
            .map(|(found, _)| found.clone())
            .ok_or_else(|| refuse(format!("{} is not a package", directory.display())))?;
        let manifest = directory.join(crate::package_dir::MANIFEST);
        let manifest = manifest.display();
        if found.name != id.name {
            return Err(refuse(format!("{manifest} is {found}")));
        }
        if found.major != id.major {
            return Err(refuse(format!(
                "{manifest} is {found}, but the toolchain binding requires major {}",
                id.major
            )));
        }
        // The package and its path dependencies, which share its source workspace.
        let mut reach = vec![found];
        let mut seen = BTreeSet::new();
        while let Some(next) = reach.pop() {
            if !seen.insert(next.clone()) || workspace.members.contains_key(&next) {
                continue;
            }
            if crate::package_content::toolchain_major(&next.name) != Some(next.major) {
                return Err(refuse(format!(
                    "it binds {next} by path, which the toolchain does not supply"
                )));
            }
            let mut member = tree.members.remove(&next).expect("a discovered member");
            member.directory = std::path::absolute(tree.directory.join(&member.directory))?;
            member.toolchain = true;
            member.supplied = true;
            for (dependency, edge) in &member.edges {
                match edge {
                    Edge::Member => reach.push(dependency.clone()),
                    Edge::Toolchain => pending.push(dependency.clone()),
                    Edge::Published(..) => {}
                }
            }
            workspace.members.insert(next, member);
            added = true;
        }
    }
    Ok(added)
}

/// The toolchain packages a resolution binds: the installed ones `settle` found and those the
/// library root supplies from source, which a lock records alike.
pub fn with_supplied(workspace: &Workspace, installed: BTreeSet<Id>) -> BTreeSet<Id> {
    let supplied = workspace
        .members
        .iter()
        .filter(|(_, member)| member.supplied)
        .map(|(id, _)| id.clone());
    installed.into_iter().chain(supplied).collect()
}
