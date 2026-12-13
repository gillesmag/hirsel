use crate::*;
use hirsel_core_ids::ContentHash;
use std::collections::{BTreeMap, BTreeSet};

const CHECKED: usize = 0;
const FREE: usize = 1;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
pub struct Summary {
    pub free: bool,
    pub opens_bound: bool,
    pub launches: bool,
    pub calls_values: u64,
}

pub fn convention(
    module: &Module,
    signature: SigId,
    closures: &mut BTreeMap<TypeId, ContentHash>,
) -> ContentHash {
    let s = &module.signatures[signature.index()];
    let mut name = |t: TypeId| {
        *closures
            .entry(t)
            .or_insert_with(|| module.abi_closure_hash(t))
    };
    let fmt_ty = |t: Ty| match t {
        Ty::Ptr(_) => "ptr".to_owned(),
        other => format!("{other:?}"),
    };
    let mut text = String::new();
    if let Some(d) = s.dest {
        text += &format!("d{:?};", name(d));
    }
    for p in &s.params {
        match *p {
            Param::Value(t) => text += &format!("v{};", fmt_ty(t)),
            Param::Address { place, loan } => {
                let place = match place {
                    PlaceTy::Value(t) => fmt_ty(t),
                    PlaceTy::Declared(t) => format!("{:?}", name(t)),
                };
                text += &format!("a{loan:?}{place};");
            }
            Param::Own(_) => text += "o;",
            Param::Borrow { loan, .. } => text += &format!("b{loan:?};"),
        }
    }
    text.push('r');
    for &r in &s.results {
        text += &match r {
            Result_::Value(t) => format!("{};", fmt_ty(t)),
            Result_::Own(_) => "o;".into(),
            Result_::Borrow(_) => "b;".into(),
        };
    }
    ContentHash::of_parts("hirsel.step-convention.v1", [text.as_bytes()])
}

fn convention_bit(convention: ContentHash) -> u64 {
    1 << (convention.0[0] & 63)
}

pub fn free_identity(identity: ContentHash) -> ContentHash {
    ContentHash::of_parts("hirsel.step-free.v1", [identity.0.as_slice()])
}

pub fn self_contained(module: &Module) -> bool {
    self_contained_over(module, &BTreeMap::new())
}

pub fn self_contained_over(module: &Module, external: &BTreeMap<ContentHash, Summary>) -> bool {
    let defined = |f: FuncId| {
        module.functions[f.index()].body.is_some()
            || external.contains_key(&module.code_identity(f))
    };
    module
        .types
        .iter()
        .filter_map(|shape| shape.finalizer)
        .all(|f| defined(FuncId(f.0)))
        && module
            .functions
            .iter()
            .filter_map(|f| f.body.as_ref())
            .all(|body| {
                body.insts.iter().all(|inst| match *inst {
                    Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                        defined(function)
                    }
                    Inst::Call { call } => match body.calls[call.index()].callee {
                        Callee::Direct(function) => defined(function),
                        Callee::Indirect(_)
                        | Callee::PackExport(_)
                        | Callee::Closure(_)
                        | Callee::Runtime(_) => true,
                    },
                    _ => true,
                })
            })
}

pub fn specialize(module: &mut Module, entry: FuncId) {
    specialize_over(module, &[entry], &BTreeMap::new());
}

pub fn specialize_over(
    module: &mut Module,
    entries: &[FuncId],
    external: &BTreeMap<ContentHash, Summary>,
) {
    let summaries: Vec<Option<Summary>> = (0..module.functions.len())
        .map(|f| {
            let function = &module.functions[f];
            function
                .body
                .is_none()
                .then(|| {
                    external
                        .get(&module.code_identity(FuncId(f as u32)))
                        .copied()
                })
                .flatten()
        })
        .collect();
    let bounded_image = opens_bound(module) || summaries.iter().flatten().any(|s| s.opens_bound);
    let entered = entered(module, entries);
    let pending = if bounded_image {
        contexts(module, &entered, &summaries)
    } else {
        entered
            .iter()
            .enumerate()
            .filter(|(_, e)| **e)
            .map(|(f, _)| (f, FREE))
            .collect()
    };
    split(module, &entered, pending, &summaries);
}

