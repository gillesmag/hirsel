//! Native-only code variants. The checked instance and function-value identities
//! remain type keyed; a private symbol binds only immutable code words: an
//! immutable callable parameter's, or a callable field's of a record the
//! callee views. A call through a bound word is direct, to its code.
#[path = "callable_variants_inventory.rs"]
mod inventory;
use crate::instances::InstanceSet;
use crate::{ContentHash, DefPath, InstanceStop, NativeStop};
use hirsel_core_ir::{
    Body, Callee, FuncId, Function, Identity, Inst, Loan, Module, Param, PlaceTy, SigId,
};
use hirsel_core_layout::{RecipeRow, TypeRef};
use serde::Serialize;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

#[cfg(any(test, feature = "native-test-fixtures"))]
thread_local! {
    pub static PREPARE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

mod demands;
mod ordered;
#[cfg(test)]
mod ordered_laws;
pub(crate) mod origins;
mod recipes;
pub(crate) use ordered::OrderedUnits;
mod targets;

#[derive(Clone, Copy, Debug)]
struct Target {
    unit: usize,
    function: FuncId,
}
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
struct Known {
    instance: Identity,
    // A generated closure belongs to its checked source product, not to an
    // independently demanded definition. Edits of that product change this key.
    owner: ContentHash,
    /// The code identity of the body: a unit's root's is its instance's, and a
    /// body a unit carries has its own.
    code: ContentHash,
}
/// Known code by (entry parameter, byte offset of the code word in its place).
type Bindings = BTreeMap<(u32, u64), Known>;
#[derive(Serialize)]
struct Variant<'a> {
    base: &'a Identity,
    code: ContentHash,
    bindings: Vec<(&'a (u32, u64), &'a Known)>,
}
/// A code word of a callee's parameter whose known code the callee can use: it
/// calls through it, or passes, stores or copies the place holding it.
#[derive(Clone, Copy)]
struct Demand {
    param: u32,
    offset: u64,
    /// An immutable callable parameter's own word, not a record field's.
    callable: bool,
    /// A record field's word, or a callable the body calls passing a record
    /// whose code word is known, or forwards to a callee where it carries.
    /// Only a generic callee's variants bind a callable that carries none.
    carries: bool,
}

pub(crate) use origins::takes_code;
pub fn prepare<'m>(
    modules: &mut Vec<Cow<'m, Module>>,
    reached: &[Identity],
    materialized: &InstanceSet,
    entry: Roots<'_>,
    limit: usize,
) -> Result<Vec<ContentHash>, NativeStop> {
    prepare_inputs(modules, reached, entry, limit, |instance| {
        let body = materialized.get(instance);
        let product = body.product.as_ref();
        let owner = crate::native::key("hirsel.callable-owner.v1", &product.map(|p| &p.key))?;
        Ok((
            body.function,
            owner,
            product.is_some_and(|p| p.check.template.is_some()),
        ))
    })
}

pub(crate) fn prepare_inputs<'m>(
    modules: &mut Vec<Cow<'m, Module>>,
    reached: &[Identity],
    entry: Roots<'_>,
    limit: usize,
    input: impl FnMut(&Identity) -> Result<(FuncId, ContentHash, bool), NativeStop>,
) -> Result<Vec<ContentHash>, NativeStop> {
    specialize(modules, None, reached, entry, limit, input)
}

