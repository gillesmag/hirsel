use super::*;

impl CheckProduct {
    pub(crate) fn walk_instances_with_teardown(
        &self,
        entry: &DefPath,
        limit: usize,
        records: Option<(
            &crate::instances::Records,
            Option<(Option<&crate::reach::Reach>, &[bool], &[DefPath])>,
            &std::collections::BTreeSet<hirsel_core_ir::Identity>,
        )>,
        compact_recipe: bool,
        target: Option<hirsel_core_layout::Target>,
        store_teardown: bool,
    ) -> (
        crate::instances::InstanceSet,
        Result<Vec<Identity>, crate::instances::InstanceStop>,
    ) {
        let mut materialized =
            crate::instances::InstanceSet::for_reach(compact_recipe).for_target(target);
        let records = records.map(|(records, prior, damaged)| {
            (
                records,
                crate::instances::Expand {
                    prior: prior.and_then(|(p, _, _)| p),
                    changed: prior.map_or(&[], |(_, c, _)| c),
                    damaged,
                },
            )
        });
        let _phase = crate::meter::trace::span("instance walk");
        let instances = self.instances_observed(
            [Identity::plain(entry.clone())],
            limit,
            &mut materialized,
            records,
            store_teardown,
            |_, _| {},
        );
        (materialized, instances)
    }

    pub fn store_teardown_def(&self) -> Option<DefPath> {
        let path = DefPath::from_full(hirsel_core_ir::law::STORE_VERIFY_TEARDOWN)?;
        let defined = self.definitions.contains_key(&path)
            || self
                .image
                .as_ref()
                .and_then(|image| image.directory().ok())
                .is_some_and(|dir| dir.definitions.contains_key(&path));
        defined.then_some(path)
    }

    /// Keep the materialized instances when teardown adds a second root. Replay
    /// their edges in the ordinary two-root order so limits and diagnostic
    /// chains are identical to a fresh walk from both roots.
    pub(crate) fn collect_with_teardown(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: usize,
        mut step: impl FnMut(&Identity) -> Result<Vec<Identity>, crate::instances::InstanceStop>,
    ) -> Result<Vec<Identity>, crate::instances::InstanceStop> {
        use crate::instances::collect_instances;

        let roots: Vec<_> = roots.into_iter().collect();
        let mut children = std::collections::BTreeMap::new();
        let reached = collect_instances(roots.iter().cloned(), limit, |id| {
            let reads = step(id)?;
            children.insert(id.clone(), reads.clone());
            Ok(reads)
        })?;
        let contains = |path: &DefPath| {
            reached.iter().any(|id| &id.definition == path) && !self.is_foreign(path)
        };
        let constructor = DefPath::from_full(hirsel_core_ir::law::STORE_EMPTY_DB).unwrap();
        let Some(extra) = self
            .store_teardown_def()
            .filter(|extra| contains(&constructor) && !contains(extra))
        else {
            return Ok(reached);
        };
        drop(reached);
        collect_instances(
            roots.into_iter().chain([Identity::plain(extra)]),
            limit,
            |id| match children.remove(id) {
                Some(reads) => Ok(reads),
                None => step(id),
            },
        )
    }
}
