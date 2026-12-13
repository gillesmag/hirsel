use super::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counts {
    pub nodes: u64,
    pub uses: u64,
    pub places: u64,
    pub calls: u64,
    pub types: u64,
    pub bytes: u64,
}
impl std::ops::AddAssign for Counts {
    fn add_assign(&mut self, o: Self) {
        self.nodes += o.nodes;
        self.uses += o.uses;
        self.places += o.places;
        self.calls += o.calls;
        self.types += o.types;
        self.bytes += o.bytes;
    }
}

#[derive(Debug, Default)]
pub struct CoreCheck {
    pub refusals: Vec<Refusal>,
    pub resource_refusal: Option<crate::ResourceRefusal>,
    pub gaps: Vec<Gap>,
    pub counts: Counts,
    pub function: Option<FuncId>,
    pub template: Option<GenericTemplate>,
    pub flow: flow::Facts,
    pub columns: crate::ColumnsChecks,
    pub constructor_types: std::collections::BTreeSet<DefPath>,
    pub computed: std::collections::BTreeSet<DefPath>,
    #[cfg(test)]
    pub probe_clones: usize,
}

impl CoreCheck {
    pub(super) fn inherit_nested_facts(&mut self, child: &mut Self) {
        self.columns.extend(std::mem::take(&mut child.columns));
        self.constructor_types.append(&mut child.constructor_types);
        self.computed.append(&mut child.computed);
    }

    pub(super) fn merge_refusals(
        &mut self,
        refusals: Vec<Refusal>,
        resource: Option<crate::ResourceRefusal>,
    ) -> bool {
        let refused = !refusals.is_empty() || resource.is_some();
        self.refusals.extend(refusals);
        self.resource_refusal = self.resource_refusal.take().or(resource);
        refused
    }
}