fn contexts(
    module: &Module,
    entered: &[bool],
    summaries: &[Option<Summary>],
) -> Vec<(usize, usize)> {
    let n = module.functions.len();
    let scopes: Vec<Option<Vec<bool>>> = module
        .functions
        .iter()
        .map(|f| f.body.as_ref().and_then(bounded_points))
        .collect();
    let mut conventions: BTreeMap<SigId, ContentHash> = BTreeMap::new();
    let mut closures = BTreeMap::new();
    let mut convention_of = |s: SigId| {
        *conventions
            .entry(s)
            .or_insert_with(|| convention(module, s, &mut closures))
    };
    let mut named = vec![0usize; n];
    for body in module.functions.iter().filter_map(|f| f.body.as_ref()) {
        for inst in &body.insts {
            if let Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } = *inst
            {
                named[function.index()] += 1;
            }
        }
    }
    for f in module.types.iter().filter_map(|shape| shape.finalizer) {
        named[f.0 as usize] += 1;
    }
    for (i, func) in module.functions.iter().enumerate() {
        if func.pack_export {
            named[i] += 1;
        }
    }
    let spawns = crate::returnable::spawns(module);
    let mut spawned: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for spawn in &spawns {
        spawned
            .entry(spawn.entry.index())
            .or_default()
            .push(spawn.callee.index());
    }
    spawned.retain(|&adapter, callees| named[adapter] == callees.len());
    let mut stored = vec![0usize; n];
    for spawn in &spawns {
        if spawn.sole && spawned.contains_key(&spawn.entry.index()) {
            stored[spawn.callee.index()] += 1;
        }
    }
    let mut by_convention: BTreeMap<ContentHash, Vec<usize>> = BTreeMap::new();
    for f in (0..n).filter(|&f| entered[f] && stored[f] != named[f] && !spawned.contains_key(&f)) {
        by_convention
            .entry(convention_of(module.functions[f].signature))
            .or_default()
            .push(f);
    }
    let mut pending: Vec<(usize, usize)> = (0..n)
        .filter(|&f| entered[f])
        .map(|f| (f, FREE))
        .chain(
            module
                .types
                .iter()
                .filter_map(|shape| shape.finalizer)
                .map(|f| (f.0 as usize, CHECKED)),
        )
        .collect();
    let mut modes = vec![[false; 2]; n];
    let mut hot: BTreeSet<ContentHash> = BTreeSet::new();
    let mut bits = 0u64;
    let mut every = false;
    while let Some((f, mode)) = pending.pop() {
        if std::mem::replace(&mut modes[f][mode], true) {
            continue;
        }
        let Some(body) = &module.functions[f].body else {
            continue;
        };
        let refs: BTreeMap<ValueId, FuncId> = body
            .insts
            .iter()
            .filter_map(|inst| match *inst {
                Inst::FunctionRef { result, function }
                | Inst::DescriptorRef {
                    result, function, ..
                } => Some((result, function)),
                _ => None,
            })
            .collect();
        let mut new_keys = vec![];
        let mut new_bits = 0u64;
        let mut stage = false;
        for (k, inst) in body.insts.iter().enumerate() {
            let Inst::Call { call } = *inst else {
                continue;
            };
            let site = &body.calls[call.index()];
            let context = if mode == FREE && scopes[f].as_ref().is_some_and(|b| !b[k]) {
                FREE
            } else {
                CHECKED
            };
            match site.callee {
                Callee::Direct(g) => {
                    pending.push((g.index(), context));
                    if let Some(s) = summaries[g.index()]
                        && (context == CHECKED || s.opens_bound)
                    {
                        new_bits |= s.calls_values;
                    }
                }
                Callee::Indirect(_)
                | Callee::Closure(_)
                | Callee::PackExport(_)
                | Callee::Runtime(
                    RtOp::WriterAppend { .. } | RtOp::WriterField { .. } | RtOp::BuildStream { .. },
                ) => match spawned.get(&f) {
                    Some(callees) => pending.extend(callees.iter().map(|&g| (g, context))),
                    None if context == CHECKED => {
                        let key = convention_of(
                            site.indirect_signature(module).unwrap_or(site.signature),
                        );
                        if hot.insert(key) {
                            new_keys.push(key);
                        }
                    }
                    None => {}
                },
                Callee::Runtime(
                    RtOp::Spawn { .. } | RtOp::SpawnUnit { .. } | RtOp::SpawnUnitOn { .. },
                ) if context == CHECKED => {
                    let args = site.args.get(&body.pools.args).unwrap_or_default();
                    let entries: Vec<FuncId> = args
                        .iter()
                        .filter_map(|a| match a {
                            Arg::Value(v) => refs.get(v).copied(),
                            Arg::Address(_) => None,
                        })
                        .collect();
                    if entries.is_empty() {
                        every = true;
                    }
                    pending.extend(entries.into_iter().map(|g| (g.index(), CHECKED)));
                }
                Callee::Runtime(RtOp::Flow(hirsel_core_layout::flow::Op::Stage)) => stage = true,
                _ => {}
            }
        }
        if stage {
            if refs.is_empty() {
                every = true;
            }
            pending.extend(refs.values().map(|g| (g.index(), CHECKED)));
        }
        if new_bits & !bits != 0 {
            bits |= new_bits;
            for (key, fs) in &by_convention {
                if convention_bit(*key) & new_bits != 0 {
                    pending.extend(fs.iter().map(|&g| (g, CHECKED)));
                }
            }
        }
        for key in new_keys {
            if let Some(fs) = by_convention.get(&key) {
                pending.extend(fs.iter().map(|&g| (g, CHECKED)));
            }
        }
        if std::mem::take(&mut every) {
            pending.extend((0..n).filter(|&g| entered[g]).map(|g| (g, CHECKED)));
        }
    }
    let mut out = vec![];
    for (f, m) in modes.iter().enumerate() {
        out.extend(
            [CHECKED, FREE]
                .into_iter()
                .filter(|&c| m[c])
                .map(|c| (f, c)),
        );
    }
    out
}

