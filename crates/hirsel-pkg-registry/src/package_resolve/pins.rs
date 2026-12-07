//! The published edges toolchain pins add to a closure, and the source a lock row names for
//! a root (packages sections 5 and 8).

use super::{Declarations, Graph, Members};
use crate::package_content::{Id, Root};
use crate::package_sources::Libraries;
use crate::package_workspace::Edge;
use std::collections::{BTreeMap, BTreeSet};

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

/// The refusal for an identity bound both to the toolchain and to a member or published
/// root, naming each binding: what binds it to the toolchain and the member or root it is
/// otherwise bound to, with its version.
pub(super) fn toolchain_clash(
    graph: &Graph<'_>,
    libraries: &Libraries,
    toolchain: &BTreeSet<Id>,
    incoming: &BTreeSet<(Id, Root)>,
    id: &Id,
) -> String {
    let member_name = |member: &Id| {
        let dir = graph.members[member].directory.display().to_string();
        format!(
            "the member {}",
            if dir.is_empty() { ".".into() } else { dir }
        )
    };
    let rootless = |bindings: &BTreeMap<String, (Id, crate::package_content::Binding)>| {
        bindings
            .values()
            .any(|(bound, binding)| bound == id && binding.root().is_none())
    };
    let by = (graph.members.iter())
        .find(|(_, member)| matches!(member.edges.get(id), Some(Edge::Toolchain)))
        .map(|(member, _)| member_name(member))
        .or_else(|| {
            (libraries.values())
                .find(|library| rootless(&library.content.bindings))
                .map(|library| format!("{} {}", library.content.id, library.content.version))
        })
        .or_else(|| {
            toolchain
                .iter()
                .find(|package| {
                    crate::package_content::toolchain_bindings(package)
                        .is_some_and(|bindings| bindings.get(id).is_some_and(Option::is_none))
                })
                .map(|package| format!("the toolchain package {package}"))
        })
        .unwrap_or_else(|| "the toolchain".into());
    let other = match graph.members.get(id) {
        Some(member) => format!("{} {}", member_name(id), member.content.version),
        None => {
            let root = incoming
                .iter()
                .find(|(bound, _)| bound == id)
                .map(|(_, root)| *root)
                .expect("a clash without a member has an incoming edge");
            let version = libraries.get(&root).map_or(String::new(), |library| {
                format!(" {}", library.content.version)
            });
            match via(libraries, toolchain, root) {
                Some(binder) => format!("{root}{version}, bound by {binder}"),
                None => format!("{root}{version}"),
            }
        }
    };
    format!(
        "{id} is bound both to the toolchain, by {by}, and to {other}; only a library root \
         (--libraries ROOT) whose programs/ holds {} supplies a toolchain package from source",
        id.name
    )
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
) -> hirsel_pkg::package_lock::LockSource {
    if let Some((_, source)) = declared.get(&root) {
        hirsel_pkg::package_lock::LockSource::from(source)
    } else if let Some(id) = via(libraries, toolchain, root) {
        hirsel_pkg::package_lock::LockSource::Via(id.clone())
    } else {
        hirsel_pkg::package_lock::LockSource::Store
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
    use crate::package_sources::{Entry, Frame};

    let mut fetched = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for dep in resolution.workspace.workspace_dependencies.values() {
        let Dependency::Published(id, root, source, _) = dep else {
            continue;
        };
        if resolution.workspace.members.contains_key(id)
            || resolution.libraries.contains_key(root)
            || !visited.insert(*root)
        {
            continue;
        }
        // A git source is held only with its commit record (GIT-12).
        let supplied = resolution.store.cache.supplies(source.as_ref(), *root)?;
        if crate::package_content::is_vendored(*root) && supplied {
            continue;
        }
        match resolution.store.cache.read(*root)? {
            Entry::Present(_) if supplied => continue,
            Entry::Present(_) => {}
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
                let libs = resolution
                    .store
                    .registry()
                    .fetch_frames(&frame, &mut fetched)?;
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
                        if matches!(resolution.store.cache.read(child_root)?, Entry::Missing) {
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
