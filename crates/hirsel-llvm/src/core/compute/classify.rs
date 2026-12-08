//! W2: the form each function of a closed compute module gets, a pure function of
//! the module and [`Options`].
//!
//! A D function is an ordinary Wasm function; an F function runs in an explicit
//! frame. D is downward closed: no D function calls an F function, so an F
//! function is one on a call cycle, one that reaches a cycle or a hook drop, one
//! whose indirect class is a frame class, or one over a weight cap.

use hirsel_core_ir::{
    AllocKind, Body, Callee, FuncId, Inst, Module, Param, SigId, Signature, Ty, frame_slot_bytes,
};
use hirsel_core_layout::{FieldTy, PhysicalLayout, RecipeRow, Repr, Scalar, TypeRef, columns};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

/// A Wasm value type of a lowered D signature.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Val {
    I32,
    I64,
    F32,
    F64,
    V128,
}

/// The Wasm function type of a lowered D signature (W3.1, W3.2, W3.5).
#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct WasmType {
    pub params: Vec<Val>,
    pub result: Option<Val>,
}

impl WasmType {
    /// The type of every F step function, `(i64) -> ()` (W4.2).
    pub fn step() -> Self {
        Self {
            params: vec![Val::I64],
            result: None,
        }
    }
}

impl fmt::Display for WasmType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = |v: &Val| match v {
            Val::I32 => "i32",
            Val::I64 => "i64",
            Val::F32 => "f32",
            Val::F64 => "f64",
            Val::V128 => "v128",
        };
        let params: Vec<_> = self.params.iter().map(name).collect();
        write!(f, "({})->", params.join(","))?;
        match &self.result {
            Some(v) => write!(f, "{}", name(v)),
            None => write!(f, "()"),
        }
    }
}

fn values(ty: Ty, out: &mut Vec<Val>) {
    match ty {
        Ty::Ptr(_) => out.push(Val::I32),
        Ty::Scalar(Scalar::F32) => out.push(Val::F32),
        Ty::Scalar(Scalar::F64) => out.push(Val::F64),
        Ty::Scalar(Scalar::I64 | Scalar::U64) => out.push(Val::I64),
        Ty::Scalar(_) => out.push(Val::I32),
        Ty::Vector(v) => {
            out.push(Val::V128);
            if v.size() > 16 {
                out.push(Val::V128);
            }
        }
    }
}

/// The Wasm type of `sig` in D form: a `dest` pointer first, the parameters, a
/// pointer for each result after the first and for the second half of a 256-bit
/// first result, then the site word when `site`.
pub fn lower(sig: &Signature, site: bool) -> WasmType {
    let mut params = Vec::new();
    if sig.dest.is_some() {
        params.push(Val::I32);
    }
    for p in &sig.params {
        match *p {
            Param::Value(t) => values(t, &mut params),
            Param::Address { .. } => params.push(Val::I32),
        }
    }
    params.extend(std::iter::repeat_n(Val::I32, out_slots(sig)));
    let result = sig.results.first().map(|&t| {
        let mut v = Vec::new();
        values(t, &mut v);
        v[0]
    });
    if site {
        params.push(Val::I64);
    }
    WasmType { params, result }
}

/// The result slots a caller passes for `sig` (W3.2): one per result after the
/// first, and one for the second half of a 256-bit first result.
pub fn out_slots(sig: &Signature) -> usize {
    let wide = matches!(sig.results.first(), Some(Ty::Vector(v)) if v.size() > 16);
    sig.results.len().saturating_sub(1) + usize::from(wide)
}

/// W2.3's caps and the per-activation base of `depth`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Constants {
    pub slot_cap: u64,
    pub depth_base: u64,
    pub depth_cap: u64,
}