pub fn specialize_library(module: &mut Module, roots: &[FuncId]) -> Vec<Summary> {
    let none = vec![None; module.functions.len()];
    let entered = entered(module, roots);
    let pending = entered
        .iter()
        .enumerate()
        .filter(|(_, e)| **e)
        .flat_map(|(f, _)| [(f, FREE), (f, CHECKED)])
        .collect();
    split(module, &entered, pending, &none);
    let reach = |own: &dyn Fn(&Body) -> u64| {
        let n = module.functions.len();
        let mut bits: Vec<u64> = module
            .functions
            .iter()
            .map(|f| f.body.as_ref().map_or(u64::MAX, own))
            .collect();
        loop {
            let mut changed = false;
            for f in 0..n {
                let Some(body) = &module.functions[f].body else {
                    continue;
                };
                let mut reached = bits[f];
                for inst in &body.insts {
                    match *inst {
                        Inst::Call { call } => {
                            if let Callee::Direct(g) = body.calls[call.index()].callee {
                                reached |= bits[g.index()];
                            }
                        }
                        Inst::FunctionRef { function, .. }
                        | Inst::DescriptorRef { function, .. } => reached |= bits[function.index()],
                        _ => {}
                    }
                }
                if let Some(s) = module.step_free.get(&FuncId(f as u32)) {
                    reached |= bits[s.body.index()];
                }
                if reached != bits[f] {
                    bits[f] = reached;
                    changed = true;
                }
            }
            if !changed {
                return bits;
            }
        }
    };
    let opens = reach(&|b| u64::from(opens_in(b)));
    let launches = reach(&|b| u64::from(reads_launch_digest(b)));
    let closures = std::cell::RefCell::new(BTreeMap::new());
    let values = reach(&|b| {
        b.calls
            .iter()
            .filter_map(|c| c.indirect_signature(module))
            .fold(0, |bits, c| {
                bits | convention_bit(convention(module, c, &mut closures.borrow_mut()))
            })
    });
    roots
        .iter()
        .map(|&f| Summary {
            free: module.step_free.contains_key(&f),
            opens_bound: opens[f.index()] != 0,
            launches: launches[f.index()] != 0,
            calls_values: values[f.index()],
        })
        .collect()
}

