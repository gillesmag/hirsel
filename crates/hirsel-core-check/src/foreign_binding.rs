//! FFI-10, FFI-11 and FFI-16: a checked program's foreign leaves, the import
//! tables of its contained modules and each reached foreign function's address.
use crate::code_store::ObjectKind;
use crate::instances::InstanceSet;
use crate::{CheckProduct, InstanceLimit, NativeStop};
use hirsel_code_admission::contained::{Bindings, Lanes, admit_with};
use hirsel_core_ids::{ContentHash, DefPath, PackageId};
use hirsel_core_ir::Identity;
use hirsel_core_ir::address::{contained_address, foreign_address};
use hirsel_core_ir::release_recipe::{
    ContainedImport, ContainedImports, ForeignCode, ForeignFunction, ForeignLeaf, ForeignTarget,
    MemberBinding, ObjectRef,
};
use hirsel_core_resolve::{ForeignArchiveCapture, ForeignModuleCapture};
use std::collections::{BTreeMap, BTreeSet};
use std::io;

pub type ForeignModules = BTreeMap<String, ForeignLeaf>;

/// A sealed archive or module as the release recipe names it.
pub fn archive_ref(row: &ForeignArchiveCapture) -> ObjectRef {
    ObjectRef {
        hash: ContentHash(row.pin.0),
        len: row.bytes.len() as u64,
    }
}

/// A module's code as the release recipe records it: its thread declaration and
/// archives by target, or its one contained module and import table (FFI-2,
/// FFI-10, FFI-16).
pub fn recipe_code(
    capture: &ForeignModuleCapture,
    imports: impl FnOnce() -> hirsel_core_ir::release_recipe::ContainedImports,
) -> ForeignCode {
    match &capture.code {
        hirsel_core_resolve::ForeignCode::Native { thread, archives } => ForeignCode::Native {
            thread: *thread,
            targets: archives
                .iter()
                .map(|(target, row)| ForeignTarget {
                    target: target.clone(),
                    archive: archive_ref(row),
                    system: row.system.clone(),
                })
                .collect(),
        },
        hirsel_core_resolve::ForeignCode::Wasm { module: row, .. } => ForeignCode::Wasm {
            module: archive_ref(row),
            imports: imports(),
        },
    }
}

/// FFI-16: a contained function is addressed by its module's pin, a linked one
/// by its archive-set digest.
pub fn addresses<'a>(
    leaf: &'a ForeignLeaf,
    capture: &ForeignModuleCapture,
) -> impl Fn(&ForeignFunction) -> ContentHash + 'a {
    let code = capture.wasm().map(|module| module.pin).ok_or_else(|| {
        let mut rows = Vec::new();
        leaf.encode_archive_set(&mut rows);
        ObjectKind::ForeignArchive.hash(&rows)
    });
    let imports = leaf.imports().cloned().unwrap_or_default();
    move |function| match code {
        Ok(pin) => contained_address(function, &leaf.symbols, pin.0, &imports),
        Err(archives) => foreign_address(function, &leaf.symbols, archives),
    }
}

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
    /// A function of a contained module (FFI-10).
    pub fn is_contained(&self, function: &DefPath) -> bool {
        self.foreign_capture(function)
            .is_ok_and(|(_, capture)| capture.wasm().is_some())
    }

    pub fn foreign_capture(
        &self,
        function: &DefPath,
    ) -> Result<(DefPath, &ForeignModuleCapture), NativeStop> {
        let path = &function.0;
        let capture = self
            .foreign_inputs
            .get(&path.package)
            .and_then(|modules| modules.get(&path.modules));
        let (Some(capture), Some((name, parent))) = (capture, path.modules.split_last()) else {
            return Err(NativeStop::Entry(format!(
                "no captured foreign table for {function}"
            )));
        };
        let module = DefPath::from(hirsel_core_ids::ItemPath {
            package: path.package.clone(),
            modules: parent.to_vec(),
            name: name.clone(),
        });
        Ok((module, capture))
    }

    /// An interface that a contained module names (FFI-14 Grants).
    pub fn contains_foreign_module(&self, interface: &str) -> bool {
        let mut headers = self.foreign_headers.iter();
        headers.any(|(f, (i, _))| i.to_string() == interface && self.is_contained(f))
    }

    pub fn foreign_modules(
        &self,
        functions: &BTreeSet<Identity>,
        tables: &BTreeMap<String, ContainedImports>,
    ) -> Result<ForeignModules, NativeStop> {
        let mut modules = BTreeMap::new();
        for identity in functions {
            let function = &identity.definition;
            let (module, capture) = self.foreign_capture(function)?;
            let (_, header) = self.foreign_headers.get(function).ok_or_else(|| {
                NativeStop::Entry(format!("no checked foreign header for {function}"))
            })?;
            let key = module.definition_identity();
            let leaf = modules.entry(key.clone()).or_insert_with(|| ForeignLeaf {
                module,
                symbols: capture.symbols.clone(),
                code: recipe_code(capture, || tables.get(&key).cloned().unwrap_or_default()),
                functions: Vec::new(),
            });
            leaf.functions.push(ForeignFunction {
                identity: identity.clone(),
                header: header.clone(),
            });
        }
        Ok(modules)
    }

    /// FFI-16: each reached foreign function's address, after each contained
    /// module's import table is made from its targets' addresses.
    pub fn bind_foreign_addresses(
        &self,
        instances: &mut InstanceSet,
        limit: InstanceLimit,
    ) -> io::Result<()> {
        let mut modules = self
            .foreign_modules(&instances.foreign, &BTreeMap::new())
            .map_err(io::Error::other)?;
        for (identity, leaf) in &mut modules {
            let (_, capture) = self
                .foreign_capture(&leaf.functions[0].identity.definition)
                .map_err(io::Error::other)?;
            if capture.wasm().is_some() {
                let table = self
                    .contained_table(leaf, capture, instances, limit)
                    .map_err(io::Error::other)?;
                if let hirsel_core_ir::release_recipe::ForeignCode::Wasm { imports, .. } =
                    &mut leaf.code
                {
                    *imports = table.clone();
                }
                instances.contained_imports.insert(identity.clone(), table);
            }
        }
        for leaf in modules.values() {
            let (_, capture) = self
                .foreign_capture(&leaf.functions[0].identity.definition)
                .map_err(io::Error::other)?;
            let address = addresses(leaf, capture);
            instances.foreign_addresses.extend(
                leaf.functions
                    .iter()
                    .map(|function| (function.identity.clone(), address(function))),
            );
        }
        Ok(())
    }

    /// FFI-11: the functions a contained function's module may bind, which
    /// the walk reaches beside it. A native function has none.
    pub fn contained_targets(&self, function: &DefPath) -> Vec<Identity> {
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
    fn contained_table(
        &self,
        leaf: &ForeignLeaf,
        capture: &ForeignModuleCapture,
        instances: &InstanceSet,
        limit: InstanceLimit,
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