impl Constants {
    /// W2.3 as written.
    pub const SPEC: Self = Self {
        slot_cap: 16 << 10,
        depth_base: 64,
        depth_cap: 64 << 10,
    };
    /// W2.3 with G0's measured activation base (S2.1, 672 bytes) and a quarter of
    /// its provisional engine stack budget (88 KiB).
    pub const G0: Self = Self {
        slot_cap: 16 << 10,
        depth_base: 672,
        depth_cap: 22 << 10,
    };
}

/// The hooks a hook drop can enter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hooks {
    /// Finalizers and clone hooks, as W2.1 starts.
    FinalizerAndClone,
    /// Finalizers only: the hooks the drop worklist enters.
    Finalizer,
}

/// Where the site word of W3.5 goes on an indirect call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SiteWord {
    /// Every address-taken function and every indirect site takes it, so one
    /// code pointer type serves callees that inherit their site and ones that do not.
    Indirect,
    /// No indirect site passes one.
    None,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Options {
    pub constants: Constants,
    pub hooks: Hooks,
    pub site_word: SiteWord,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Form {
    D,
    F,
}

/// What makes a function F on its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Cause {
    Cycle,
    HookDrop,
    Reserved,
    SlotCap,
    DepthCap,
    PackExport,
}

/// Why a function is F.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Reason {
    Own(Cause),
    /// A direct callee, `via`, is F; `root` is F by `cause`.
    Reaches {
        cause: Cause,
        root: FuncId,
        via: FuncId,
    },
    /// An indirect site's class is a frame class because its member `member` is F.
    Poisoned {
        class: WasmType,
        member: FuncId,
        cause: Cause,
        root: FuncId,
    },
}

impl Reason {
    pub fn cause(&self) -> Cause {
        match *self {
            Reason::Own(c) => c,
            Reason::Reaches { cause, .. } | Reason::Poisoned { cause, .. } => cause,
        }
    }
}

/// The functions whose code pointers have one Wasm type.
#[derive(Clone, Debug, Default)]
pub struct Class {
    pub members: Vec<FuncId>,
    /// Indirect call sites of this type.
    pub sites: usize,
    /// A frame class: the step type, or a class with an F member (the first found).
    pub frame: Option<Frame>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Frame {
    Reserved,
    Member(FuncId),
}

#[derive(Clone, Debug)]
pub struct Classification {
    pub options: Options,
    /// By function; `None` for one without a body.
    pub form: Vec<Option<Form>>,
    pub reason: BTreeMap<FuncId, Reason>,
    pub classes: BTreeMap<WasmType, Class>,
    /// W2.3's `slots` and `depth`, for functions not F by cycle, hook or class.
    pub slots: BTreeMap<FuncId, u64>,
    pub depth: BTreeMap<FuncId, u64>,
    /// The functions whose code pointer is taken.
    pub taken: BTreeSet<FuncId>,
    /// The `Drop` and `Release` instructions, by function and instruction
    /// index, whose type can reach a hook: frame transfers (W6.2).
    pub hook_drops: BTreeSet<(FuncId, usize)>,
    /// The hooks each `Drop`, `Release` or environment `Alloc` can enter, by
    /// function and instruction index: what lowering one makes reachable.
    pub drop_hooks: BTreeMap<(FuncId, usize), BTreeSet<FuncId>>,
    /// Every hook a hook drop can enter: each needs a step entry.
    pub hooks: BTreeSet<FuncId>,
}

impl Classification {
    /// The Wasm type of an indirect call site of signature `sig`.
    pub fn site_type(&self, module: &Module, sig: SigId) -> WasmType {
        lower(
            &module.signatures[sig.index()],
            self.options.site_word == SiteWord::Indirect,
        )
    }

    /// Whether an indirect call of signature `sig` is a D call.
    pub fn direct_site(&self, module: &Module, sig: SigId) -> bool {
        let ty = self.site_type(module, sig);
        ty != WasmType::step() && self.classes.get(&ty).is_none_or(|c| c.frame.is_none())
    }

