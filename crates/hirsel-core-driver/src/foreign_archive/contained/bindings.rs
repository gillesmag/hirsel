//! FFI-11 and FFI-16: a contained module's imports bound to the checked
//! functions of the modules its manifest names, and the table they record.
use crate::CheckProduct;
use crate::instances::InstanceSet;
use hirsel_code_admission_host::contained::{Bindings, Lanes, admit_with};
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_core_ir::Identity;
use hirsel_core_ir::release_recipe::{
    ContainedImport, ContainedImports, ForeignLeaf, MemberBinding,
};
use hirsel_core_resolve::ForeignModuleCapture;
use std::collections::{BTreeMap, BTreeSet};

/// The checked source a contained module's imports bind against.
struct Live<'p> {
    product: &'p CheckProduct,
    package: &'p PackageId,
    namespaces: &'p BTreeMap<String, Vec<String>>,
    instances: &'p InstanceSet,
}

impl Bindings for Live<'_> {
    type Target = DefPath;

    fn bound(&self, namespace: &str) -> bool {
        self.namespaces.contains_key(namespace)
    }

    fn resolve(&mut self, namespace: &str, field: &str) -> Result<(Lanes, DefPath), String> {
        let modules = &self.namespaces[namespace];
        let mut callbacks = self.product.contained_callbacks.iter();
        let found = callbacks.find(|(path, _)| {
            path.0.package == *self.package && path.0.modules == *modules && path.0.name == field
        });
        match found {
            None => Err(format!("{} has no function {field:?}", modules.join("."))),
            Some((_, Err(reason))) => Err(reason.clone()),
            Some((path, Ok((params, result)))) => Ok((
                Lanes {
                    params: params.clone(),
                    result: *result,
                },
                path.clone(),
            )),
        }
    }

    /// FFI-12 Checked bodies: a target's reach, every body of each reached
    /// module included, runs only admitted operations and reaches no foreign
    /// or guest call and no instance without a checked body. The first such
    /// edge is reported with its path, in slot order.
    fn check(&mut self, target: &DefPath) -> Result<(), String> {
        let root = Identity::plain(target.clone());
        let mut parent: BTreeMap<Identity, Option<Identity>> =
            BTreeMap::from([(root.clone(), None)]);
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            let refusal = if self.instances.foreign.contains(&node) {
                Some("a foreign call".to_owned())
            } else {
                match self.instances.get_opt(&node) {
                    None => Some("a call without a checked body".to_owned()),
                    Some(body) => match body.ir() {
                        Err(error) => Some(format!("an undecodable body ({error})")),
                        Ok(module) => {
                            hirsel_core_ir::release_recipe::guest_import::forbidden_call(module)
                        }
                    },
                }
            };
            if let Some(refusal) = refusal {
                let mut path = vec![node.definition.to_string()];
                let mut at = &node;
                while let Some(Some(up)) = parent.get(at) {
                    path.push(up.definition.to_string());
                    at = up;
                }
                path.reverse();
                return Err(format!("{refusal} is forbidden: {}", path.join(" -> ")));
            }
            let body = self.instances.get_opt(&node).expect("checked above");
            for slot in body.slots.iter().rev() {
                if !parent.contains_key(slot) {
                    parent.insert(slot.clone(), Some(node.clone()));
                    stack.push(slot.clone());
                }
            }
        }
        Ok(())
    }

    fn namespaces(&self) -> Vec<String> {
        self.namespaces.keys().cloned().collect()
    }
}

impl CheckProduct {
    /// FFI-11: the functions a contained function's module may bind, which
    /// the walk reaches beside it. A native function has none.
    pub(crate) fn contained_targets(&self, function: &DefPath) -> Vec<Identity> {
        let Some(namespaces) = self
            .foreign_capture(function)
            .ok()
            .and_then(|(_, capture)| capture.imports())
        else {
            return Vec::new();
        };
        let bound: BTreeSet<&Vec<String>> = namespaces.values().collect();
        (self.contained_callbacks.iter())
            .filter(|(path, lanes)| {
                lanes.is_ok()
                    && path.0.package == function.0.package
                    && bound.contains(&path.0.modules)
            })
            .map(|(path, _)| Identity::plain(path.clone()))
            .collect()
    }

    /// FFI-16: the import table of a reached contained `leaf`. Each target's
    /// address is computed before the guest's, from a reach that holds no
    /// foreign function. The module's targets are walked afresh, so every body
    /// they reach is checked whichever tier served the caller's own walk.
    pub(crate) fn contained_table(
        &self,
        leaf: &ForeignLeaf,
        capture: &ForeignModuleCapture,
        instances: &InstanceSet,
        limit: crate::InstanceLimit,
    ) -> Result<ContainedImports, String> {
        let (Some(module), Some(namespaces)) = (capture.wasm(), capture.imports()) else {
            return Err(format!("{} is not a contained module", leaf.module));
        };
        let mut closed = instances.materializing();
        let candidates = self.contained_targets(&leaf.functions[0].identity.definition);
        self.instances_observed(
            candidates,
            limit,
            &mut closed,
            None,
            instances.store_teardown(),
            hirsel_guard::jobs(),
            &|_, _| {},
        )
        .map_err(|stop| {
            format!(
                "FFI-12: the import targets of {} do not walk: {stop}",
                leaf.module
            )
        })?;
        let mut live = Live {
            product: self,
            package: &leaf.module.0.package,
            namespaces,
            instances: &closed,
        };
        let checked = admit_with(leaf, module.pin.0, &module.path, &module.bytes, &mut live)
            .map_err(|error| error.to_string())?;
        let targets = (checked.imports.iter())
            .map(|row| Identity::plain(row.target.clone()))
            .collect::<BTreeSet<_>>();
        // The targets' closure, which `check` proved holds no foreign call, so
        // its groups need no foreign address; callers of foreign code stay out.
        let mut closure = BTreeSet::new();
        let mut stack: Vec<Identity> = targets.iter().cloned().collect();
        while let Some(node) = stack.pop() {
            if let Some(body) = closed.get_opt(&node)
                && closure.insert(node)
            {
                stack.extend(body.slots.iter().cloned());
            }
        }
        let closure: Vec<Identity> = closure.into_iter().collect();
        let addresses = if targets.is_empty() {
            BTreeMap::new()
        } else {
            closed
                .groups(&closure, None, targets, &BTreeMap::new(), |_, _| {})
                .ok_or_else(|| {
                    format!(
                        "FFI-16: the import targets of {} have no code address",
                        leaf.module
                    )
                })?
        };
        let rows = checked.imports.into_iter().map(|row| {
            let identity = Identity::plain(row.target);
            let address = addresses.get(&identity).copied().ok_or_else(|| {
                format!(
                    "FFI-16: no address for the import target {}",
                    identity.definition
                )
            })?;
            Ok(ContainedImport {
                namespace: row.namespace,
                field: row.field,
                params: row.lanes.params,
                result: row.lanes.result,
                target: MemberBinding { identity, address },
            })
        });
        Ok(ContainedImports {
            rows: rows.collect::<Result<_, String>>()?,
        })
    }
}
