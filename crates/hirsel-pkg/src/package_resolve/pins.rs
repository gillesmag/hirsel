//! The published edges toolchain pins add to a closure, and the source a lock row names for
//! a root (packages sections 5 and 8).

use super::{Declarations, Graph, Members};
use crate::package_content::{Id, Root};
use crate::package_store::Libraries;
use crate::package_workspace::Edge;
use std::collections::BTreeSet;

/// The installed toolchain packages other than std that the members and published libraries bind.
pub(super) fn toolchain_bound(graph: &Graph<'_>, libraries: &Libraries) -> BTreeSet<Id> {
    let bound = graph
        .members
        .values()
        .flat_map(|member| {
            member
                .edges
                .iter()
                .filter_map(|(id, edge)| matches!(edge, Edge::Toolchain).then_some(id))
        })
        .chain(libraries.values().flat_map(|library| {
            library
                .content
                .bindings
                .values()
                .filter_map(|(id, binding)| binding.root().is_none().then_some(id))
        }));
    crate::package_content::toolchain_closure(bound, |id| graph.toolchain_member(id))
}

/// Every published edge of the closure: the members', the published libraries' and the
/// pins of the toolchain packages they bind.
pub(super) fn incoming(
    members: &Members,
    libraries: &Libraries,
    toolchain: &BTreeSet<Id>,
) -> BTreeSet<(Id, Root)> {
    let direct = members.values().flat_map(|member| {
        member
            .edges
            .iter()
            .filter_map(|(id, binding)| match binding {
                Edge::Published(root, _) => Some((id.clone(), *root)),
                _ => None,
            })
    });
    let transitive = libraries.values().flat_map(|library| {
        library
            .content
            .bindings
            .values()
            .filter_map(|(id, binding)| binding.root().map(|root| (id.clone(), root)))
    });
    let pinned = crate::package_content::toolchain_pins(toolchain);
    direct.chain(transitive).chain(pinned).collect()
}

/// The least package that binds `root`: a published library, or a toolchain package of
/// `toolchain` that pins it.
pub(crate) fn via<'a>(
    libraries: &'a Libraries,
    toolchain: &'a BTreeSet<Id>,
    root: Root,
) -> Option<&'a Id> {
    let published = libraries
        .values()
        .filter(|library| {
            library
                .content
                .bindings
                .values()
                .any(|(_, binding)| binding.root() == Some(root))
        })
        .map(|library| &library.content.id);
    let pinned = toolchain.iter().filter(|id| {
        crate::package_content::toolchain_bindings(id)
            .is_some_and(|bindings| bindings.values().any(|pin| *pin == Some(root)))
    });
    published.chain(pinned).min()
}

pub(super) fn source(
    declared: &Declarations,
    libraries: &Libraries,
    toolchain: &BTreeSet<Id>,
    root: Root,
) -> crate::package_lock::LockSource {
    if let Some((_, source)) = declared.get(&root) {
        crate::package_lock::LockSource::from(source)
    } else if let Some(id) = via(libraries, toolchain, root) {
        crate::package_lock::LockSource::Via(id.clone())
    } else {
        crate::package_lock::LockSource::Store
    }
}

/// Populate the package store for published dependencies declared on the
/// workspace root even when no member currently inherits them (e.g. `hirsel
/// fetch . --locked` at a virtual workspace root). Does not touch `hirsel.lock`.
pub(super) fn fetch_workspace_dependencies(
    resolution: &super::Resolution,
    offline: bool,
) -> Result<(), super::Failure> {
    use crate::package_manifest::{Dependency, SourceLocation};
    use crate::package_store::{Entry, Frame};

    let mut fetched = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for dep in resolution.workspace.workspace_dependencies.values() {
        let Dependency::Published(id, root, source, _) = dep else {
            continue;
        };
        if resolution.workspace.members.contains_key(id)
            || resolution.libraries.contains_key(root)
            || crate::package_content::is_vendored(*root)
            || !visited.insert(*root)
        {
            continue;
        }
        match resolution.store.read(*root)? {
            Entry::Present(_) => continue,
            Entry::Damaged => {
                return Err(format!("{id} {root} is damaged in the package store").into());
            }
            Entry::Missing => {}
        }
        if offline {
            if resolution.workspace.member.is_none() {
                return Err(format!(
                    "{id} {root} is not in the package store and cannot be fetched offline"
                )
                .into());
            }
            continue;
        }
        let Some(source) = source else {
            if resolution.workspace.member.is_none() {
                return Err(format!(
                    "{id} {root} is not in the package store and declares no fetch source"
                )
                .into());
            }
            continue;
        };
        if let SourceLocation::Registry(origin) = source {
            let mut pending = vec![(id.clone(), *root)];
            while let Some((dep_id, dep_root)) = pending.pop() {
                let frame = [Frame {
                    id: &dep_id,
                    root: dep_root,
                    carrier: id,
                    origin,
                    floor: None,
                }];
                let libs = resolution.store.fetch_frames(&frame, &mut fetched)?;
                for library in libs.values() {
                    for (child_id, binding) in library.content.bindings.values() {
                        let Some(child_root) = binding.root() else {
                            continue;
                        };
                        if resolution.workspace.members.contains_key(child_id)
                            || resolution.libraries.contains_key(&child_root)
                            || crate::package_content::is_vendored(child_root)
                            || !visited.insert(child_root)
                        {
                            continue;
                        }
                        if matches!(resolution.store.read(child_root)?, Entry::Missing) {
                            pending.push((child_id.clone(), child_root));
                        }
                    }
                }
            }
        } else {
            resolution
                .store
                .fetch(&resolution.workspace.root, id, *root, source, &mut fetched)?;
        }
    }
    Ok(())
}
