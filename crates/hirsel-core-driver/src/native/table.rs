use super::*;

/// The table entries a Cranelift development build's objects give the reach
/// record, with their closures.
#[derive(Default)]
pub(crate) struct Table {
    pub(super) entries: Vec<crate::reach::Fresh>,
    pub(super) closures: Vec<Arc<hirsel_core_ir::Closure>>,
    by_hash: std::collections::BTreeMap<ContentHash, u32>,
}
impl Table {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push<'c>(
        &mut self,
        instances: &[Identity],
        foreign: &BTreeSet<Identity>,
        identity: &Identity,
        own: Option<ContentHash>,
        body: ContentHash,
        pass: &Arc<crate::test_inputs::PassFacts>,
        location: crate::instances::Location,
        object: Bare,
        debug: Option<Bare>,
        definitions: &super::glue::Definitions,
        children: impl IntoIterator<Item = (Option<u32>, &'c Identity)>,
        slots: &[Identity],
        signatures: &crate::instances::CodeSignatures,
        adapters: &[crate::instances::Adapter],
        described: impl IntoIterator<Item = (Option<u32>, &'c Identity)>,
        items: Vec<DefPath>,
        closures: impl IntoIterator<Item = &'c Arc<hirsel_core_ir::Closure>>,
    ) {
        // A child's position in the prior record is its position here when
        // the instance there is the same.
        let index = |(hint, c): (Option<u32>, &Identity)| match hint {
            Some(k) if instances.get(k as usize) == Some(c) => k,
            _ => instances
                .binary_search(c)
                .expect("the instances an instance calls or describes are reached")
                as u32,
        };
        let children = children
            .into_iter()
            .filter(|(_, child)| !foreign.contains(child))
            .map(index)
            .collect();
        let described = described.into_iter().map(index).collect();
        let closures = closures
            .into_iter()
            .map(|c| {
                *self.by_hash.entry(c.hash).or_insert_with(|| {
                    self.closures.push(Arc::clone(c));
                    self.closures.len() as u32 - 1
                })
            })
            .collect();
        self.entries.push(crate::reach::Fresh {
            identity: identity.clone(),
            own,
            body,
            pass: Arc::clone(pass),
            location,
            object,
            debug,
            definitions: definitions.clone(),
            children,
            slots: slots.to_vec(),
            signatures: signatures.clone(),
            adapters: adapters.to_vec(),
            described,
            items,
            closures,
        });
    }
}
