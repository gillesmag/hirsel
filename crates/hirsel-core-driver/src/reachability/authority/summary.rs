use super::*;

/// Each expanded instance of a source definition, including its internal functions.
pub(super) type Expansions = BTreeMap<DefPath, BTreeMap<Identity, Arc<Expansion>>>;

pub(super) struct PackageWalk {
    pub(super) closure: BTreeSet<PackageId>,
    pub(super) roots: BTreeSet<Identity>,
    pub(super) reads: BTreeSet<Identity>,
}

pub(super) struct Seeds {
    pub(super) graph: Graph,
    pub(super) pending: BTreeSet<Identity>,
    pub(super) exports: BTreeSet<DefPath>,
}

type Witnesses = Result<BTreeMap<u8, String>, String>;

pub(crate) struct Summary {
    graph: Graph,
    overlaps: BTreeSet<Identity>,
    failures: BTreeMap<Identity, String>,
    seeds: Option<Seeds>,
    packages: BTreeMap<PackageId, PackageWalk>,
    pub(super) key: ContentHash,
    pub(super) facts: Facts,
    records: BTreeMap<DefPath, (ContentHash, bool, bool)>,
    expansions: Expansions,
    resolver: Resolver,
}

fn record(body: &DefinitionProduct) -> (ContentHash, bool, bool) {
    (
        body.record,
        body.check.template.is_none(),
        body.check.function.is_some(),
    )
}

impl Summary {
    pub(super) fn new(key: ContentHash, walk: Walk<'_>, facts: &Facts) -> Option<Self> {
        let expansions = walk.expansions?;
        let mut records = BTreeMap::new();
        for (path, body) in &walk.product.definitions {
            if body.record == ContentHash::default() {
                return None;
            }
            records.insert(path.clone(), record(body));
        }
        Some(Self {
            key,
            facts: facts.clone(),
            graph: walk.graph,
            overlaps: walk.overlaps,
            failures: walk.failures,
            seeds: walk.seeds,
            packages: walk.packages,
            records,
            expansions,
            resolver: walk.resolver,
        })
    }

    pub(super) fn take_unchanged(&mut self, product: &CheckProduct) -> Expansions {
        let mut expansions = std::mem::take(&mut self.expansions);
        expansions.retain(|path, _| {
            product.definitions.get(path).is_some_and(|body| {
                self.records
                    .get(path)
                    .is_some_and(|old| old.0 == body.record)
            })
        });
        expansions
    }

    /// A breadth-first walk reads the roots in order, then only the nodes it
    /// dequeues. This includes a missing or unresolved node at the first refusal.
    pub(super) fn package(
        &self,
        id: &PackageId,
        closure: &BTreeSet<PackageId>,
        roots: &BTreeSet<Identity>,
        graph: &Graph,
    ) -> Option<(&Witnesses, &BTreeSet<Identity>)> {
        let prior = self.packages.get(id)?;
        (prior.closure == *closure
            && prior.roots == *roots
            && prior
                .reads
                .iter()
                .all(|id| self.graph.get(id) == graph.get(id)))
        .then(|| (&self.facts[id], &prior.reads))
    }

    pub(super) fn refresh(&mut self, walk: &mut Walk<'_>) -> bool {
        // Roots can change even at the same declaration shape when a constant
        // gains an initializer function or a checked body becomes a template.
        if walk.product.definitions.len() != self.records.len()
            || !walk.product.definitions.iter().zip(&self.records).all(
                |((path, body), (old_path, previous))| {
                    let next = record(body);
                    path == old_path
                        && next.0 != ContentHash::default()
                        && (next.1, next.2) == (previous.1, previous.2)
                },
            )
        {
            return false;
        }
        if self.seeds.iter().flat_map(|s| &s.graph).any(|(id, node)| {
            node.unresolved
                .as_ref()
                .is_some_and(|reason| &walk.missing_body(&id.definition) != reason)
        }) {
            return false;
        }
        std::mem::swap(&mut walk.resolver, &mut self.resolver);
        let failures_match = self
            .failures
            .iter()
            .all(|(id, was)| walk.expansion(id).err().as_ref() == Some(was));
        let patches = failures_match.then(|| self.changed_nodes(walk)).flatten();
        std::mem::swap(&mut walk.resolver, &mut self.resolver);
        let Some(patches) = patches else {
            // The edge set changed. Rebuild the reachable instance graph from
            // the same roots, retaining package witnesses whose reads still match.
            walk.seeds = self.seeds.take();
            return false;
        };
        if !patches.is_empty() {
            let affected: Vec<_> = self
                .packages
                .iter()
                .filter(|(_, package)| patches.keys().any(|id| package.reads.contains(id)))
                .map(|(pkg, _)| pkg.clone())
                .collect();
            self.graph.extend(patches);
            for id in affected {
                let package = self.packages.get_mut(&id).unwrap();
                package.reads.clear();
                let facts = reached(
                    &self.graph,
                    &package.closure,
                    &package.roots,
                    None,
                    Some(&mut package.reads),
                );
                self.facts.insert(id, facts);
            }
        }
        true
    }

    fn changed_nodes(&mut self, walk: &Walk<'_>) -> Option<Graph> {
        let mut patches = Graph::new();
        for ((path, body), (_, previous)) in walk.product.definitions.iter().zip(&mut self.records)
        {
            let next = record(body);
            if next.0 == previous.0 {
                continue;
            }
            if let Some(instances) = self.expansions.get_mut(path) {
                for (id, old) in instances {
                    let new = walk.expansion(id).ok()?;
                    if old.nodes.len() != new.nodes.len()
                        || !old
                            .children
                            .iter()
                            .map(|c| &c.identity)
                            .eq(new.children.iter().map(|c| &c.identity))
                    {
                        return None;
                    }
                    for (key, value) in &new.nodes {
                        let node = old.nodes.get(key)?;
                        if node.children != value.children {
                            return None;
                        }
                        if node != value {
                            if self.overlaps.contains(key) {
                                return None;
                            }
                            patches.insert(key.clone(), value.clone());
                        }
                    }
                    *old = new;
                }
            }
            *previous = next;
        }
        Some(patches)
    }
}
