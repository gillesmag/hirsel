use super::{Graph, Node, Resolution, path_order, path_text, walk_paths};
use crate::package_content::{Id, Library, Root, check_encoding_minimum};
use crate::package_sources::Libraries;
use hirsel_core_ids::hirsel_version::Core;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;

/// The least author-declared minimum of all members that can reach a binding.
/// A declaration at a virtual root with no consumer uses the running release.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct MinimumBound {
    pub minimum: Core,
    pub member: Option<Id>,
    pub manifest: Option<PathBuf>,
}

impl MinimumBound {
    fn for_member(id: &Id, member: &super::Member) -> Option<Self> {
        let minimum = member.package.min_hirsel?;
        Some(Self {
            minimum,
            member: Some(id.clone()),
            manifest: Some(member.manifest_path.clone()),
        })
    }

    pub fn running() -> Result<Option<Self>, std::io::Error> {
        let running = hirsel_pkg::installed::running_version()?;
        Ok((!running.is_local()).then_some(Self {
            minimum: running.core(),
            member: None,
            manifest: None,
        }))
    }
}

#[derive(Default)]
pub struct MinimumBounds(BTreeMap<Id, MinimumBound>);

impl MinimumBounds {
    pub(super) fn from_graph(graph: &Graph<'_>, libraries: &Libraries) -> Self {
        let mut bounds = Self::default();
        for (id, member) in graph.members {
            if let Some(bound) = MinimumBound::for_member(id, member) {
                for node in graph.closure(id, libraries) {
                    bounds
                        .0
                        .entry(node.id().clone())
                        .and_modify(|current| {
                            if bound < *current {
                                *current = bound.clone();
                            }
                        })
                        .or_insert_with(|| bound.clone());
                }
            }
        }
        bounds
    }

    pub fn for_workspace(workspace: &super::Workspace, libraries: &Libraries) -> Self {
        Self::from_graph(
            &Graph {
                members: &workspace.members,
                selections: &workspace.selections,
                manifest: &workspace.directory,
            },
            libraries,
        )
    }

    pub fn get(&self, id: &Id) -> Option<&MinimumBound> {
        self.0.get(id)
    }
}

/// MIN-5 uses effective bindings (including selected floors), not the tested
/// roots carried by the packages. Only scoped and local members make a claim.
pub(super) fn check(graph: &Graph<'_>, libraries: &Libraries) -> Result<(), String> {
    let highest = graph
        .members
        .values()
        .map(|m| m.content.min_hirsel)
        .chain(libraries.values().map(|l| l.content.min_hirsel))
        .max();
    let mut violation = None;
    for (id, member) in graph.members {
        let declared = member.content.min_hirsel;
        if declared == Core::LOCAL || Some(declared) == highest {
            continue;
        }
        let paths = walk_paths(
            graph,
            libraries,
            [(1, vec![id.clone()], Node::Member(id.clone()))].into(),
        );
        for (node, path) in paths {
            let content = match node {
                Node::Member(ref id) => &graph.members[id].content,
                Node::Published(_, root) => &libraries[&root].content,
                Node::Toolchain(_) => continue,
            };
            if content.min_hirsel > declared
                && violation
                    .as_ref()
                    .is_none_or(|(_, prior, _): &(_, Vec<Id>, _)| path_order(&path, prior).is_lt())
            {
                violation = Some((member, path, content));
            }
        }
    }
    if let Some((member, path, dependency)) = violation {
        let manifest = member.manifest_path.display();
        let declared = member.content.min_hirsel;
        let required = dependency.min_hirsel;
        let path = path_text(&path);
        return Err(format!(
            "{manifest}: min_hirsel: {} declares {declared}, but {} {} requires Hirsel {required}\n  {path}\n  set min_hirsel: \"{required}\" in {manifest}, or select a release of {} that fits",
            member.content.id, dependency.id, dependency.version, dependency.id,
        ));
    }
    Ok(())
}

impl Resolution {
    pub fn minimum(&self, id: &Id) -> Option<Core> {
        let minimum = if let Some(member) = self.workspace.members.get(id) {
            member.content.min_hirsel
        } else {
            self.libraries
                .get(self.published.get(id)?)?
                .content
                .min_hirsel
        };
        (minimum != Core::LOCAL).then_some(minimum)
    }

    /// MIN-6: each member the archive carries declares a minimum that covers every
    /// package of its tested closure and the first Hirsel that reads the encoding this
    /// toolchain writes. A refusal leaves nothing written.
    pub(super) fn pack_minimums(&self, entries: &Libraries) -> Result<(), String> {
        for (root, library) in entries {
            let content = &library.content;
            // A toolchain package ships with its toolchain and declares no minimum.
            let Some(member) = self
                .workspace
                .members
                .get(&content.id)
                .filter(|_| content.min_hirsel != Core::LOCAL)
            else {
                continue;
            };
            let manifest = member.manifest_path.display();
            let declared = content.min_hirsel;
            // Breadth first, so the first path to each root is a least one.
            let mut paths: BTreeMap<Root, Vec<&Id>> = BTreeMap::from([(*root, vec![&content.id])]);
            let mut queue = VecDeque::from([*root]);
            let mut worst: Option<(&Library, Root)> = None;
            while let Some(at) = queue.pop_front() {
                let reached = &entries[&at];
                if reached.content.min_hirsel > declared
                    && worst.is_none_or(|(library, _)| {
                        reached.content.min_hirsel > library.content.min_hirsel
                    })
                {
                    worst = Some((reached, at));
                }
                for next in reached.content.edges().into_values().flatten() {
                    if entries.contains_key(&next) && !paths.contains_key(&next) {
                        let mut path = paths[&at].clone();
                        path.push(&entries[&next].content.id);
                        paths.insert(next, path);
                        queue.push_back(next);
                    }
                }
            }
            if let Some((dependency, at)) = worst {
                let required = dependency.content.min_hirsel;
                let path = paths[&at]
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Err(format!(
                    "{manifest}: min_hirsel: {} declares {declared}, but {} {} requires Hirsel {required}\n  {path}\n  set min_hirsel: \"{required}\" in {manifest}, or select a release of {} that fits",
                    content.id,
                    dependency.content.id,
                    dependency.content.version,
                    dependency.content.id
                ));
            }
            check_encoding_minimum(declared, &member.manifest_path)?;
        }
        Ok(())
    }
}
