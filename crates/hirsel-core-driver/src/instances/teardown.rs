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
            hirsel_guard::jobs(),
            &|_, _| {},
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
    pub(crate) fn collect_with_teardown<S: Sync, P: Send>(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: usize,
        jobs: usize,
        state: &mut S,
        prepare: impl Fn(&S, &Identity) -> Result<P, crate::instances::InstanceStop> + Sync,
        mut merge: impl FnMut(
            &mut S,
            &Identity,
            P,
        ) -> Result<Vec<Identity>, crate::instances::InstanceStop>,
    ) -> Result<Vec<Identity>, crate::instances::InstanceStop> {
        use crate::instance_walk::walk;

        let roots: Vec<_> = roots.into_iter().collect();
        let mut children = std::collections::BTreeMap::new();
        let reached = walk(
            roots.iter().cloned(),
            limit,
            jobs,
            &mut (&mut *state, &mut children),
            |(state, _), id| prepare(state, id),
            |(state, children), id, prepared| {
                let reads = merge(state, id, prepared)?;
                children.insert(id.clone(), reads.clone());
                Ok(reads)
            },
        )?;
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
        walk(
            roots.into_iter().chain([Identity::plain(extra)]),
            limit,
            jobs,
            &mut (state, &children),
            |(state, children), id| match children.contains_key(id) {
                true => Ok(None),
                false => prepare(state, id).map(Some),
            },
            |(state, children), id, prepared| match prepared {
                None => Ok(children[id].clone()),
                Some(prepared) => merge(state, id, prepared),
            },
        )
    }
}
