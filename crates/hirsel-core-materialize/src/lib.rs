//! One instance's module from its identity and its arguments' closures.
//!
//! An instance is named by its [`Identity`]: its definition, its dictionaries and the
//! closure hash of each type argument. [`materialize`] builds the instance of a
//! published generic body from that identity and the closures alone, and
//! [`materialize_glue`] builds a glue operation's instance, which has no published
//! definition. No shape is read from the module of the instance's caller, and none
//! is found by its name alone. [`children`] names the instances a module calls, each
//! with its arguments' closures, and a [`Resolver`] holds every closure a walk has
//! seen, so a child's arguments are found by hash.

use hirsel_core_front::GenericTemplate;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::{Closure, FuncId, Identity, Module, TypeId};
use hirsel_core_layout::BuildTarget as Target;
use rustc_hash::FxHashMap as HashMap;
use std::collections::BTreeSet;
use std::sync::Arc;

mod join;
pub use join::{Join, PreparedUnit, Unit, join, join_units, link_symbol};

/// A published definition's body: its module, its function row and, for a generic
/// body, the template its instances substitute.
#[derive(Clone, Copy)]
pub struct Published<'a> {
    pub module: &'a Module,
    pub function: FuncId,
    pub template: Option<&'a GenericTemplate>,
}

/// An instance's retained module, its canonical code and the instances it calls.
pub struct RetainedUnit {
    pub module: Module,
    pub children: Vec<Child>,
    pub code: hirsel_core_ir::normal::EncodedBody,
    /// Whether retention specialized any part of the module for this target.
    pub selected_target: bool,
}

impl RetainedUnit {
    /// Retention numbers the root first, regardless of its published row.
    pub const fn root(&self) -> FuncId {
        FuncId(0)
    }
}

/// An instance a body calls, with its arguments' closures in parameter order.
#[derive(Clone, Debug)]
pub struct Child {
    /// The calling module's signature-only row for this instance.
    pub function: FuncId,
    pub identity: Identity,
    pub closures: Vec<Arc<Closure>>,
}

/// Every closure a walk has seen, by hash.
#[derive(Default)]
pub struct Resolver {
    closures: HashMap<ContentHash, Arc<Closure>>,
}
impl Resolver {
    pub fn add(&mut self, children: &[Child]) {
        self.add_closures(children.iter().flat_map(|c| &c.closures));
    }
    /// Add closures by their hashes. A closure read from disk is added only
    /// after its hash is checked against its rows ([`Closure::new`]).
    pub fn add_closures<'a>(&mut self, closures: impl IntoIterator<Item = &'a Arc<Closure>>) {
        for closure in closures {
            self.intern(closure);
        }
    }
    /// The walk's shared copy of a type closure, including for instance records.
    pub fn intern(&mut self, closure: &Arc<Closure>) -> &Arc<Closure> {
        self.closures
            .entry(closure.hash)
            .or_insert_with(|| Arc::clone(closure))
    }
    /// The walk's shared copy of a closure already in this resolver, if any.
    pub fn get(&self, hash: ContentHash) -> Option<&Arc<Closure>> {
        self.closures.get(&hash)
    }
    /// The closures of `identity`'s arguments, or the first hash no closure has.
    pub fn arguments(&self, identity: &Identity) -> Result<Vec<&Closure>, ContentHash> {
        identity
            .closures
            .iter()
            .map(|h| self.closures.get(h).map(|c| &**c).ok_or(*h))
            .collect()
    }
}

/// The instance `identity` of the published body `own`, whose arguments' closures are
/// `arguments`. Non-generic bodies go straight to retention without substitution.
///
/// Every body a unit carries is named by its code identity, which decides its code,
/// and every unit that carries it defines it weak, so the linker keeps one and a
/// function value made in one unit is the same word in every other.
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

/// The instance `identity` of a glue operation ([`hirsel_core_front::is_glue`]).
pub fn materialize_glue(
    identity: &Identity,
    arguments: &[&Closure],
    target: impl Into<Target>,
) -> Result<RetainedUnit, String> {
    let (module, function) = hirsel_core_front::materialize_glue(identity, arguments)?;
    Ok(retain_checked(&module, function, target.into()))
}

/// The retained code of `function` for `target` (PROG-10).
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

/// The instances `module`'s function `root` reaches outside the module: the
/// signature-only rows its calls, function references and layouts' finalizers reach.
/// Closures are taken once per row of the module.
pub fn children(module: &Module, root: FuncId) -> Vec<Child> {
    let reach = hirsel_core_ir::normal::RetainedReach::visit(module, root, |_, _, _| {});
    children_for_functions(module, reach.external_functions())
}

/// External instances of an already retained module, using its remapped slots.
pub fn children_for_slots(module: &Module, slots: &[hirsel_core_ir::normal::Slot]) -> Vec<Child> {
    children_for_functions(
        module,
        slots.iter().filter_map(|slot| match *slot {
            hirsel_core_ir::normal::Slot::External(f) => Some(f),
            hirsel_core_ir::normal::Slot::Builtin(_) => None,
        }),
    )
}

/// Resolve the normal form's live external functions in the producer module.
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

/// Retained external functions, also used to continue reach diagnostics when
/// materialization stopped before the complete instance graph was built.
pub fn external_functions(module: &Module, root: FuncId) -> BTreeSet<FuncId> {
    hirsel_core_ir::normal::FastReach::visit(module, root, |_, _, _| {})
        .external_functions()
        .collect()
}