    pub fn form(&self, f: FuncId) -> Option<Form> {
        self.form.get(f.index()).copied().flatten()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Target {
    Func(FuncId),
    Class(usize),
}

/// The finalizer and clone hooks a drop of a type can enter, through its drop
/// recipe's fields as the drop worklist walks them, and whether it holds an
/// `own fn`, which can hold any environment of the module.
struct HookWalk<'m> {
    module: &'m Module,
    recipes: &'m [RecipeRow],
    hooks: Hooks,
    memo: BTreeMap<TypeRef, (BTreeSet<FuncId>, bool)>,
}

impl HookWalk<'_> {
    fn walk(&mut self, root: TypeRef) -> (BTreeSet<FuncId>, bool) {
        if let Some(found) = self.memo.get(&root) {
            return found.clone();
        }
        let (mut hooks, mut own_fn) = (BTreeSet::new(), false);
        let mut seen = BTreeSet::new();
        let mut types = vec![root];
        while let Some(t) = types.pop() {
            let row = &self.module.types[t.index()];
            let recipe = &self.recipes[t.index()];
            if !(row.repr == Repr::Resource || recipe.drop.is_some()) || !seen.insert(t) {
                continue;
            }
            hooks.extend(row.finalizer.map(|h| FuncId(h.0)));
            if self.hooks == Hooks::FinalizerAndClone {
                hooks.extend(row.clone.map(|h| FuncId(h.0)));
            }
            let mut fields: Vec<&FieldTy> = recipe
                .drop
                .iter()
                .flat_map(|d| d.fields.iter().flatten().map(|f| &f.ty))
                .collect();
            while let Some(field) = fields.pop() {
                match field {
                    FieldTy::Inline(t) | FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) => {
                        types.push(*t)
                    }
                    FieldTy::Seq(e) | FieldTy::Array(e, _) => fields.push(e),
                    FieldTy::Columns(row) => fields.extend(columns(&self.module.types, row)),
                    FieldTy::Map(k, v) => fields.extend([&**k, &**v]),
                    FieldTy::OwnFn(_) => own_fn = true,
                    _ => {}
                }
            }
        }
        self.memo.insert(root, (hooks.clone(), own_fn));
        (hooks, own_fn)
    }
}

struct Graph {
    /// By function: its edges, and whether it reaches `FRAME` directly.
    edges: Vec<Vec<Target>>,
    frame: Vec<bool>,
    pack: Vec<bool>,
    classes: Vec<(WasmType, Class)>,
    taken: BTreeSet<FuncId>,
    hook_drops: BTreeSet<(FuncId, usize)>,
    drop_hooks: BTreeMap<(FuncId, usize), BTreeSet<FuncId>>,
    hooks: BTreeSet<FuncId>,
}

