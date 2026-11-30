use super::*;

/// Each expanded instance of a source definition, including its internal functions.
pub(super) type Expansions = BTreeMap<DefPath, Vec<(Identity, Arc<Expansion>)>>;

pub(super) struct PackageWalk {
    pub(super) closure: BTreeSet<PackageId>,
    pub(super) roots: BTreeSet<Identity>,
    pub(super) reads: BTreeSet<Identity>,
}

type Witnesses = Result<BTreeMap<u8, String>, String>;

pub(crate) struct Summary {
    graph: Graph,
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
            packages: walk.packages,
            records,
            expansions,
            resolver: walk.resolver,
        })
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
        if walk.product.definitions.len() != self.records.len() {
            return false;
        }
        // Identities bind type arguments by closure hash. Under the same declaration
        // context, identical edges supply the same arguments even across recursion.
        std::mem::swap(&mut walk.resolver, &mut self.resolver);
        let current = self.refresh_instances(walk);
        std::mem::swap(&mut walk.resolver, &mut self.resolver);
        current
    }

    fn refresh_instances(&mut self, walk: &Walk<'_>) -> bool {
        for ((path, body), (before, previous)) in
            walk.product.definitions.iter().zip(&mut self.records)
        {
            let next = record(body);
            if path != before
                || next.0 == ContentHash::default()
                || (next.1, next.2) != (previous.1, previous.2)
            {
                return false;
            }
            if next.0 == previous.0 {
                continue;
            }
            if let Some(instances) = self.expansions.get_mut(path) {
                for (id, old) in instances {
                    let Ok(new) = walk.expansion(id) else {
                        return false;
                    };
                    if old.nodes != new.nodes
                        || !old
                            .children
                            .iter()
                            .map(|c| &c.identity)
                            .eq(new.children.iter().map(|c| &c.identity))
                    {
                        return false;
                    }
                    *old = new;
                }
            }
            *previous = next;
        }
        true
    }
}
