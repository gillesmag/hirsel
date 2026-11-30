//! Close `Columns` row constraints over generic calls, without loading or
//! materializing bodies. An argument may depend on several caller parameters
//! when a record stores them in different fields.
use super::*;
use hirsel_core_front::{ColumnsArgument, columns_message};

impl CheckProduct {
    pub(crate) fn check_columns_instance(
        &self,
        definition: &DefPath,
    ) -> Result<(), crate::instances::InstanceStop> {
        if let Some(message) = self.columns_refused.get(definition) {
            return Err(crate::instances::InstanceStop::Incomplete {
                definition: definition.clone(),
                message: format!("FAIL-8: {message}"),
            });
        }
        Ok(())
    }

    pub(crate) fn check_body_constraints(
        &mut self,
        mut bind: impl FnMut(&DefinitionProduct, &mut Site),
    ) -> io::Result<()> {
        let columns = self.columns_refusals(&mut bind)?;
        let flow = self.flow_refusals(&mut bind);
        self.diagnostics.extend(flow);
        self.diagnostics.extend(columns);
        self.noalloc_reach(bind);
        Ok(())
    }

    fn columns_refusals(
        &mut self,
        mut bind: impl FnMut(&DefinitionProduct, &mut Site),
    ) -> io::Result<Vec<Refusal>> {
        type Parameter = (DefPath, u32);
        let mut dependents = BTreeMap::<Parameter, Vec<Parameter>>::new();
        let mut concrete = Vec::new();
        let mut required = BTreeSet::new();
        let mut pending = Vec::new();
        let mut queue = self
            .definitions
            .values()
            .filter(|body| !body.check.columns.is_empty())
            .cloned()
            .collect::<Vec<_>>();
        let mut missing = BTreeSet::new();
        while let Some(body) = queue.pop() {
            if body.check.resource_refusal.is_some() || !body.check.refusals.is_empty() {
                continue;
            }
            for &parameter in &body.check.columns.parameters {
                pending.push((body.definition.clone(), parameter));
            }
            for call in &body.check.columns.calls {
                if !self.definitions.contains_key(&call.callee)
                    && missing.insert(call.callee.clone())
                    && let Some(image) = &self.image
                    && image.has_body(&call.callee)?
                {
                    let callee = image.demand(&call.callee)?;
                    queue.push(callee);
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
                self.columns_refused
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
                });
            }
        }
        Ok(refusals)
    }
}