fn specialize<'m>(
    modules: &mut Vec<Cow<'m, Module>>,
    frames: Option<&mut ordered::Frames>,
    reached: &[Identity],
    entry: Roots<'_>,
    limit: usize,
    mut input: impl FnMut(&Identity) -> Result<(FuncId, ContentHash, bool), NativeStop>,
) -> Result<Vec<ContentHash>, NativeStop> {
    #[cfg(any(test, feature = "native-test-fixtures"))]
    PREPARE_CALLS.set(PREPARE_CALLS.get() + 1);
    let mut originals = BTreeMap::new();
    let mut bodies = BTreeMap::new();
    let mut eligible = BTreeSet::new();
    let mut owners = Vec::with_capacity(modules.len());
    for (unit, (m, instance)) in modules.iter().zip(reached).enumerate() {
        let (root, owner, generic) = input(instance)?;
        owners.push(owner);
        if generic {
            eligible.insert(instance.clone());
        }
        // A unit's root is its instance; every other body is the unit's own copy,
        // found by its private code identity.
        for (i, f) in m.functions.iter().enumerate() {
            let function = FuncId(i as u32);
            if function == root {
                originals.insert(m.identity(f.instance), Target { unit, function });
            }
            if f.body.is_some() {
                bodies.insert(m.code_identity(function), Target { unit, function });
            }
        }
    }
    let roots = match entry {
        Roots::Entry(entry) => vec![
            *originals
                .iter()
                .find(|(k, _)| &k.definition == entry)
                .unwrap()
                .1,
        ],
        // Every root is a public entry of the unit set: each walks alone, in
        // identity order, so the variants and the originals kept are a
        // function of the set, never of which root a program called.
        Roots::All(roots) => roots.iter().map(|r| originals[r]).collect(),
    };
    // The collector owns modules only during this call. Cow's source lifetime
    // remains independent of that mutable borrow.
    let body_identities = owners.clone();
    collect(
        modules,
        frames,
        originals,
        bodies,
        owners,
        eligible,
        roots,
        reached.len(),
        limit,
    )?;
    Ok(body_identities)
}