fn graph(module: &Module, recipes: &[RecipeRow], options: Options) -> Graph {
    let n = module.functions.len();
    let site = options.site_word == SiteWord::Indirect;
    let bodies = || {
        module
            .functions
            .iter()
            .enumerate()
            .filter_map(|(i, f)| Some((FuncId(i as u32), f.body.as_ref()?)))
    };
    let mut walk = HookWalk {
        module,
        recipes,
        hooks: options.hooks,
        memo: BTreeMap::new(),
    };
    let mut taken = BTreeSet::new();
    let mut environments = BTreeSet::new();
    for (_, body) in bodies() {
        for inst in &body.insts {
            match *inst {
                Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                    taken.insert(function);
                }
                Inst::Alloc {
                    kind: AllocKind::Environment { ty },
                    ..
                } => {
                    environments.insert(ty);
                }
                _ => {}
            }
        }
    }
    let mut env_hooks = BTreeSet::new();
    for &t in &environments {
        env_hooks.extend(walk.walk(t).0);
    }
    let mut index: BTreeMap<WasmType, usize> = BTreeMap::new();
    let mut classes: Vec<(WasmType, Class)> = Vec::new();
    let mut class_of = |ty: WasmType, classes: &mut Vec<(WasmType, Class)>| {
        *index.entry(ty.clone()).or_insert_with(|| {
            classes.push((ty, Class::default()));
            classes.len() - 1
        })
    };
    for &f in &taken {
        let function = &module.functions[f.index()];
        let ty = lower(&module.signatures[function.signature.index()], site);
        let c = class_of(ty, &mut classes);
        classes[c].1.members.push(f);
    }
    let mut edges = vec![Vec::new(); n];
    let mut frame = vec![false; n];
    let mut pack = vec![false; n];
    let (mut hook_drops, mut all_hooks) = (BTreeSet::new(), BTreeSet::new());
    let mut drop_hooks = BTreeMap::new();
    for (f, body) in bodies() {
        let out = &mut edges[f.index()];
        for call in &body.calls {
            match call.callee {
                Callee::Direct(g) => out.push(Target::Func(g)),
                Callee::Indirect(_) | Callee::Closure(_) => {
                    let ty = lower(&module.signatures[call.signature.index()], site);
                    let c = class_of(ty, &mut classes);
                    classes[c].1.sites += 1;
                    out.push(Target::Class(c));
                }
                Callee::PackExport(_) => pack[f.index()] = true,
                Callee::Runtime(_) => {}
            }
        }
        for (i, inst) in body.insts.iter().enumerate() {
            let ty = match *inst {
                Inst::Drop { ty, .. } | Inst::Release { ty, .. } => TypeRef(ty.0),
                Inst::Alloc {
                    kind: AllocKind::Environment { ty },
                    ..
                } => ty,
                _ => continue,
            };
            let (mut hooks, own_fn) = walk.walk(ty);
            if own_fn {
                hooks.extend(env_hooks.iter().copied());
            }
            if !hooks.is_empty() {
                frame[f.index()] = true;
                if !matches!(inst, Inst::Alloc { .. }) {
                    hook_drops.insert((f, i));
                }
                all_hooks.extend(hooks.iter().copied());
                out.extend(hooks.iter().copied().map(Target::Func));
                drop_hooks.insert((f, i), hooks);
            }
        }
        out.sort();
        out.dedup();
    }
    Graph {
        edges,
        frame,
        pack,
        classes,
        taken,
        hook_drops,
        drop_hooks,
        hooks: all_hooks,
    }
}

