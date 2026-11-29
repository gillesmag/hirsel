use hirsel_pkg::package_content::{Id, Root, check_identity, toolchain_bindings};
use hirsel_pkg::package_lock::Row;
use hirsel_pkg::package_resolve::Resolution;
use hirsel_pkg::package_store::Entry;
use hirsel_pkg::package_workspace::{Edge, Workspace};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Serialize)]
pub(super) struct GraphDelta {
    added: ByDistance<Addition>,
    removed: ByDistance<String>,
    outside: Vec<String>,
}

#[derive(Serialize)]
struct ByDistance<T> {
    direct: Vec<T>,
    transitive: Vec<T>,
}

#[derive(Serialize)]
struct Addition {
    id: String,
    path: Vec<String>,
    introduced_by: Vec<String>,
}

fn prior_published_edges(
    id: &Id,
    root: Root,
    baseline: Option<&Resolution>,
    trial: &Resolution,
) -> Result<BTreeMap<Id, Option<Root>>, String> {
    let stored;
    let library = if let Some(library) = baseline
        .and_then(|old| old.libraries.get(&root))
        .or_else(|| trial.libraries.get(&root))
    {
        library
    } else {
        let Entry::Present(library) = trial
            .store
            .read(root)
            .map_err(|e| format!("{id} {root}: {e}"))?
        else {
            return Err(format!(
                "cannot determine the prior dependency graph: {id} {root} is unavailable"
            ));
        };
        stored = library;
        &stored
    };
    check_identity(id, root, &library.content.id)?;
    Ok(library.content.edges())
}

// A repair can start with two recorded roots of one identity. Visit both
// contents, but count the identity only once. A prior selection displaces both.
fn prior_dependencies(
    member: &Id,
    before: &Workspace,
    baseline: Option<&Resolution>,
    trial: &Resolution,
) -> Result<BTreeSet<Id>, String> {
    let mut pending = vec![(member.clone(), None)];
    let mut visited = BTreeSet::new();
    while let Some((id, recorded)) = pending.pop() {
        let local = before.members.get(&id);
        let root = recorded.filter(|_| local.is_none()).map(|root| {
            before
                .selections
                .get(&id)
                .map_or(root, |(selected, _)| *selected)
        });
        if !visited.insert((id.clone(), root)) {
            continue;
        }
        if let Some(local) = local {
            pending.extend(local.edges.iter().map(|(id, edge)| {
                let root = match edge {
                    Edge::Published(root, _) => Some(*root),
                    Edge::Toolchain | Edge::Member => None,
                };
                (id.clone(), root)
            }));
        } else if let Some(root) = root {
            pending.extend(prior_published_edges(&id, root, baseline, trial)?);
        } else {
            pending.extend(
                toolchain_bindings(&id).ok_or_else(|| format!("unknown toolchain package {id}"))?,
            );
        }
    }
    Ok(visited.into_iter().map(|(id, _)| id).collect())
}

impl GraphDelta {
    pub(super) fn new(
        member: &Id,
        before: &Workspace,
        baseline: Option<&Resolution>,
        trial: &Resolution,
        rows: &BTreeMap<Id, Row>,
    ) -> Result<Self, String> {
        let old = prior_dependencies(member, before, baseline, trial)?;
        // Sorted edges and a FIFO visit shortest paths in identity-chain order.
        let mut predecessor = BTreeMap::from([(member, None)]);
        let mut binders = BTreeMap::<&Id, BTreeSet<&Id>>::new();
        let mut queue = VecDeque::from([member]);
        while let Some(parent) = queue.pop_front() {
            for child in &rows[parent].edges {
                if !old.contains(child) {
                    binders.entry(child).or_default().insert(parent);
                }
                if let std::collections::btree_map::Entry::Vacant(entry) = predecessor.entry(child)
                {
                    entry.insert(Some(parent));
                    queue.push_back(child);
                }
            }
        }
        let mut outside = Vec::new();
        let (direct, transitive) = binders
            .into_iter()
            .map(|(id, parents)| {
                if !trial.workspace.members.contains_key(id) && rows[id].source != "toolchain" {
                    outside.push(id.to_string());
                }
                let mut path: Vec<_> = std::iter::successors(Some(id), |node| predecessor[node])
                    .map(ToString::to_string)
                    .collect();
                path.reverse();
                Addition {
                    id: id.to_string(),
                    path,
                    introduced_by: parents.into_iter().map(ToString::to_string).collect(),
                }
            })
            .partition(|added| added.path.len() == 2);
        let added = ByDistance { direct, transitive };
        let old_direct = &before.members[member].edges;
        let mut removed = ByDistance {
            direct: Vec::new(),
            transitive: Vec::new(),
        };
        for id in old.into_iter().filter(|id| !predecessor.contains_key(id)) {
            if old_direct.contains_key(&id) {
                removed.direct.push(id.to_string());
            } else {
                removed.transitive.push(id.to_string());
            }
        }
        Ok(Self {
            added,
            removed,
            outside,
        })
    }

    pub(super) fn print(&self, member: &str) {
        println!(
            "{member} dependency changes ({} outside packages added)",
            self.outside.len()
        );
        for (distance, added, removed) in [
            ("direct", &self.added.direct, &self.removed.direct),
            (
                "transitive",
                &self.added.transitive,
                &self.removed.transitive,
            ),
        ] {
            for addition in added {
                println!("  + {distance}: {}", addition.path.join(" -> "));
            }
            for id in removed {
                println!("  - {distance}: {id}");
            }
        }
        if !self.outside.is_empty() {
            println!("  outside: {}", self.outside.join(", "));
        }
    }
}