/// Where the collector starts: a program's entry, or every root of a unit set
/// that has no single entry (the separately lowered std, `std_release`).
#[derive(Clone, Copy)]
pub enum Roots<'a> {
    Entry(&'a DefPath),
    All(&'a [Identity]),
}

#[allow(clippy::too_many_arguments)]
fn collect<'m>(
    modules: &mut Vec<Cow<'m, Module>>,
    frames: Option<&mut ordered::Frames>,
    originals: BTreeMap<Identity, Target>,
    bodies: BTreeMap<ContentHash, Target>,
    owners: Vec<ContentHash>,
    eligible: BTreeSet<Identity>,
    roots: Vec<Target>,
    semantic_count: usize,
    limit: usize,
) -> Result<(), NativeStop> {
    // Kept separately from the borrowed checked products: no source work and no
    // private row is ever published to a library image.
    let mut c = Work {
        modules,
        frames,
        originals,
        bodies,
        owners,
        eligible,
        variants: BTreeMap::new(),
        optional: 0,
        bound: BTreeMap::new(),
        callables: RefCell::default(),
        recipes: RefCell::default(),
        demands: RefCell::new(BTreeMap::new()),
        computing: RefCell::new(BTreeSet::new()),
        pending: roots
            .into_iter()
            .rev()
            .map(|root| (root, Bindings::new()))
            .collect(),
        live: BTreeSet::new(),
        semantic_count,
        limit,
    };
    while let Some((target, bindings)) = c.pending.pop() {
        if !c.live.insert(c.callable(target.unit, target.function).code) {
            continue;
        }
        c.visit(target, &bindings)?;
    }
    if let Some(path) = hirsel_core_ids::dev_diag::DevDiag::StdInventory.get() {
        c.inventory(std::path::Path::new(&path))?;
    }
    // An original is retained exactly when an unknown call or a function value
    // still reaches it. In particular, known-only sort graphs don't emit both
    // their shared and private copies.
    for unit in 0..c.modules.len() {
        let dead = c.modules[unit]
            .functions
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                (f.body.is_some() && !c.live.contains(&c.callable(unit, FuncId(i as u32)).code))
                    .then_some(i)
            })
            .collect::<Vec<_>>();
        if !dead.is_empty() {
            for i in dead {
                c.modules[unit].to_mut().functions[i].body = None;
                if let Some(frames) = &mut c.frames {
                    frames.retire(unit, FuncId(i as u32));
                }
            }
        }
    }
    Ok(())
}
// Separate lifetimes allow the original Cow modules to outlive collection.
struct Work<'a, 'm> {
    modules: &'a mut Vec<Cow<'m, Module>>,
    frames: Option<&'a mut ordered::Frames>,
    originals: BTreeMap<Identity, Target>,
    /// Every body of every unit, by code identity.
    bodies: BTreeMap<ContentHash, Target>,
    owners: Vec<ContentHash>,
    eligible: BTreeSet<Identity>,
    variants: BTreeMap<ContentHash, Target>,
    /// How many of `variants` only save an indirect call: those spend a limit
    /// of their own, never a generic callee's.
    optional: usize,
    /// What each variant binds, by its code identity, for the inventory.
    bound: BTreeMap<ContentHash, Vec<Known>>,
    /// Resolution of a local function row. Collection appends rows and
    /// redirects calls, so a row's semantic instance and code identity stay fixed.
    callables: targets::Targets,
    pending: Vec<(Target, Bindings)>,
    live: BTreeSet<ContentHash>,
    semantic_count: usize,
    limit: usize,
    recipes: RefCell<recipes::Recipes>,
    /// What each body can use of known code, by its code identity.
    demands: RefCell<BTreeMap<ContentHash, Rc<Vec<Demand>>>>,
    /// The bodies whose demands are being computed, to end a recursive forward.
    computing: RefCell<BTreeSet<ContentHash>>,
}
impl Work<'_, '_> {
    fn body(&self, t: Target) -> Result<Option<Cow<'_, Body>>, NativeStop> {
        if let Some(frames) = &self.frames
            && let Some(body) = frames.read(t.unit, t.function)?
        {
            return Ok(Some(Cow::Owned(body)));
        }
        Ok(self.modules[t.unit].functions[t.function.index()]
            .body
            .as_ref()
            .map(Cow::Borrowed))
    }

    /// The semantic instance of `f` in `unit`.
    fn identity(&self, unit: usize, f: FuncId) -> Identity {
        let m = &self.modules[unit];
        m.identity(m.functions[f.index()].instance)
    }
    fn instance(&self, t: Target) -> Identity {
        self.identity(t.unit, t.function)
    }
    fn known(&self, unit: usize, f: FuncId) -> Option<Known> {
        let callable = self.callable(unit, f);
        let t = callable.body?;
        Some(Known {
            owner: self.owners[t.unit],
            instance: self.identity(unit, f),
            code: callable.code,
        })
    }
    fn recipes(&self, unit: usize) -> Rc<Vec<RecipeRow>> {
        let types = &self.modules[unit].types;
        self.recipes.borrow_mut().of(unit, types)
    }
    fn resolve(
        &self,
        unit: usize,
        bindings: &Bindings,
        origin: Option<origins::Origin>,
    ) -> Option<Known> {
        match origin? {
            origins::Origin::Function(f) => self.known(unit, f),
            origins::Origin::Parameter(p, k) => bindings.get(&(p, k)).cloned(),
        }
    }
    /// A private body of `base` binding `bindings`. A generic callee's callable
    /// bindings spend the instance limit as its instances do (`strict`); any
    /// other binding only saves an indirect call, so at its own limit the call
    /// keeps the shared body.
    fn request(
        &mut self,
        base: Target,
        bindings: Bindings,
        strict: bool,
    ) -> Result<Option<Target>, NativeStop> {
        let instance = self.instance(base);
        let hash = crate::native::key(
            "hirsel.callable-code.v2",
            &Variant {
                base: &instance,
                code: self.callable(base.unit, base.function).code,
                bindings: bindings.iter().collect(),
            },
        )?;
        if let Some(t) = self.variants.get(&hash) {
            return Ok(Some(*t));
        }
        let spent = if strict {
            self.variants.len() - self.optional
        } else {
            self.optional
        };
        if self.semantic_count + spent >= self.limit {
            if !strict {
                return Ok(None);
            }
            return Err(NativeStop::Instances(InstanceStop::Resource {
                limit: self.limit,
                next: instance,
            }));
        }
        self.optional += usize::from(!strict);
        let mut module = self.modules[base.unit].clone().into_owned();
        let mut root = module.functions[base.function.index()].clone();
        if self.frames.is_some() {
            root.body = self.body(base)?.map(Cow::into_owned);
        }
        for f in &mut module.functions {
            f.body = None;
        }
        // The original row still denotes the semantic function value, including
        // references to self. Only direct calls use the additional code row.
        let function = FuncId(module.functions.len() as u32);
        module.functions.push(root);
        module.code_variants.insert(function, hash);
        let target = Target {
            unit: self.modules.len(),
            function,
        };
        if let Some(frames) = &mut self.frames {
            frames.seal(target.unit, &mut module)?;
        }
        self.modules.push(Cow::Owned(module));
        self.owners.push(self.owners[base.unit]);
        self.variants.insert(hash, target);
        self.bound
            .insert(hash, bindings.values().cloned().collect());
        self.pending.push((target, bindings));
        Ok(Some(target))
    }
    fn import(
        &mut self,
        unit: usize,
        target: Target,
        signature: SigId,
    ) -> Result<FuncId, NativeStop> {
        let identity = self.callable(target.unit, target.function).code;
        if let Some(i) = (0..self.modules[unit].functions.len())
            .find(|&i| self.callable(unit, FuncId(i as u32)).code == identity)
        {
            return Ok(FuncId(i as u32));
        }
        // The instance's type rows are imported from its own unit by closure: a
        // row of another unit is numbered otherwise. Imported signatures use the
        // call site's already-closed type table.
        let source = &self.modules[target.unit];
        let instance = source.identity(source.functions[target.function.index()].instance);
        let key = &source.instances[source.functions[target.function.index()].instance.index()];
        let closures: Vec<_> = key
            .arguments
            .iter()
            .enumerate()
            .map(|(arg_idx, &t)| {
                let kind = source.instance_arg_closure_kind(key, arg_idx);
                source.closure_with_kind(t, kind)
            })
            .collect();
        let closures: Vec<_> = closures.iter().collect();
        let m = self.modules[unit].to_mut();
        let row =
            hirsel_core_front::import_instance(m, &instance, &closures).map_err(|message| {
                NativeStop::Emit {
                    definition: instance.definition.clone(),
                    message,
                }
            })?;
        let function = FuncId(m.functions.len() as u32);
        m.functions.push(Function {
            versioned: false,
            cold: false,
            pack_export: false,
            instance: row,
            signature,
            body: None,
        });
        if identity != instance.digest() {
            m.code_variants.insert(function, identity);
        }
        Ok(function)
    }
    fn visit(&mut self, target: Target, bindings: &Bindings) -> Result<(), NativeStop> {
        let unit = target.unit;
        let mut edits = Vec::new();
        let mut dependencies = Vec::new();
        let reopened = {
            let m = &self.modules[unit];
            let function = &m.functions[target.function.index()];
            let body = self.body(target)?.expect("a visited callable has a body");
            let bases: Vec<Option<Target>> = body
                .calls
                .iter()
                .map(|call| match call.callee {
                    Callee::Direct(f) => self.callable(unit, f).original,
                    _ => None,
                })
                .collect();
            let mut needed = !bindings.is_empty();
            if !needed {
                for &base in bases.iter().flatten() {
                    if !self.demands(base)?.is_empty() {
                        needed = true;
                        break;
                    }
                }
            }
            if needed {
                let recipes = self.recipes(unit);
                let mut origins = origins::Origins::new(
                    m,
                    &recipes,
                    &m.signatures[function.signature.index()],
                    &body,
                );
                for (i, call) in body.calls.iter().enumerate() {
                    // A call through known code is direct to that code's body,
                    // which may itself bind what this call passes it.
                    let (to, devirtualized) = match call.callee {
                        Callee::Indirect(v) => {
                            match self.resolve(unit, bindings, origins.value(v)) {
                                Some(k) => (self.bodies[&k.code], true),
                                None => continue,
                            }
                        }
                        Callee::Closure(a) => {
                            match self.resolve(
                                unit,
                                bindings,
                                origins.word(hirsel_core_ir::Arg::Address(a), 0),
                            ) {
                                Some(k) => {
                                    let to = self.bodies[&k.code];
                                    let to_m = &self.modules[to.unit];
                                    let to_sig = &to_m.signatures
                                        [to_m.functions[to.function.index()].signature.index()];
                                    let env_is_token = matches!(
                                        to_sig.params.first(),
                                        Some(hirsel_core_ir::Param::Value(hirsel_core_ir::Ty::Ptr(pt)))
                                            if to_m.pointees.get(pt.index())
                                                == Some(&hirsel_core_ir::Pointee::Token(
                                                    hirsel_core_ir::TokenKind::Env,
                                                ))
                                    );
                                    if !env_is_token {
                                        continue;
                                    }
                                    (to, true)
                                }
                                None => continue,
                            }
                        }
                        Callee::Direct(_) => match bases[i] {
                            Some(b) => (b, false),
                            None => continue,
                        },
                        Callee::Runtime(..) | Callee::PackExport(..) => continue,
                    };
                    let eligible = !devirtualized && self.eligible.contains(&self.instance(to));
                    let args = call.args.get(&body.pools.args).unwrap();
                    let is_closure = matches!(call.callee, Callee::Closure(_));
                    let dest = usize::from(m.signatures[call.signature.index()].dest.is_some());
                    let mut passed = Bindings::new();
                    let mut strict = false;
                    for d in self.demands(to)?.iter() {
                        if !eligible && !d.carries {
                            continue;
                        }
                        let arg_index = if is_closure {
                            let p = d.param as usize;
                            if p == dest {
                                continue;
                            } else if p > dest {
                                p - 1
                            } else {
                                p
                            }
                        } else {
                            d.param as usize
                        };
                        let Some(&arg) = args.get(arg_index) else {
                            continue;
                        };
                        if let Some(k) = self.resolve(unit, bindings, origins.word(arg, d.offset)) {
                            strict |= eligible && d.callable;
                            passed.insert((d.param, d.offset), k);
                        }
                    }
                    if devirtualized || !passed.is_empty() {
                        edits.push((i, to, (!passed.is_empty()).then_some((passed, strict))));
                    }
                }
            }
            if edits.is_empty() {
                dependencies = body_dependencies(&body);
                None
            } else {
                self.frames.is_some().then(|| body.into_owned())
            }
        };
        let changed = !edits.is_empty();
        if let Some(body) = reopened
            && let Some(frames) = &mut self.frames
        {
            frames.retire(unit, target.function);
            self.modules[unit].to_mut().functions[target.function.index()].body = Some(body);
        }
        for (i, base, passed) in edits {
            let to = match passed {
                Some((p, strict)) => self.request(base, p, strict)?.unwrap_or(base),
                None => base,
            };
            let sig = self.modules[unit].functions[target.function.index()]
                .body
                .as_ref()
                .unwrap()
                .calls[i]
                .signature;
            let f = self.import(unit, to, sig)?;
            let sig_row = self.modules[unit].signatures[sig.index()].clone();
            let body = self.modules[unit].to_mut().functions[target.function.index()]
                .body
                .as_mut()
                .unwrap();
            if let Callee::Closure(_) = body.calls[i].callee {
                let Param::Value(env_ty) = sig_row.params[0] else {
                    unreachable!("closure signature takes env pointer first");
                };
                let dest = usize::from(sig_row.dest.is_some());
                let pos = body
                    .insts
                    .iter()
                    .position(|inst| {
                        matches!(inst, Inst::Call { call } if *call == hirsel_core_ir::CallId(i as u32))
                    })
                    .unwrap();
                let v_env = hirsel_core_ir::ValueId(body.values.len() as u32);
                body.values.push(env_ty);
                let anchor = body.inst_anchors[pos];
                body.insts.insert(
                    pos,
                    Inst::Const {
                        result: v_env,
                        bits: 0,
                    },
                );
                body.inst_anchors.insert(pos, anchor);
                for block in &mut body.blocks {
                    let start = block.insts.start as usize;
                    let end = start + block.insts.len as usize;
                    if start <= pos && pos < end {
                        block.insts.len += 1;
                    } else if start > pos {
                        block.insts.start += 1;
                    }
                }
                let mut new_args = body.calls[i].args.get(&body.pools.args).unwrap().to_vec();
                new_args.insert(dest, hirsel_core_ir::Arg::Value(v_env));
                body.calls[i].args =
                    hirsel_core_ir::PoolRange::push(&mut body.pools.args, new_args);
            }
            body.calls[i].callee = Callee::Direct(f);
        }
        let m = &self.modules[unit];
        if changed {
            let body = m.functions[target.function.index()].body.as_ref().unwrap();
            dependencies = body_dependencies(body);
        }
        dependencies.extend(
            m.types
                .iter()
                .filter_map(|s| s.finalizer.map(|f| FuncId(f.0))),
        );
        if changed && let Some(frames) = &mut self.frames {
            let body = self.modules[unit].to_mut().functions[target.function.index()]
                .body
                .as_mut()
                .unwrap();
            frames.revise(unit, target.function, body)?;
        }
        for f in dependencies {
            let callable = self.callable(unit, f);
            // A callee in a separately lowered std is not a unit here.
            if let Some(target) = callable
                .body
                .or(callable.original.filter(|_| !callable.is_variant))
            {
                self.pending.push((target, Bindings::new()));
            }
        }
        Ok(())
    }
}

