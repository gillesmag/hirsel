//! Close `Columns` row constraints over generic calls, without loading or
//! materializing bodies. An argument may depend on several caller parameters
//! when a record stores them in different fields.
use super::*;
use hirsel_core_front::{ColumnsArgument, columns_message};

#[derive(Clone, Default)]
pub(super) struct Columns {
    pub(super) refused: BTreeMap<DefPath, String>,
    pub(super) requirements: BTreeMap<DefPath, Vec<u32>>,
}

impl CheckProduct {
    pub(crate) fn check_columns_instance(
        &self,
        definition: &DefPath,
    ) -> Result<(), crate::instances::InstanceStop> {
        if let Some(message) = self.columns.refused.get(definition) {
            return Err(crate::instances::InstanceStop::Incomplete {
                definition: definition.clone(),
                message: format!("FAIL-8: {message}"),
            });
        }
        Ok(())
    }

    pub(crate) fn check_body_constraints(
        &mut self,
        produce: bool,
        mut bind: impl FnMut(&DefinitionProduct, &mut Site),
    ) -> io::Result<()> {
        let columns =
            hirsel_core_ids::published::catch_io(|| self.columns_refusals(produce, &mut bind))?;
        let flow = self.flow_refusals(&mut bind);
        self.diagnostics.extend(flow);
        self.diagnostics.extend(columns);
        self.noalloc_reach(bind);
        Ok(())
    }

    fn columns_refusals(
        &mut self,
        produce: bool,
        mut bind: impl FnMut(&DefinitionProduct, &mut Site),
    ) -> io::Result<Vec<Refusal>> {
        type Parameter = (DefPath, u32);
        let mut dependents = BTreeMap::<Parameter, Vec<Parameter>>::new();
        let mut concrete = Vec::new();
        let mut required = BTreeSet::new();
        let mut pending = Vec::new();
        let mut imported = BTreeSet::new();
        for body in self.definitions.values() {
            if body.check.columns.is_empty()
                || body.check.resource_refusal.is_some()
                || !body.check.refusals.is_empty()
            {
                continue;
            }
            for &parameter in &body.check.columns.parameters {
                pending.push((body.definition.clone(), parameter));
            }
            for call in &body.check.columns.calls {
                // The image already closed each callee's requirements over its calls.
                if let Some(image) = &self.image
                    && !self.definitions.contains_key(&call.callee)
                    && imported.insert(call.callee.clone())
                    && let Some(parameters) = image.directory()?.columns.get(&call.callee)
                {
                    pending.extend(parameters.iter().map(|&i| (call.callee.clone(), i)));
                }
                for (i, argument) in &call.arguments {
                    let target = (call.callee.clone(), *i);
                    match argument {
                        ColumnsArgument::Parameters(parameters) => dependents
                            .entry(target)
                            .or_default()
                            .extend(parameters.iter().map(|&i| (body.definition.clone(), i))),
                        ColumnsArgument::Finalizing(row) => {
                            concrete.push((target, call.site, row.clone(), Arc::clone(&body)));
                        }
                    }
                }
            }
        }
        while let Some(parameter) = pending.pop() {
            if required.insert(parameter.clone())
                && let Some(callers) = dependents.remove(&parameter)
            {
                pending.extend(callers);
            }
        }
        let mut refusals = Vec::new();
        let mut reported = BTreeSet::new();
        // Report at the source that first binds the concrete row. The same
        // source call can be visited more than once during body checking.
        for (target, mut site, row, body) in concrete {
            if !required.contains(&target) {
                continue;
            }
            bind(&body, &mut site);
            if reported.insert((site.source, site.item, site.span.start, row.clone())) {
                let message = columns_message(&row);
                self.columns
                    .refused
                    .entry(body.definition.clone())
                    .or_insert_with(|| message.clone());
                refusals.push(Refusal {
                    rule: "FAIL-8".into(),
                    primary: site,
                    causal: vec![],
                    declared: None,
                    required: None,
                    message,
                    unresolved: None,
                    detail: None,
                    callee: None,
                    comparison: None,
                });
            }
        }
        if produce {
            for (definition, parameter) in required {
                if !imported.contains(&definition) {
                    self.columns
                        .requirements
                        .entry(definition)
                        .or_default()
                        .push(parameter);
                }
            }
        }
        Ok(refusals)
    }
}