fn opens_in(b: &Body) -> bool {
    b.calls.iter().any(|c| {
        matches!(
            c.callee,
            Callee::Runtime(
                RtOp::StepEnter
                    | RtOp::StepEnterClamped
                    | RtOp::Flow(hirsel_core_layout::flow::Op::Stage)
            )
        )
    })
}

fn opens_bound(module: &Module) -> bool {
    module
        .functions
        .iter()
        .filter_map(|f| f.body.as_ref())
        .any(opens_in)
}

fn entered(module: &Module, roots: &[FuncId]) -> Vec<bool> {
    let mut entered = vec![false; module.functions.len()];
    for root in roots {
        entered[root.index()] = true;
    }
    for f in module.types.iter().filter_map(|shape| shape.finalizer) {
        entered[f.0 as usize] = true;
    }
    for body in module.functions.iter().filter_map(|f| f.body.as_ref()) {
        for inst in &body.insts {
            if let Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } = *inst
            {
                entered[function.index()] = true;
            }
        }
    }
    entered
}

fn split(
    module: &mut Module,
    entered: &[bool],
    mut pending: Vec<(usize, usize)>,
    summaries: &[Option<Summary>],
) {
    let n = module.functions.len();
    let scopes: Vec<Option<Vec<bool>>> = module
        .functions
        .iter()
        .map(|f| f.body.as_ref().and_then(bounded_points))
        .collect();
    let mut modes = vec![[false; 2]; n];
    while let Some((f, mode)) = pending.pop() {
        if std::mem::replace(&mut modes[f][mode], true) {
            continue;
        }
        let Some(body) = &module.functions[f].body else {
            continue;
        };
        for (k, inst) in body.insts.iter().enumerate() {
            if let Inst::Call { call } = *inst
                && let Callee::Direct(g) = body.calls[call.index()].callee
            {
                let free = mode == FREE && scopes[f].as_ref().is_some_and(|b| !b[k]);
                pending.push((g.index(), if free { FREE } else { CHECKED }));
            }
        }
    }
    let mut differs: Vec<bool> = (0..n)
        .map(|f| modes[f][FREE] && summaries[f].is_some_and(|s| s.free))
        .collect();
    loop {
        let mut changed = false;
        for f in 0..n {
            if differs[f] || !modes[f][FREE] {
                continue;
            }
            let (Some(body), Some(bounded)) = (&module.functions[f].body, &scopes[f]) else {
                continue;
            };
            let free = body.insts.iter().enumerate().any(|(k, inst)| {
                !bounded[k]
                    && match *inst {
                        _ if free_charge(body, inst) => true,
                        Inst::Call { call } => matches!(
                            body.calls[call.index()].callee,
                            Callee::Direct(g) if differs[g.index()]
                        ),
                        _ => false,
                    }
            });
            if free {
                differs[f] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut version: Vec<FuncId> = (0..n as u32).map(FuncId).collect();
    for f in 0..n {
        let declared = module.functions[f].body.is_none();
        if !(differs[f] && (declared || modes[f][CHECKED])) {
            continue;
        }
        let id = FuncId(module.functions.len() as u32);
        let canonical = &module.functions[f];
        let function = Function {
            instance: canonical.instance,
            signature: canonical.signature,
            body: None,
            versioned: canonical.versioned,
            cold: canonical.cold,
            pack_export: canonical.pack_export,
        };
        let identity = module.code_identity(FuncId(f as u32));
        module.functions.push(function);
        module.code_variants.insert(id, free_identity(identity));
        if !declared {
            module.step_free.insert(
                FuncId(f as u32),
                StepFree {
                    body: id,
                    dispatch: entered[f] && !module.functions[f].versioned,
                },
            );
        }
        version[f] = id;
    }
    for f in 0..n {
        if !differs[f] || module.functions[f].body.is_none() {
            continue;
        }
        let body = module.functions[f].body.as_ref().expect("a defined body");
        let bounded = scopes[f].as_ref().expect("an analysed body");
        let free = rewrite(body, bounded, &version);
        module.functions[version[f].index()].body = Some(free);
    }
}

fn bounded_points(body: &Body) -> Option<Vec<bool>> {
    let mut bounded = vec![true; body.insts.len()];
    let mut depth: Vec<Option<u32>> = vec![None; body.blocks.len()];
    let mut pending = vec![0usize];
    depth[0] = Some(0);
    let mut next = Vec::new();
    while let Some(b) = pending.pop() {
        let mut d = depth[b].expect("a visited block");
        let range = body.blocks[b].insts;
        let start = range.start as usize;
        let insts = range.get(&body.insts)?;
        let mut entered = None;
        next.clear();
        for (offset, inst) in insts.iter().enumerate() {
            bounded[start + offset] = d > 0;
            if let Some(fail) = inst.fail(body) {
                next.push((fail, d));
            }
            if let Inst::Call { call } = *inst {
                let site = &body.calls[call.index()];
                match site.callee {
                    Callee::Runtime(RtOp::StepEnter) => {
                        if offset + 1 != insts.len() {
                            return None;
                        }
                        entered = Some(*site.results.get(&body.pools.values)?.first()?);
                        d += 1;
                    }
                    Callee::Runtime(RtOp::StepEnterClamped) => d += 1,
                    Callee::Runtime(RtOp::StepLeave | RtOp::StepCatch) => d = d.checked_sub(1)?,
                    _ => {}
                }
            }
        }
        let target = |e: EdgeId| body.edges[e.index()].target;
        match body.terminators[b] {
            Terminator::Branch { condition, yes, no } => {
                let refused = match entered {
                    Some(admitted) if admitted == condition => d - 1,
                    Some(_) => return None,
                    None => d,
                };
                next.push((target(yes), d));
                next.push((target(no), refused));
            }
            _ if entered.is_some() => return None,
            Terminator::Jump(e) => next.push((target(e), d)),
            Terminator::Switch {
                arms, otherwise, ..
            } => {
                for arm in arms.get(&body.pools.arms)? {
                    next.push((target(arm.edge), d));
                }
                next.push((target(otherwise), d));
            }
            Terminator::Raise { cleanup, .. } => next.extend(cleanup.map(|c| (c, d))),
            Terminator::Return(_) | Terminator::Propagate | Terminator::Unreachable => {
                if d != 0 {
                    return None;
                }
            }
        }
        for &(successor, d) in &next {
            match depth[successor.index()] {
                Some(old) if old != d => return None,
                Some(_) => {}
                None => {
                    depth[successor.index()] = Some(d);
                    pending.push(successor.index());
                }
            }
        }
    }
    Some(bounded)
}

fn free_charge(body: &Body, inst: &Inst) -> bool {
    match *inst {
        Inst::Step { .. } => true,
        Inst::Call { call } => body.calls[call.index()].callee == Callee::Runtime(RtOp::WorkSteps),
        _ => false,
    }
}

fn rewrite(body: &Body, bounded: &[bool], version: &[FuncId]) -> Body {
    let mut free = body.clone();
    free.insts.clear();
    free.inst_anchors.clear();
    free.calls.clear();
    free.pools.args.clear();
    for (b, block) in body.blocks.iter().enumerate() {
        let start = free.insts.len() as u32;
        let (first, len) = (block.insts.start as usize, block.insts.len as usize);
        for (k, inst) in body.insts.iter().enumerate().skip(first).take(len) {
            if !bounded[k] && free_charge(body, inst) {
                continue;
            }
            let inst = if let Inst::Call { call } = *inst {
                let mut site = body.calls[call.index()].clone();
                if !bounded[k]
                    && let Callee::Direct(g) = site.callee
                {
                    site.callee = Callee::Direct(version[g.index()]);
                }
                let args = site.args.get(&body.pools.args).expect("verified call");
                site.args = PoolRange::push(&mut free.pools.args, args.iter().copied());
                let call = CallId(free.calls.len() as u32);
                free.calls.push(site);
                Inst::Call { call }
            } else {
                inst.clone()
            };
            free.insts.push(inst);
            free.inst_anchors.push(body.inst_anchors[k]);
        }
        free.blocks[b].insts = PoolRange::new(start, free.insts.len() as u32 - start);
    }
    free
}

pub fn variants(module: &Module) -> BTreeMap<FuncId, FuncId> {
    module
        .step_free
        .iter()
        .map(|(&canonical, free)| (free.body, canonical))
        .collect()
}

const LAUNCH_DIGEST_LEN_FIELD: u64 = 1;
const LAUNCH_DIGEST_BYTE_FIELD: u64 = 2;

pub fn reads_launch_digest(body: &Body) -> bool {
    let mut consts: Option<BTreeMap<ValueId, u64>> = None;
    body.calls.iter().any(|call| match call.callee {
        Callee::Runtime(RtOp::PrepareFields { .. } | RtOp::ServingFields { .. }) => true,
        Callee::Runtime(RtOp::LaunchWord) => {
            let Some(Arg::Value(field)) = call
                .args
                .get(&body.pools.args)
                .and_then(|args| args.first())
            else {
                return true;
            };
            let consts = consts.get_or_insert_with(|| {
                body.insts
                    .iter()
                    .filter_map(|inst| match *inst {
                        Inst::Const { result, bits } => Some((result, bits)),
                        _ => None,
                    })
                    .collect()
            });
            match consts.get(field) {
                Some(&bits) => bits == LAUNCH_DIGEST_LEN_FIELD || bits == LAUNCH_DIGEST_BYTE_FIELD,
                None => true,
            }
        }
        _ => false,
    })
}

pub fn uses_launch_digest(
    module: &Module,
    roots: &[FuncId],
    external: &BTreeMap<ContentHash, Summary>,
) -> bool {
    let n = module.functions.len();
    let mut visited = vec![false; n];
    let mut pending: Vec<usize> = roots.iter().map(|f| f.index()).collect();
    pending.extend(
        module
            .types
            .iter()
            .filter_map(|shape| shape.finalizer)
            .map(|f| f.0 as usize),
    );
    pending.extend(
        module
            .functions
            .iter()
            .enumerate()
            .filter(|(_, f)| f.pack_export)
            .map(|(i, _)| i),
    );
    while let Some(f) = pending.pop() {
        if f >= n || std::mem::replace(&mut visited[f], true) {
            continue;
        }
        let id = FuncId(f as u32);
        let Some(body) = &module.functions[f].body else {
            let summary = external.get(&module.code_identity(id));
            if summary.is_none_or(|s| s.launches) {
                return true;
            }
            continue;
        };
        if reads_launch_digest(body) {
            return true;
        }
        if let Some(free) = module.step_free.get(&id) {
            pending.push(free.body.index());
        }
        for inst in &body.insts {
            match *inst {
                Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                    pending.push(function.index());
                }
                Inst::Call { call } => {
                    if let Callee::Direct(g) = body.calls[call.index()].callee {
                        pending.push(g.index());
                    }
                }
                _ => {}
            }
        }
    }
    false
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct StepFree {
    pub body: FuncId,
    pub dispatch: bool,
}

#[cfg(test)]
#[path = "step_contexts/tests.rs"]
mod tests;