/// Nodes on a cycle: Tarjan over functions `0..n` and classes `n..`, iteratively.
fn on_cycle(module: &Module, graph: &Graph) -> Vec<bool> {
    let n = module.functions.len();
    let total = n + graph.classes.len();
    let succ = |v: usize| -> Vec<usize> {
        if v < n {
            graph.edges[v]
                .iter()
                .filter_map(|t| match *t {
                    Target::Func(g) => module.functions[g.index()]
                        .body
                        .is_some()
                        .then_some(g.index()),
                    Target::Class(c) => Some(n + c),
                })
                .collect()
        } else {
            let members = &graph.classes[v - n].1.members;
            members
                .iter()
                .filter(|g| module.functions[g.index()].body.is_some())
                .map(|g| g.index())
                .collect()
        }
    };
    const NONE: usize = usize::MAX;
    let (mut order, mut low) = (vec![NONE; total], vec![0; total]);
    let mut stacked = vec![false; total];
    let mut stack = Vec::new();
    let mut cyclic = vec![false; total];
    let mut next = 0;
    for start in 0..total {
        if order[start] != NONE {
            continue;
        }
        let mut work: Vec<(usize, Vec<usize>, usize)> = vec![(start, succ(start), 0)];
        order[start] = next;
        low[start] = next;
        next += 1;
        stack.push(start);
        stacked[start] = true;
        while let Some((v, out, i)) = work.last_mut() {
            let v = *v;
            if let Some(&w) = out.get(*i) {
                *i += 1;
                if w == v {
                    cyclic[v] = true;
                }
                if order[w] == NONE {
                    order[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    stacked[w] = true;
                    work.push((w, succ(w), 0));
                } else if stacked[w] {
                    low[v] = low[v].min(order[w]);
                }
                continue;
            }
            work.pop();
            if let Some((parent, _, _)) = work.last() {
                low[*parent] = low[*parent].min(low[v]);
            }
            if low[v] == order[v] {
                let mut members = Vec::new();
                loop {
                    let w = stack.pop().unwrap();
                    stacked[w] = false;
                    members.push(w);
                    if w == v {
                        break;
                    }
                }
                if members.len() > 1 {
                    members.iter().for_each(|&w| cyclic[w] = true);
                }
            }
        }
    }
    cyclic.truncate(n);
    cyclic
}

/// Classify every function of `module`, a closed compute module.
pub fn classify(module: &Module, options: Options) -> Classification {
    let recipes = PhysicalLayout::Wasm32
        .recipes(&module.types)
        .expect("a closed compute module has Wasm32 layouts");
    let graph = graph(module, &recipes, options);
    let n = module.functions.len();
    let has_body = |f: FuncId| module.functions[f.index()].body.is_some();
    let step = WasmType::step();

    // Callers by direct edge, and callers and members by class.
    let mut callers: Vec<Vec<FuncId>> = vec![Vec::new(); n];
    let mut class_callers: Vec<Vec<FuncId>> = vec![Vec::new(); graph.classes.len()];
    let mut member_of: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (f, out) in graph.edges.iter().enumerate() {
        for t in out {
            match *t {
                Target::Func(g) => callers[g.index()].push(FuncId(f as u32)),
                Target::Class(c) => class_callers[c].push(FuncId(f as u32)),
            }
        }
    }
    for (c, (_, class)) in graph.classes.iter().enumerate() {
        for m in &class.members {
            member_of[m.index()].push(c);
        }
    }

    let mut classes = graph.classes.clone();
    let mut reason: BTreeMap<FuncId, Reason> = BTreeMap::new();
    let mut queue = VecDeque::new();
    let mut seed = |f: FuncId, cause: Cause, reason: &mut BTreeMap<FuncId, Reason>| {
        if has_body(f) && !reason.contains_key(&f) {
            reason.insert(f, Reason::Own(cause));
            queue.push_back(f);
        }
    };
    let cyclic = on_cycle(module, &graph);
    for f in (0..n as u32).map(FuncId) {
        if cyclic[f.index()] {
            seed(f, Cause::Cycle, &mut reason);
        }
    }
    for f in (0..n as u32).map(FuncId) {
        if graph.frame[f.index()] {
            seed(f, Cause::HookDrop, &mut reason);
        }
    }
    for (c, (ty, class)) in classes.iter_mut().enumerate() {
        if *ty == step {
            class.frame = Some(Frame::Reserved);
            for &f in &class_callers[c] {
                seed(f, Cause::Reserved, &mut reason);
            }
        }
    }
    for f in (0..n as u32).map(FuncId) {
        if graph.pack[f.index()] {
            seed(f, Cause::PackExport, &mut reason);
        }
    }
    let mut propagate = |queue: &mut VecDeque<FuncId>,
                         reason: &mut BTreeMap<FuncId, Reason>,
                         classes: &mut Vec<(WasmType, Class)>| {
        while let Some(g) = queue.pop_front() {
            let (cause, root) = match &reason[&g] {
                Reason::Own(c) => (*c, g),
                Reason::Reaches { cause, root, .. } | Reason::Poisoned { cause, root, .. } => {
                    (*cause, *root)
                }
            };
            for &f in &callers[g.index()] {
                if let std::collections::btree_map::Entry::Vacant(e) = reason.entry(f) {
                    e.insert(Reason::Reaches {
                        cause,
                        root,
                        via: g,
                    });
                    queue.push_back(f);
                }
            }
            for &c in &member_of[g.index()] {
                if classes[c].1.frame.is_some() {
                    continue;
                }
                classes[c].1.frame = Some(Frame::Member(g));
                for &f in &class_callers[c] {
                    if let std::collections::btree_map::Entry::Vacant(e) = reason.entry(f) {
                        e.insert(Reason::Poisoned {
                            class: classes[c].0.clone(),
                            member: g,
                            cause,
                            root,
                        });
                        queue.push_back(f);
                    }
                }
            }
        }
    };
    propagate(&mut queue, &mut reason, &mut classes);

    // Weights over the rest, a DAG whose classes have no F member.
    let (mut slots, mut depth) = (BTreeMap::new(), BTreeMap::new());
    let callees = |f: FuncId| -> Vec<FuncId> {
        graph.edges[f.index()]
            .iter()
            .flat_map(|t| match *t {
                Target::Func(g) => vec![g],
                Target::Class(c) => graph.classes[c].1.members.clone(),
            })
            .filter(|&g| has_body(g))
            .collect()
    };
    let own = |f: FuncId| -> (u64, u64) {
        let function = &module.functions[f.index()];
        let body: &Body = function.body.as_ref().unwrap();
        let sig = &module.signatures[function.signature.index()];
        let passed: u64 = body
            .calls
            .iter()
            .map(|c| out_slots(&module.signatures[c.signature.index()]) as u64)
            .sum();
        let lanes = body
            .insts
            .iter()
            .filter(|i| matches!(i, Inst::PutLanes { .. }))
            .count() as u64;
        let s = frame_slot_bytes(body, &module.types, &recipes)
            .saturating_add(16 * passed)
            .saturating_add(32 * lanes)
            .saturating_add(16);
        let d = options.constants.depth_base
            + 16 * (sig.params.len() as u64 + body.values.len() as u64);
        (s, d)
    };
    for f in (0..n as u32).map(FuncId) {
        if !has_body(f) || reason.contains_key(&f) || slots.contains_key(&f) {
            continue;
        }
        let mut work = vec![(f, false)];
        while let Some((g, done)) = work.pop() {
            if slots.contains_key(&g) {
                continue;
            }
            let next = callees(g);
            if !done {
                work.push((g, true));
                work.extend(
                    next.into_iter()
                        .filter(|h| !slots.contains_key(h))
                        .map(|h| (h, false)),
                );
                continue;
            }
            let (s, d) = own(g);
            let (ms, md) = next
                .iter()
                .fold((0u64, 0u64), |(a, b), h| (a.max(slots[h]), b.max(depth[h])));
            slots.insert(g, s.saturating_add(ms));
            depth.insert(g, d.saturating_add(md));
        }
    }
    let caps = options.constants;
    for (&f, &s) in &slots {
        let d = depth[&f];
        let next = callees(f);
        let cause = if s > caps.slot_cap && next.iter().all(|h| slots[h] <= caps.slot_cap) {
            Cause::SlotCap
        } else if d > caps.depth_cap && next.iter().all(|h| depth[h] <= caps.depth_cap) {
            Cause::DepthCap
        } else {
            continue;
        };
        reason.insert(f, Reason::Own(cause));
        queue.push_back(f);
    }
    propagate(&mut queue, &mut reason, &mut classes);

    let form = module
        .functions
        .iter()
        .enumerate()
        .map(|(i, function)| {
            function.body.as_ref().map(|_| {
                if reason.contains_key(&FuncId(i as u32)) {
                    Form::F
                } else {
                    Form::D
                }
            })
        })
        .collect();
    Classification {
        options,
        form,
        reason,
        classes: classes.into_iter().collect(),
        slots,
        depth,
        taken: graph.taken,
        hook_drops: graph.hook_drops,
        drop_hooks: graph.drop_hooks,
        hooks: graph.hooks,
    }
}
