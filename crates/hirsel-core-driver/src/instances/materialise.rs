//! An instance's materialisation: its retained code and the values its constant
//! slots bind (PROG-10), before the walk's bookkeeping.
use super::*;

/// The value of each constant a module's slots name (PROG-10), by path.
pub(crate) type Bindings = Option<Arc<[(DefPath, hirsel_core_ir::StaticValue)]>>;

/// Bind `module`'s constant slots to `values`, which name each one.
pub(crate) fn bind_values(module: &mut Module, values: &[(DefPath, hirsel_core_ir::StaticValue)]) {
    if values.is_empty() {
        return;
    }
    module
        .bind_constants(|path| {
            values
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, v)| v.clone())
        })
        .unwrap_or_else(|path| panic!("constant {path} has no value bound"));
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) enum MaterializedModule {
    Decoded(Module),
    Recipe {
        sites: Arc<hirsel_core_ir::normal::RetainedSites>,
        #[serde(skip)]
        decoded: std::sync::OnceLock<Module>,
    },
}

impl MaterializedModule {
    #[cfg(test)]
    pub(super) fn is_compact_recipe(&self) -> bool {
        matches!(self, Self::Recipe { .. })
    }
    #[cfg(test)]
    pub(super) fn is_decoded(&self) -> bool {
        match self {
            Self::Decoded(_) => true,
            Self::Recipe { decoded, .. } => decoded.get().is_some(),
        }
    }
    pub(super) fn ir(&self, code: &[u8], values: &Bindings) -> &Module {
        match self {
            Self::Decoded(module) => module,
            Self::Recipe { sites, decoded } => decoded.get_or_init(|| {
                let mut module = sites.restore(code);
                bind_values(&mut module, values.as_deref().unwrap_or_default());
                module
            }),
        }
    }
    /// The module, decoded afresh from a compact recipe and not kept, so a
    /// recipe shared by the request's tests never holds its decoding.
    pub(super) fn transient<'a>(
        &'a self,
        code: &[u8],
        values: &Bindings,
    ) -> std::borrow::Cow<'a, Module> {
        use std::borrow::Cow;
        match self {
            Self::Decoded(module) => Cow::Borrowed(module),
            Self::Recipe { sites, decoded } => decoded.get().map_or_else(
                || {
                    let mut module = sites.restore(code);
                    bind_values(&mut module, values.as_deref().unwrap_or_default());
                    Cow::Owned(module)
                },
                Cow::Borrowed,
            ),
        }
    }
}

