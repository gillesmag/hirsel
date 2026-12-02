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
) -> String {
    if let Some((_, source)) = declared.get(&root) {
        source.to_string()
    } else if let Some(id) = via(libraries, toolchain, root) {
        format!("via:{id}")
    } else {
        "store".into()
    }
}
