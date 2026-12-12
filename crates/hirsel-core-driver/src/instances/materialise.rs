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

pub(super) struct MaterializedModule {
    pub(super) sites: Arc<CompactSites>,
    decoded: std::sync::OnceLock<Box<Module>>,
}

impl MaterializedModule {
    pub(super) fn recipe(sites: Arc<CompactSites>) -> Self {
        Self {
            sites,
            decoded: std::sync::OnceLock::new(),
        }
    }
    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub(super) fn is_compact_recipe(&self) -> bool {
        true
    }
    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub(super) fn is_decoded(&self) -> bool {
        self.decoded.get().is_some()
    }
    pub(super) fn ir(&self, code: &BodyCode, values: &Bindings) -> &Module {
        self.decoded.get_or_init(|| {
            let mut module = self.sites.restore(&code.bytes());
            bind_values(&mut module, values.as_deref().unwrap_or_default());
            Box::new(module)
        })
    }
    /// The module, decoded afresh from a compact recipe and not kept, so a
    /// recipe shared by the request's tests never holds its decoding.
    pub(super) fn transient<'a>(
        &'a self,
        code: &BodyCode,
        values: &Bindings,
    ) -> std::borrow::Cow<'a, Module> {
        use std::borrow::Cow;
        self.decoded.get().map(Box::as_ref).map_or_else(
            || {
                let mut module = self.sites.restore(&code.bytes());
                bind_values(&mut module, values.as_deref().unwrap_or_default());
                Cow::Owned(module)
            },
            Cow::Borrowed,
        )
    }
}

/// An instance as the walk materialises it, before its walk-specific
/// bookkeeping: a function of its identity, its definition's published
/// record and its arguments' closures, which its identity names by hash.
#[derive(Clone)]
pub(crate) struct Materialised {
    pub(super) module: Option<Arc<MaterializedModule>>,
    pub(super) function: hirsel_core_ir::FuncId,
    /// Distinct child argument closures reached by this instance, by hash.
    pub(super) closures: Arc<[Arc<hirsel_core_ir::Closure>]>,
    pub(super) externals: Arc<[(hirsel_core_ir::FuncId, Identity)]>,
    pub(super) body: ContentHash,
    pub(super) code: BodyCode,
    pub(super) slots: Arc<[Identity]>,
    pub(super) signatures: Arc<CodeSignatures>,
    pub(super) adapters: Arc<[Adapter]>,
    pub(super) described: Arc<[Identity]>,
    pub(super) pass: Arc<crate::test_inputs::PassFacts>,
    pub(super) selected_target: bool,
    /// The reason of a `target.unsupported` call the retained code makes (PROG-6).
    pub(super) unsupported: Option<String>,
    pub(super) values: Bindings,
}
impl Materialised {
    #[cfg(test)]
    pub(crate) fn has_decoded_module(&self) -> bool {
        self.module
            .as_deref()
            .is_some_and(MaterializedModule::is_decoded)
    }

    /// This instance with a decoding cache of its own: the copy a request
    /// shares between its walks keeps its compact recipe and never a decoding.
    pub(super) fn unshared(&self) -> Self {
        let mut made = self.clone();
        if let Some(module) = self.module.as_deref() {
            made.module = Some(Arc::new(MaterializedModule::recipe(Arc::clone(
                &module.sites,
            ))));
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
    verifier: Option<DefPath>,
    target: hirsel_core_layout::BuildTarget,
    values: &[(DefPath, Arc<crate::comptime::Value>)],
) -> Result<Materialised, InstanceStop> {
    let input = |message: String| InstanceStop::Input {
        definition: key.definition.clone(),
        message,
    };
    let built = match (product, placement) {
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
    let root = built.root();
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
        let module = &built.module;
        let mut hashes = rustc_hash::FxHashMap::default();
        let mut signature = |function: FuncId| {
            let row = module.functions[function.index()].signature;
            *hashes
                .entry(row)
                .or_insert_with(|| normal::signature(module, function))
        };
        let signatures = CodeSignatures {
            own: signature(root),
            slots: built
                .children
                .iter()
                .map(|child| (child.identity.clone(), signature(child.function)))
                .collect(),
            values: value_hashes,
        };
        let mut children = built.children.iter();
        let slots: Vec<Identity> = built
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
                        body.calls
                            .iter()
                            .any(|site| site.callee == hirsel_core_ir::Callee::Direct(root))
                    });
                    let (body_hash, adapter_slots) = if adapter != root && calls_own {
                        let slotted = slotted.get_or_insert_with(|| {
                            let mut module = module.clone();
                            module.functions[root.index()].body = None;
                            module
                        });
                        normal::hash_shared_callable(slotted, adapter)
                    } else {
                        normal::hash_shared_callable(module, adapter)
                    };
                    Adapter {
                        identity: module.identity(function.instance),
                        body: body_hash,
                        slots: adapter_slots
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
    let mut module = built.module;
    let unsupported = hirsel_core_ir::unsupported_reason(&module, root);
    bind_values(&mut module, bindings.as_deref().unwrap_or_default());
    let pass = Arc::new(crate::test_inputs::PassFacts::take(module));
    let mut seen_closures = rustc_hash::FxHashSet::default();
    let mut closures: Vec<Arc<hirsel_core_ir::Closure>> = Vec::new();
    let mut externals: Vec<_> = Vec::with_capacity(built.children.len());
    for Child {
        function,
        identity,
        closures: child_closures,
    } in built.children
    {
        externals.push((function, identity));
        for closure in child_closures {
            if seen_closures.insert(closure.hash) {
                closures.push(closure);
            }
        }
    }
    crate::working_sets::share_retained_closures(&mut closures);
    externals.sort_by_key(|(function, _)| *function);
    Ok(Materialised {
        module: Some(Arc::new(MaterializedModule::recipe(Arc::clone(
            &pass.sites,
        )))),
        pass,
        function: root,
        closures: closures.into(),
        externals: externals.into(),
        body,
        code: BodyCode::new(built.code.bytes),
        slots: slots.into(),
        signatures: Arc::new(signatures),
        adapters: adapters.into(),
        described: described.into(),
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