fn body_dependencies(body: &Body) -> Vec<FuncId> {
    body.calls
        .iter()
        .filter_map(|call| match call.callee {
            Callee::Direct(f) => Some(f),
            _ => None,
        })
        .chain(body.insts.iter().filter_map(|inst| match inst {
            Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                Some(*function)
            }
            _ => None,
        }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_ir::text;

    fn graph() -> Module {
        text::parse(
            r#"core v1
sig g0 = () -> (u64)
sig g1 = (ptr(fn g2), u64) -> (u64)
sig g2 = (ptr(token env), u64) -> (u64)
type t0 = own "u64" value u64 { 0: u64 }
inst n0 = app@1/main/root [] []
inst n1 = lib@1/main/forward [t0] []
inst n2 = lib@1/main/recurse [t0] []
inst n3 = app@1/main/callback [] []
fn f0 = n0 g0 {
b0:
 v0: ptr(fn g2) = fnref f3
 v1: u64 = const 3
 v2: u64 = call f1 g1 (v0, v1)
 return v2
}
fn f1 = n1 g1 {
 callable v0
b0(v0: ptr(fn g2), v1: u64):
 v2: u64 = call f2 g1 (v0, v1)
 return v2
}
fn f2 = n2 g1 {
 callable v0
b0(v0: ptr(fn g2), v1: u64):
 v2: u64 = const 0
 v3: bool = eq v1, v2
 branch v3, b1, b2
b1:
 v4: ptr(token env) = const 0x0
 v5: u64 = const 41
 v6: u64 = call v0 g2 (v4, v5)
 return v6
b2:
 v7: u64 = const 1
 v8: u64 = sub v1, v7
 v9: u64 = call f1 g1 (v0, v8)
 return v9
}
fn f3 = n3 g2 {
b0(v0: ptr(token env), v1: u64):
 v2: u64 = const 1
 v3: u64 = add v1, v2
 return v3
}
"#,
        )
        .unwrap()
    }
    fn run(m: &Module, limit: usize, sealed: bool) -> Result<Vec<Cow<'_, Module>>, NativeStop> {
        let mut frames = sealed.then(|| ordered::Frames::new(tempfile::tempfile().unwrap()));
        let mut units = if let Some(frames) = &mut frames {
            let mut module = m.clone();
            frames.seal(0, &mut module)?;
            vec![Cow::Owned(module)]
        } else {
            vec![Cow::Borrowed(m)]
        };
        let target = |i: usize| Target {
            unit: 0,
            function: FuncId(i as u32),
        };
        let originals = m
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| (m.identity(f.instance), target(i)))
            .collect();
        let bodies = (0..m.functions.len())
            .filter(|&i| m.functions[i].body.is_some())
            .map(|i| (m.code_identity(FuncId(i as u32)), target(i)))
            .collect();
        let eligible = [1, 2]
            .map(|i| m.identity(hirsel_core_ir::InstanceId(i)))
            .into_iter()
            .collect();
        collect(
            &mut units,
            frames.as_mut(),
            originals,
            bodies,
            vec![ContentHash::default()],
            eligible,
            vec![Target {
                unit: 0,
                function: FuncId(0),
            }],
            4,
            limit,
        )?;
        if let Some(frames) = frames {
            for (unit, module) in units.iter_mut().enumerate() {
                frames.restore(unit, module.to_mut())?;
            }
        }
        Ok(units)
    }
    #[test]
    fn private_forwarding_reuses_recursive_variants_without_changing_semantic_keys() {
        let m = graph();
        assert_eq!(text::parse(&text::print(&m)).unwrap(), m);
        let units = run(&m, 6, true).unwrap();
        let materialized = run(&m, 6, false).unwrap();
        assert_eq!(units, materialized);
        assert_eq!(
            units.len(),
            3,
            "two private recursive bodies, not an unbounded family"
        );
        assert!(units[0].functions[1].body.is_none());
        assert!(units[0].functions[2].body.is_none());
        for u in &units {
            assert_eq!(u.instances, m.instances);
            assert_eq!(text::parse(&text::print(u)).unwrap(), **u);
        }
        let private_calls = units
            .iter()
            .skip(1)
            .flat_map(|m| m.functions.iter().filter_map(|f| f.body.as_ref()))
            .flat_map(|b| &b.calls)
            .collect::<Vec<_>>();
        assert!(
            private_calls
                .iter()
                .all(|c| matches!(c.callee, Callee::Direct(_)))
        );
        let forward = m.identity(hirsel_core_ir::InstanceId(1)).digest();
        assert_ne!(units[1].code_identity(FuncId(4)), forward);
        // The original row continues to denote the unspecialised function value.
        assert_eq!(units[1].code_identity(FuncId(1)), forward);
    }
    #[test]
    fn private_growth_spends_the_existing_instance_limit() {
        let m = graph();
        for sealed in [false, true] {
            assert!(matches!(
                run(&m, 5, sealed),
                Err(NativeStop::Instances(InstanceStop::Resource {
                    limit: 5,
                    ..
                }))
            ));
        }
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;
    use crate::{Driver, Meter};
    #[test]
    fn scoped_source_forwarding_binds_code_without_binding_capture_values() {
        let dir = tempfile::tempdir().unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                crate::tests::request(
                    r#"
fn apply[T: plain](x: T, f: scoped fn(T) -> T) -> T { f(x) }
fn forward[T: plain](x: T, f: scoped fn(T) -> T) -> T { apply(x, f) }
fn root() -> u64 { let delta:u64=1; forward(41u64, fn(x:u64)->u64 {x+delta}) }
"#,
                    dir.path(),
                ),
                &mut Meter::new(false),
            )
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        let entry = DefPath::from_full("app@1/main/root").unwrap();
        let reached = product.reachable(&entry, 64).unwrap();
        let keys = reached.require().unwrap();
        let mut modules = keys
            .iter()
            .map(|k| Cow::Borrowed(reached.materialized.get(k).ir().unwrap()))
            .collect();
        prepare(
            &mut modules,
            keys,
            &reached.materialized,
            Roots::Entry(&entry),
            64,
        )
        .unwrap();
        assert_eq!(
            modules.len(),
            keys.len() + 2,
            "{}",
            modules
                .iter()
                .map(|m| hirsel_core_ir::text::print(m))
                .collect::<String>()
        );
    }
    #[test]
    fn known_source_callables_get_private_bodies_unknown_parameters_keep_the_shared_body() {
        let dir = tempfile::tempdir().unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                crate::tests::request(
                    r#"
fn apply[T: plain](x: T, f: fn(T) -> T) -> T { f(x) }
fn forward[T: plain](x: T, f: fn(T) -> T) -> T { apply(x, f) }
fn inc(x: u64) -> u64 { x + 1 }
fn root() -> u64 { forward(41u64, inc) }
fn unknown(f: fn(u64) -> u64) -> u64 { forward(41u64, f) }
"#,
                    dir.path(),
                ),
                &mut Meter::new(false),
            )
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        for (entry, expected) in [("root", 2), ("unknown", 0)] {
            let entry = DefPath::from_full(&format!("app@1/main/{entry}")).unwrap();
            let reached = product.reachable(&entry, 64).unwrap();
            let keys = reached.require().unwrap();
            let mut modules: Vec<_> = keys
                .iter()
                .map(|k| Cow::Borrowed(reached.materialized.get(k).ir().unwrap()))
                .collect();
            // Bodies a unit carries already have their own code identity; only the
            // collector's variants are new.
            let carried: BTreeSet<_> = modules
                .iter()
                .flat_map(|m| m.code_variants.values().copied())
                .collect();
            prepare(
                &mut modules,
                keys,
                &reached.materialized,
                Roots::Entry(&entry),
                64,
            )
            .unwrap();
            assert_eq!(
                modules
                    .iter()
                    .flat_map(|m| m
                        .functions
                        .iter()
                        .enumerate()
                        .filter(|(_, f)| f.body.is_some())
                        .filter_map(|(i, _)| m.code_variants.get(&FuncId(i as u32)))
                        .filter(|code| !carried.contains(code)))
                    .count(),
                expected
            );
            assert_eq!(keys.len(), reached.instances.as_ref().unwrap().len());
        }
    }

    /// The callee of each non-runtime call in each live body of `name` that
    /// `entry` reaches: the definition of a direct callee, None if indirect.
    fn reached_calls(source: &str, entry: &str, name: &str) -> Vec<Vec<Option<String>>> {
        let dir = tempfile::tempdir().unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                crate::tests::request(source, dir.path()),
                &mut Meter::new(false),
            )
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        let entry = DefPath::from_full(&format!("app@1/main/{entry}")).unwrap();
        let reached = product.reachable(&entry, 64).unwrap();
        let keys = reached.require().unwrap();
        let mut modules: Vec<_> = keys
            .iter()
            .map(|k| Cow::Borrowed(reached.materialized.get(k).ir().unwrap()))
            .collect();
        prepare(
            &mut modules,
            keys,
            &reached.materialized,
            Roots::Entry(&entry),
            64,
        )
        .unwrap();
        let name = format!("app@1/main/{name}");
        let mut bodies = vec![];
        for m in &modules {
            for f in &m.functions {
                let Some(body) = &f.body else { continue };
                if m.identity(f.instance).definition.to_string() != name {
                    continue;
                }
                bodies.push(
                    body.calls
                        .iter()
                        .filter_map(|c| match c.callee {
                            Callee::Direct(g) => Some(Some(
                                m.identity(m.functions[g.index()].instance)
                                    .definition
                                    .to_string(),
                            )),
                            Callee::Indirect(_) | Callee::Closure(_) | Callee::PackExport(_) => {
                                Some(None)
                            }
                            Callee::Runtime(..) => None,
                        })
                        .collect(),
                );
            }
        }
        bodies
    }
    #[test]
    fn record_carried_code_is_direct_only_where_every_write_agrees() {
        // `second` is the record's second callable field, at a nonzero
        // offset; `forward` passes the viewed record on. Closures are numbered
        // in each body's lowering order: `first` is $closure0, `second` is
        // $closure1.
        let source = r#"
scoped type Pair {
    first: scoped fn(u64) -> u64,
    second: scoped fn(u64) -> u64,
    flag: bool
}
fn call_second(p: Pair, x: u64) -> u64 { p.second(x) }
fn forward(p: Pair, x: u64) -> u64 { call_second(p, x) }
fn known() -> u64 {
    let a: u64 = 1
    let b: u64 = 2
    let p = Pair(first: scoped fn(x: u64) -> u64 { x + a }, second: scoped fn(x: u64) -> u64 { x * b }, flag: true)
    forward(p, 20u64)
}
fn unknown(p: Pair) -> u64 { forward(p, 20u64) }
fn swap(mut p: Pair) { p.second = p.first }
fn lent() -> u64 {
    let a: u64 = 1
    let b: u64 = 2
    let mut p = Pair(first: scoped fn(x: u64) -> u64 { x + a }, second: scoped fn(x: u64) -> u64 { x * b }, flag: true)
    swap(mut p)
    forward(p, 20u64)
}
fn reassigned() -> u64 {
    let a: u64 = 1
    let b: u64 = 2
    let mut p = Pair(first: scoped fn(x: u64) -> u64 { x + a }, second: scoped fn(x: u64) -> u64 { x * b }, flag: true)
    p.second = fn(x: u64) -> u64 { x + 1 }
    forward(p, 20u64)
}
"#;
        let direct = |to: &str| Some(format!("app@1/main/{to}"));
        let known = reached_calls(source, "known", "call_second");
        assert!(!known.is_empty());
        assert!(
            known
                .iter()
                .all(|calls| calls == &[direct("known$closure1")]),
            "{known:?}"
        );
        assert_eq!(
            reached_calls(source, "unknown", "call_second"),
            [vec![None]],
            "no caller knows the code"
        );
        // After the mutable loan or the field write, `second` holds other
        // code; the constructor's `second` is the wrong target.
        for entry in ["lent", "reassigned"] {
            let calls = reached_calls(source, entry, "call_second");
            assert!(!calls.is_empty());
            assert!(
                calls
                    .iter()
                    .flatten()
                    .all(|c| c != &direct(&format!("{entry}$closure1"))),
                "{entry}: {calls:?}"
            );
        }
    }
}