/// An instance as the walk materialises it, before its walk-specific
/// bookkeeping: a function of its identity, its definition's published
/// record and its arguments' closures, which its identity names by hash.
#[derive(Clone)]
pub(crate) struct Materialised {
    pub(super) module: Option<Arc<MaterializedModule>>,
    pub(super) function: hirsel_core_ir::FuncId,
    pub(super) children: Vec<Child>,
    pub(super) body: ContentHash,
    pub(super) code: Arc<[u8]>,
    pub(super) slots: Vec<Identity>,
    pub(super) signatures: CodeSignatures,
    pub(super) adapters: Vec<Adapter>,
    pub(super) described: Vec<Identity>,
    pub(super) pass: Arc<crate::test_inputs::PassFacts>,
    pub(super) selected_target: bool,
    /// The reason of a `target.unsupported` call the retained code makes (PROG-6).
    pub(super) unsupported: Option<String>,
    pub(super) values: Bindings,
}
impl Materialised {
    /// This instance with a decoding cache of its own: the copy a request
    /// shares between its walks keeps its compact recipe and never a decoding.
    pub(super) fn unshared(&self) -> Self {
        let mut made = self.clone();
        if let Some(MaterializedModule::Recipe { sites, .. }) = self.module.as_deref() {
            made.module = Some(Arc::new(MaterializedModule::Recipe {
                sites: Arc::clone(sites),
                decoded: std::sync::OnceLock::new(),
            }));
        }
        made
    }
}
pub(super) fn materialise(
    key: &Identity,
    product: Option<&DefinitionProduct>,
    placement: Option<&crate::PackExportDecl>,
    arguments: &[&hirsel_core_ir::Closure],
    observe: &(dyn Fn(&Identity, &'static str) + Sync),
    compact_recipe: bool,
    verifier: Option<DefPath>,
    target: hirsel_core_layout::BuildTarget,
    values: &[(DefPath, Arc<crate::comptime::Value>)],
) -> Result<Materialised, InstanceStop> {
    let input = |message: String| InstanceStop::Input {
        definition: key.definition.clone(),
        message,
    };
    let mut built = match (product, placement) {
        (_, Some(decl)) => {
            hirsel_core_materialize::retain_checked(&decl.module, decl.adapter, target.into())
        }
        (None, None) => {
            observe(key, "load");
            hirsel_core_materialize::materialize_glue(key, arguments, target).map_err(input)?
        }
        (Some(product), None) => {
            // Decoded for this materialization only: holding every reached
            // body's module would add the whole program's IR to reach.
            let mut module = product
                .transient_ir()
                .map_err(|e| InstanceStop::from_io(key.definition.clone(), e))?;
            if let Some(verifier) = verifier {
                teardown::pin_verifier(module.to_mut(), product.check.function.unwrap(), verifier)
                    .map_err(input)?;
            }
            let own = Published {
                module: &module,
                function: product.check.function.unwrap(),
                template: product.check.template.as_ref(),
            };
            observe(key, "load");
            hirsel_core_materialize::materialize(&own, key, arguments, target).map_err(input)?
        }
    };
    observe(key, "materialize");
    let body = built.code.hash();
    // The constants the body names, in slot order, with their values.
    let constants = built.code.constants;
    let mut value_hashes = Vec::new();
    let bindings = if constants.is_empty() {
        None
    } else {
        let mut bindings = Vec::with_capacity(constants.len());
        value_hashes.reserve_exact(constants.len());
        for path in constants {
            let value = values
                .iter()
                .find(|(p, _)| p == &path)
                .ok_or_else(|| input(format!("constant {path} has no value")))?;
            bindings.push((path, value.1.value.clone()));
            value_hashes.push(value.1.hash);
        }
        Some(Arc::from(bindings))
    };
    let (slots, signatures, adapters) = {
        use hirsel_core_ir::normal::{self, Slot};
        let module = built.module.as_ref().expect("materialized module");
        let mut hashes = rustc_hash::FxHashMap::default();
        let mut signature = |function: FuncId| {
            let row = module.functions[function.index()].signature;
            *hashes
                .entry(row)
                .or_insert_with(|| normal::signature(module, function))
        };
        let signatures = CodeSignatures {
            own: signature(built.function),
            slots: built
                .children
                .iter()
                .map(|child| (child.identity.clone(), signature(child.function)))
                .collect(),
            values: value_hashes,
        };
        let mut children = built.children.iter();
        let slots = built
            .code
            .slots
            .iter()
            .map(|slot| match slot {
                Slot::External(_) => children
                    .next()
                    .expect("a child for each external slot")
                    .identity
                    .clone(),
                Slot::Builtin(definition) => Identity::plain(definition.clone()),
            })
            .collect();
        // An adapter of this instance's own function calls a body this module
        // holds; every other owner calls the same instance through a slot. The
        // record is of the adapter alone, so it names the instance as they do.
        let mut slotted = None;
        let adapters = module
            .functions
            .iter()
            .enumerate()
            .filter_map(|(i, function)| {
                function.body.as_ref()?;
                let key = &module.instances[function.instance.index()];
                key.definition.0.name.contains("$callable[").then(|| {
                    let adapter = hirsel_core_ir::FuncId(i as u32);
                    let calls_own = function.body.as_ref().is_some_and(|body| {
                        body.calls.iter().any(|site| {
                            site.callee == hirsel_core_ir::Callee::Direct(built.function)
                        })
                    });
                    let code = if adapter != built.function && calls_own {
                        let slotted = slotted.get_or_insert_with(|| {
                            let mut module = module.clone();
                            module.functions[built.function.index()].body = None;
                            module
                        });
                        normal::encode_shared_callable(slotted, adapter)
                    } else {
                        normal::encode_shared_callable(module, adapter)
                    };
                    Adapter {
                        identity: module.identity(function.instance),
                        body: code.hash(),
                        slots: code
                            .slots
                            .iter()
                            .map(|slot| slot.identity(module))
                            .collect(),
                    }
                })
            })
            .collect::<Vec<_>>();
        (slots, signatures, adapters)
    };
    let described = built.code.described;
    let unsupported = built
        .module
        .as_ref()
        .and_then(|module| hirsel_core_ir::unsupported_reason(module, built.function));
    if let Some(module) = built.module.as_mut() {
        bind_values(module, bindings.as_deref().unwrap_or_default());
    }
    let pass = Arc::new(crate::test_inputs::PassFacts::of(
        built.module.as_ref().expect("materialized module"),
    ));
    crate::working_sets::share_dev_closures(&mut built.children);
    Ok(Materialised {
        pass: Arc::clone(&pass),
        module: built.module.map(|module| {
            Arc::new(if compact_recipe {
                MaterializedModule::Recipe {
                    sites: Arc::clone(&pass.sites),
                    decoded: std::sync::OnceLock::new(),
                }
            } else {
                MaterializedModule::Decoded(module)
            })
        }),
        function: built.function,
        children: built.children,
        body,
        code: built.code.bytes.into(),
        slots,
        signatures,
        adapters,
        described,
        selected_target: built.selected_target,
        unsupported,
        values: bindings,
    })
}

impl CheckProduct {
    pub(super) fn instance_constants(
        &self,
        key: &Identity,
        product: Option<&DefinitionProduct>,
        target: hirsel_core_layout::BuildTarget,
    ) -> Result<Vec<(DefPath, Arc<crate::comptime::Value>)>, InstanceStop> {
        match product {
            Some(p) if !p.check.computed.is_empty() => {
                self.constant_values(&key.definition, &p.check.computed, target)
            }
            _ => Ok(Vec::new()),
        }
    }
}

impl InstanceSet {
    /// One empty symbol slot per row of this set, for [`Self::link_symbols`]:
    /// the threads emitting the set's units share them.
    pub fn symbol_names(&self) -> Vec<std::sync::OnceLock<String>> {
        (0..self.bodies.len())
            .map(|_| std::sync::OnceLock::new())
            .collect()
    }
}
