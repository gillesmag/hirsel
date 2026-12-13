use hirsel_core_front::GenericTemplate;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::{Closure, FuncId, Identity, Module, TypeId};
use hirsel_core_layout::BuildTarget as Target;
use rustc_hash::FxHashMap as HashMap;
use std::collections::BTreeSet;
use std::sync::Arc;

mod join;
pub use join::{Join, PreparedUnit, Unit, join, join_units, link_symbol};

#[derive(Clone, Copy)]
pub struct Published<'a> {
    pub module: &'a Module,
    pub function: FuncId,
    pub template: Option<&'a GenericTemplate>,
}

pub struct RetainedUnit {
    pub module: Module,
    pub children: Vec<Child>,
    pub code: hirsel_core_ir::normal::EncodedBody,
    pub selected_target: bool,
}

impl RetainedUnit {
    /// Retention numbers the root first, regardless of its published row.
    pub const fn root(&self) -> FuncId {
        FuncId(0)
    }
}

#[derive(Clone, Debug)]
pub struct Child {
    pub function: FuncId,
    pub identity: Identity,
    pub closures: Vec<Arc<Closure>>,
}

#[derive(Default)]
pub struct Resolver {
    closures: HashMap<ContentHash, Arc<Closure>>,
}
impl Resolver {
    pub fn add(&mut self, children: &[Child]) {
        self.add_closures(children.iter().flat_map(|c| &c.closures));
    }
    /// Closures read from disk must have their hashes verified with [`Closure::new`] before insertion.
    pub fn add_closures<'a>(&mut self, closures: impl IntoIterator<Item = &'a Arc<Closure>>) {
        for closure in closures {
            self.intern(closure);
        }
    }
    pub fn intern(&mut self, closure: &Arc<Closure>) -> &Arc<Closure> {
        self.closures
            .entry(closure.hash)
            .or_insert_with(|| Arc::clone(closure))
    }
    pub fn get(&self, hash: ContentHash) -> Option<&Arc<Closure>> {
        self.closures.get(&hash)
    }
    pub fn arguments(&self, identity: &Identity) -> Result<Vec<&Closure>, ContentHash> {
        identity
            .closures
            .iter()
            .map(|h| self.closures.get(h).map(|c| &**c).ok_or(*h))
            .collect()
    }
}

/// Weak linkage by code identity keeps one definition per body so function values
/// compare equal across units.
pub fn materialize(
    own: &Published,
    identity: &Identity,
    arguments: &[&Closure],
    target: impl Into<Target>,
) -> Result<RetainedUnit, String> {
    let Some(template) = own.template else {
        if !identity.closures.is_empty() || !identity.dictionaries.is_empty() {
            return Err("a non-generic body has no type or dictionary arguments".into());
        }
        return Ok(retain_checked(own.module, own.function, target.into()));
    };
    let (module, function) =
        hirsel_core_front::materialize(own.module, own.function, template, identity, arguments)?;
    Ok(retain_checked(&module, function, target.into()))
}

pub fn materialize_glue(
    identity: &Identity,
    arguments: &[&Closure],
    target: impl Into<Target>,
) -> Result<RetainedUnit, String> {
    let (module, function) = hirsel_core_front::materialize_glue(identity, arguments)?;
    Ok(retain_checked(&module, function, target.into()))
}

pub fn retain_checked(module: &Module, function: FuncId, target: Target) -> RetainedUnit {
    let module = hirsel_core_ir::select_target(module, target);
    let selected_target = matches!(module, std::borrow::Cow::Owned(_));
    let (code, module) = hirsel_core_ir::normal::retain(&module, function);
    let children = children_for_slots(&module, &code.slots);
    RetainedUnit {
        children,
        code,
        module,
        selected_target,
    }
}

pub fn children(module: &Module, root: FuncId) -> Vec<Child> {
    let reach = hirsel_core_ir::normal::RetainedReach::visit(module, root, |_, _, _| {});
    children_for_functions(module, reach.external_functions())
}

pub fn children_for_slots(module: &Module, slots: &[hirsel_core_ir::normal::Slot]) -> Vec<Child> {
    children_for_functions(
        module,
        slots.iter().filter_map(|slot| match *slot {
            hirsel_core_ir::normal::Slot::External(f) => Some(f),
            hirsel_core_ir::normal::Slot::Builtin(_) => None,
        }),
    )
}

pub fn children_for_functions(
    module: &Module,
    functions: impl Iterator<Item = FuncId>,
) -> Vec<Child> {
    let mut memo: HashMap<(TypeId, hirsel_core_ir::ClosureKind), Arc<Closure>> = HashMap::default();
    functions
        .map(|f| {
            let instance = module.functions[f.index()].instance;
            let key = &module.instances[instance.index()];
            let closures: Vec<_> = key
                .arguments
                .iter()
                .enumerate()
                .map(|(arg_idx, &t)| {
                    let kind = module.instance_arg_closure_kind(key, arg_idx);
                    Arc::clone(
                        memo.entry((t, kind))
                            .or_insert_with(|| Arc::new(module.closure_with_kind(t, kind))),
                    )
                })
                .collect();
            Child {
                function: f,
                identity: Identity {
                    definition: key.definition.clone(),
                    dictionaries: key.dictionaries.clone(),
                    closures: closures.iter().map(|c| c.hash).collect(),
                },
                closures,
            }
        })
        .collect()
}

pub fn external_functions(module: &Module, root: FuncId) -> BTreeSet<FuncId> {
    hirsel_core_ir::normal::FastReach::visit(module, root, |_, _, _| {})
        .external_functions()
        .collect()
}
