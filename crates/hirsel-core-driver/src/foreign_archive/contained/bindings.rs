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

    fn check(&mut self, _: &DefPath) -> Result<(), String> {
        // A target's reach is checked once every target is known, when its
        // address is computed: it may reach no foreign function, so it can
        // never call back into the guest (FFI-16).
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
    /// foreign function.
    pub(crate) fn contained_table(
        &self,
        leaf: &ForeignLeaf,
        capture: &ForeignModuleCapture,
        instances: &InstanceSet,
        reached: &[Identity],
    ) -> Result<ContainedImports, String> {
        let (Some(module), Some(namespaces)) = (capture.wasm(), capture.imports()) else {
            return Err(format!("{} is not a contained module", leaf.module));
        };
        let mut live = Live {
            product: self,
            package: &leaf.module.0.package,
            namespaces,
        };
        let checked = admit_with(leaf, module.pin.0, &module.path, &module.bytes, &mut live)
            .map_err(|error| error.to_string())?;
        let targets = (checked.imports.iter())
            .map(|row| Identity::plain(row.target.clone()))
            .collect::<BTreeSet<_>>();
        let addresses = if targets.is_empty() {
            BTreeMap::new()
        } else {
            instances
                .groups(reached, None, targets, &BTreeMap::new(), |_, _| {})
                .ok_or_else(|| {
                    format!(
                        "FFI-11: the import targets of {} reach foreign code, which a \
                         contained module's imports do not admit",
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
