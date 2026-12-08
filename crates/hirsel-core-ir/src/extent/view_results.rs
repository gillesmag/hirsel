//! The native result of a projecting accessor is its selected place. The
//! function's normal returns determine its convention, even when the caller
//! ultimately needs a private copy.
use super::*;
use hirsel_core_layout::{FieldTy, Layout, RecipeRow, Repr, TypeRef};
use std::borrow::Cow;

#[derive(Debug)]
pub(super) struct Return {
    block: usize,
    pub(super) publish: usize,
    pub(super) source: AddressId,
}

/// A pointer cast may name a carrier row only if that row holds exactly the
/// projected field. A raw offset or untyped pointer load has no such proof.
pub(crate) fn place_field(ty: PlaceTy) -> Option<FieldTy> {
    match ty {
        PlaceTy::Declared(t) => Some(FieldTy::Inline(TypeRef(t.0))),
        PlaceTy::Value(Ty::Scalar(s)) => Some(FieldTy::Scalar(s)),
        PlaceTy::Value(Ty::Vector(v)) => Some(FieldTy::Vector(v)),
        _ => None,
    }
}

pub(crate) fn typed_projection(
    m: &Module,
    mut at: FieldTy,
    info: &AddressInfo,
    body: &Body,
) -> Option<FieldTy> {
    if matches!(info.base, AddressBase::Value(_)) {
        // Both engines restart their walk at a value-rooted typed alias.
        if info.steps.len != 0 {
            return None;
        }
        let declared = place_field(info.ty)?;
        if declared == at
            || matches!(info.ty, PlaceTy::Declared(t) if m.types[t.index()].held.as_ref() == Some(&at))
        {
            return Some(declared);
        }
        return None;
    }
    for step in info.steps.get(&body.pools.steps).unwrap() {
        at = match (step, at) {
            (
                Step::Deref,
                FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t),
            ) => FieldTy::Inline(t),
            (Step::Element(_), FieldTy::Array(element, _)) => *element,
            (Step::Field(f) | Step::CaseField { field: f, .. }, FieldTy::Inline(t)) => {
                let case = match *step {
                    Step::CaseField { case, .. } => Some(case),
                    _ => None,
                };
                let Some(field) = m.types[t.index()]
                    .fields(case)
                    .and_then(|fs| fs.get(*f as usize))
                else {
                    return None;
                };
                field.ty.clone()
            }
            _ => return None,
        };
    }
    (place_field(info.ty).as_ref() == Some(&at)
        || matches!(info.ty, PlaceTy::Declared(t) if m.types[t.index()].held.as_ref() == Some(&at)))
    .then_some(at)
}

fn returns(m: &Module, recipes: &[RecipeRow], f: &Function) -> Option<Vec<Return>> {
    if m.signatures[f.signature.index()].anchors.is_empty() {
        return None;
    }
    publications(m, recipes, f, f.body.as_ref()?)
}

pub(super) fn publications(
    m: &Module,
    recipes: &[RecipeRow],
    f: &Function,
    b: &Body,
) -> Option<Vec<Return>> {
    let sig = &m.signatures[f.signature.index()];
    let t = sig.dest?;
    let Layout::Fixed(layout) = &recipes[t.index()].layout else {
        return None;
    };
    if !sig.results.is_empty()
        || sig.never
        || f.pack_export
        || layout.size <= native_layout::REGISTER_RECORD_BYTES
        || m.types[t.index()].repr != Repr::Own
    {
        return None;
    }
    let dest = b.blocks[0].params.get(&b.pools.values)?[0];
    let mut sizes = failure::constants(b);
    for i in &b.insts {
        if let Inst::LayoutConst {
            result,
            query: LayoutQuery::HeldSize(id),
        } = *i
        {
            sizes[result.index()] = Some(LayoutQuery::HeldSize(id).native(&m.types, recipes));
        }
    }
    let mut returns = Vec::new();
    for (bi, term) in b.terminators.iter().enumerate() {
        if !matches!(term, Terminator::Return(_)) {
            continue;
        }
        let block = &b.blocks[bi];
        let tail = block
            .insts
            .get(&b.insts)?
            .iter()
            .rposition(|i| !matches!(i, Inst::StorageDead { .. }))?;
        let publish = block.insts.start as usize + tail;
        let Inst::Copy { to, from, bytes } = b.insts[publish] else {
            return None;
        };
        let target = &b.addresses[to.index()];
        if target.base != AddressBase::Value(dest)
            || target.steps.len != 0
            || target.ty != PlaceTy::Declared(t)
            || b.addresses[from.index()].ty != target.ty
            || sizes[bytes.index()] != Some(layout.size)
        {
            return None;
        }
        returns.push(Return {
            block: bi,
            publish,
            source: from,
        });
    }
    if returns.is_empty() {
        return None;
    }
    let aliases = provenance_with_result(b, &m.signatures, Some(dest));
    let names_dest = |n: usize| aliases[n].contains(&(b.slots.len() as u32));
    let publishes: HashSet<_> = returns.iter().map(|r| r.publish).collect();
    for (k, i) in b.insts.iter().enumerate() {
        if publishes.contains(&k)
            || matches!(i, Inst::Address { address, .. } if b.addresses[address.index()].base == AddressBase::Value(dest) && b.addresses[address.index()].steps.len == 0)
        {
            continue;
        }
        if operands(b, i).0.into_iter().any(names_dest) {
            return None;
        }
    }
    if (0..b.blocks.len()).any(|bi| terminator_uses(b, bi).into_iter().any(names_dest)) {
        return None;
    }
    Some(returns)
}

fn pointer(b: &mut Body, ty: Ty) -> ValueId {
    let v = ValueId(b.values.len() as u32);
    b.values.push(ty);
    v
}

fn lower_returns(b: &mut Body, returns: &[Return], ptr_ty: Ty) {
    let entry = b.blocks[0].params.get(&b.pools.values).unwrap().to_vec();
    let dest = entry[0];
    b.blocks[0].params = PoolRange::push(&mut b.pools.values, entry[1..].iter().copied());
    let dead: HashSet<_> = b
        .addresses
        .iter()
        .enumerate()
        .filter_map(|(i, a)| (a.base == AddressBase::Value(dest)).then_some(AddressId(i as u32)))
        .collect();
    // The former destination SSA name can now define the first returned pointer.
    for (i, ret) in returns.iter().enumerate() {
        let out = if i == 0 { dest } else { pointer(b, ptr_ty) };
        b.insts[ret.publish] = Inst::Pointer {
            result: out,
            address: ret.source,
        };
        b.terminators[ret.block] = Terminator::Return(PoolRange::push(&mut b.pools.values, [out]));
    }
    remove_instructions(
        b,
        |_, inst| matches!(inst, Inst::Address {address, ..} if dead.contains(address)),
    );
}

pub(super) fn remove_instructions(b: &mut Body, omit: impl Fn(usize, &Inst) -> bool) {
    let old = std::mem::take(&mut b.insts);
    let anchors = std::mem::take(&mut b.inst_anchors);
    for block in &mut b.blocks {
        let start = b.insts.len();
        for k in block.insts.start..block.insts.start + block.insts.len {
            let k = k as usize;
            if !omit(k, &old[k]) {
                b.insts.push(old[k].clone());
                b.inst_anchors.push(anchors[k]);
            }
        }
        block.insts = PoolRange::new(start as u32, (b.insts.len() - start) as u32);
    }
}

/// The source front takes the address of a view result in a private slot. If
/// anyone uses the slot's storage directly, that use needs a materialization.
fn borrowed_result(b: &Body, k: usize, dest: AddressId, next: Option<&Inst>) -> Option<ValueId> {
    let Inst::Pointer { result, address } = *next? else {
        return None;
    };
    let info = &b.addresses[dest.index()];
    let AddressBase::Slot(slot) = info.base else {
        return None;
    };
    if address != dest || info.steps.len != 0 {
        return None;
    }
    if b.addresses.iter().enumerate().any(|(i, a)| {
        (i != dest.index() && matches!(a.base, AddressBase::Slot(s) if s == slot))
            || a.base == AddressBase::Address(dest)
    }) {
        return None;
    }
    let name = b.values.len() + dest.index();
    for (i, inst) in b.insts.iter().enumerate() {
        if i != k
            && i != k + 1
            && !matches!(inst, Inst::Address { .. })
            && operands(b, inst).0.contains(&name)
        {
            return None;
        }
    }
    Some(result)
}

fn lower_calls(b: &mut Body, signatures: &[Signature], changes: &[Option<SigId>]) {
    let mut blocks = Vec::with_capacity(b.blocks.len());
    for block in &b.blocks {
        let mut code = Vec::new();
        let first = block.insts.start as usize;
        let insts = block.insts.get(&b.insts).unwrap();
        let mut skip = false;
        for (j, i) in insts.iter().enumerate() {
            if std::mem::take(&mut skip) {
                continue;
            }
            let k = first + j;
            let source = b.inst_anchors[k];
            if let Inst::Call { call } = *i {
                let c = &b.calls[call.index()];
                if let Callee::Direct(f) = c.callee
                    && let Some(sig) = changes[f.index()]
                {
                    let args = c.args.get(&b.pools.args).unwrap();
                    let Arg::Address(dest) = args[0] else {
                        unreachable!("the old address-return signature takes its destination first")
                    };
                    let ty = signatures[c.signature.index()].dest.unwrap();
                    let borrowed = borrowed_result(b, k, dest, insts.get(j + 1));
                    code.push((
                        CallEdit::Call {
                            old: c.clone(),
                            signature: sig,
                            dest,
                            ty,
                            borrowed,
                        },
                        source,
                    ));
                    skip = borrowed.is_some();
                    continue;
                }
            }
            code.push((CallEdit::Keep(i.clone()), source));
        }
        blocks.push(code);
    }
    b.insts.clear();
    b.inst_anchors.clear();
    for (bi, code) in blocks.into_iter().enumerate() {
        let start = b.insts.len();
        for (edit, anchor) in code {
            match edit {
                CallEdit::Keep(inst) => b.insts.push(inst),
                CallEdit::Call {
                    mut old,
                    signature,
                    dest,
                    ty,
                    borrowed,
                } => {
                    let ptr_ty = signatures[signature.index()].results[0];
                    let out = borrowed.unwrap_or_else(|| pointer(b, ptr_ty));
                    let args = old.args.get(&b.pools.args).unwrap()[1..].to_vec();
                    old.args = PoolRange::push(&mut b.pools.args, args);
                    old.results = PoolRange::push(&mut b.pools.values, [out]);
                    old.signature = signature;
                    let call = CallId(b.calls.len() as u32);
                    b.calls.push(old);
                    b.insts.push(Inst::Call { call });
                    if borrowed.is_none() {
                        let from = AddressId(b.addresses.len() as u32);
                        b.addresses.push(AddressInfo {
                            base: AddressBase::Value(out),
                            ty: PlaceTy::Declared(ty),
                            steps: PoolRange::EMPTY,
                        });
                        let bytes = ValueId(b.values.len() as u32);
                        b.values.push(Ty::Scalar(hirsel_core_layout::Scalar::U64));
                        b.insts.extend([
                            Inst::Address {
                                address: from,
                                fail: None,
                            },
                            Inst::LayoutConst {
                                result: bytes,
                                query: LayoutQuery::HeldSize(ty),
                            },
                            Inst::Copy {
                                to: dest,
                                from,
                                bytes,
                            },
                        ]);
                    }
                }
            }
            b.inst_anchors.resize(b.insts.len(), anchor);
        }
        b.blocks[bi].insts = PoolRange::new(start as u32, (b.insts.len() - start) as u32);
    }
}

enum CallEdit {
    Keep(Inst),
    Call {
        old: CallSite,
        signature: SigId,
        dest: AddressId,
        ty: TypeId,
        borrowed: Option<ValueId>,
    },
}

fn select_signatures(
    signatures: &mut Vec<Signature>,
    pointees: &mut Vec<Pointee>,
    functions: &[Function],
    plans: &[Option<Vec<Return>>],
    imported: &ViewImports,
) -> Vec<Option<SigId>> {
    functions
        .iter()
        .enumerate()
        .map(|(i, function)| {
            if plans[i].is_none() && !imported.views.contains_key(&FuncId(i as u32)) {
                return None;
            }
            let mut sig = signatures[function.signature.index()].clone();
            let dest = sig.dest.take().expect("projected view result has dest");
            let pt = Pointee::Place(PlaceTy::Declared(dest));
            let pt_id = pointees.iter().position(|p| *p == pt).unwrap_or_else(|| {
                pointees.push(pt);
                pointees.len() - 1
            });
            sig.results.push(Ty::Ptr(PtRef(pt_id as u32)));
            let index = signatures
                .iter()
                .position(|row| *row == sig)
                .unwrap_or_else(|| {
                    signatures.push(sig);
                    signatures.len() - 1
                });
            Some(SigId(index as u32))
        })
        .collect()
}

fn changes_calls(body: &Body, changes: &[Option<SigId>]) -> bool {
    body.calls
        .iter()
        .any(|call| matches!(call.callee, Callee::Direct(f) if changes[f.index()].is_some()))
}

/// Select and lower each known projecting function and its direct calls.
fn apply(m: &mut Module, plans: &[Option<Vec<Return>>], imported: &ViewImports) {
    let changes = select_signatures(
        &mut m.signatures,
        &mut m.pointees,
        &m.functions,
        plans,
        imported,
    );
    for (i, function) in m.functions.iter_mut().enumerate() {
        if let Some(signature) = changes[i] {
            function.signature = signature;
        }
        if let Some(body) = &mut function.body {
            if let Some(returns) = &plans[i] {
                let ptr_ty = m.signatures[function.signature.index()].results[0];
                lower_returns(body, returns, ptr_ty);
            }
            if changes_calls(body, &changes) {
                lower_calls(body, &m.signatures, &changes);
            }
            for inst in &body.insts {
                if let Inst::FunctionRef { result, function } = *inst
                    && let Some(new_sig) = changes[function.index()]
                {
                    let pt = Pointee::Function(new_sig);
                    let pt_id = m.pointees.iter().position(|p| *p == pt).unwrap_or_else(|| {
                        m.pointees.push(pt);
                        m.pointees.len() - 1
                    });
                    body.values[result.index()] = Ty::Ptr(PtRef(pt_id as u32));
                }
            }
        }
    }
}

/// The tentative convention is shared across the full call graph. Each
/// equation evaluates only its own body under that convention.
struct Trial<'a> {
    plans: &'a [Option<Vec<Return>>],
    signatures: Vec<Signature>,
    changes: Vec<Option<SigId>>,
}

impl Trial<'_> {
    fn body<'b>(&self, i: usize, source: &'b Body) -> Cow<'b, Body> {
        let returns = self.plans[i].as_deref();
        let calls = changes_calls(source, &self.changes);
        if returns.is_none() && !calls {
            return Cow::Borrowed(source);
        }
        let mut body = source.clone();
        if let Some(returns) = returns {
            let ptr_ty = self.signatures[self.changes[i].unwrap().index()].results[0];
            lower_returns(&mut body, returns, ptr_ty);
        }
        if calls {
            lower_calls(&mut body, &self.signatures, &self.changes);
        }
        Cow::Owned(body)
    }
}

use super::projections::{Arm, Origins, Root};

/// Evaluate return equations over the call graph. Empty sets start recursive
/// components at bottom. An unknown origin invalidates every return using it.
pub(crate) fn projected_summaries(m: &Module) -> Vec<Option<Vec<Arm>>> {
    infer(m, &ViewImports::new(), None)
}

fn infer(m: &Module, imported: &ViewImports, trial: Option<&Trial<'_>>) -> Vec<Option<Vec<Arm>>> {
    let signatures = trial.map_or(m.signatures.as_slice(), |trial| &trial.signatures);
    let signature = |i: usize, function: &Function| {
        let id = trial
            .and_then(|trial| trial.changes[i])
            .unwrap_or(function.signature);
        &signatures[id.index()]
    };
    let mut summaries: Vec<_> = m
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let sig = signature(i, f);
            (sig.dest.is_none() && !sig.anchors.is_empty() && f.body.is_some()).then(Vec::new)
        })
        .collect();
    let candidates: Vec<_> = (0..summaries.len())
        .filter(|&i| summaries[i].is_some())
        .collect();
    for (&id, arms) in &imported.views {
        summaries[id.index()] = Some(arms.clone());
    }
    loop {
        let mut changed = false;
        for &i in &candidates {
            if summaries[i].is_none() {
                continue;
            }
            let f = &m.functions[i];
            let b = f.body.as_ref().unwrap();
            let b = trial.map_or_else(|| Cow::Borrowed(b), |trial| trial.body(i, b));
            let sig = signature(i, f);
            let proof = Origins::new(&b, m, signatures, sig, &summaries);
            let mut arms = Vec::new();
            let mut valid = true;
            for (bi, term) in b.terminators.iter().enumerate() {
                let Terminator::Return(results) = term else {
                    continue;
                };
                if b.parked_returns.contains(&BlockId(bi as u32)) {
                    continue;
                }
                let [result] = results.get(&b.pools.values).unwrap() else {
                    valid = false;
                    break;
                };
                for target in proof.targets(result.index()) {
                    let Some(target) = target else {
                        valid = false;
                        break;
                    };
                    let (Root::Formal(j), None) = (target.root, target.held) else {
                        valid = false;
                        break;
                    };
                    let FieldTy::Inline(t) = target.field else {
                        valid = false;
                        break;
                    };
                    if !sig.anchors.contains(&(j as u32)) {
                        valid = false;
                        break;
                    }
                    let arm = (j, PlaceTy::Declared(TypeId(t.0)), target.indirect);
                    if !arms.contains(&arm) {
                        arms.push(arm);
                    }
                }
            }
            arms.sort_by_key(|&(i, ty, indirect)| {
                let PlaceTy::Declared(t) = ty else {
                    unreachable!("result candidates are recorded only for declared-place payloads")
                };
                (i, t.0, indirect)
            });
            let next = valid.then_some(arms);
            if summaries[i] != next {
                summaries[i] = next;
                changed = true;
            }
        }
        if !changed {
            let mut removed = false;
            for &i in &candidates {
                if summaries[i].as_ref().is_some_and(Vec::is_empty) {
                    summaries[i] = None;
                    removed = true;
                }
            }
            if !removed {
                break;
            }
        }
    }
    summaries
}

/// A separate caller imports the defining instance's all-return-path proof.
/// Type ids in these arms belong to the caller's signature table.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ViewImports {
    views: std::collections::BTreeMap<FuncId, Vec<Arm>>,
    pub(super) taken: std::collections::BTreeMap<FuncId, usize>,
}
impl ViewImports {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn is_empty(&self) -> bool {
        self.views.is_empty() && self.taken.is_empty()
    }
}

/// The defining body selects a private convention only for these signatures.
pub fn result_contract_candidate(sig: &Signature) -> bool {
    sig.dest.is_some() && (!sig.anchors.is_empty() || taken_results::candidate(sig))
}

/// Resolve the contracts of the units that define the accessor bodies.
/// Link symbols identify the closed type arguments of each instance.
#[derive(Default)]
pub struct ViewContracts {
    views: std::collections::BTreeMap<String, Vec<(usize, bool)>>,
    taken: std::collections::BTreeMap<String, usize>,
}

impl ViewContracts {
    pub fn resolve(mut joined: Module) -> Result<Self, String> {
        let recipes = hirsel_core_layout::compute(&joined.types).map_err(|e| format!("{e:?}"))?;
        let taken = joined
            .functions
            .iter()
            .zip(joined.link_symbols())
            .filter_map(|(f, name)| {
                Some((name, taken_results::private_body(&joined, &recipes, f)?.0))
            })
            .collect();
        specialize_views(&mut joined, &recipes, &ViewImports::new());
        let summaries = projected_summaries(&joined);
        let contracts = joined
            .link_symbols()
            .into_iter()
            .zip(summaries)
            .filter_map(|(symbol, arms)| {
                Some((
                    symbol,
                    arms?
                        .into_iter()
                        .map(|(formal, _, indirect)| (formal, indirect))
                        .collect(),
                ))
            })
            .collect();
        Ok(Self {
            views: contracts,
            taken,
        })
    }

    pub fn imports(&self, module: &Module, symbols: &[String]) -> ViewImports {
        self.bind(&ViewUses::of(module, symbols))
    }

    pub fn bind(&self, uses: &ViewUses) -> ViewImports {
        let views = uses
            .0
            .iter()
            .filter_map(|(id, ty, symbol)| {
                let arms = self
                    .views
                    .get(symbol)?
                    .iter()
                    .map(|&(formal, indirect)| (formal, PlaceTy::Declared(*ty), indirect))
                    .collect();
                Some((*id, arms))
            })
            .collect();
        let taken = uses
            .0
            .iter()
            .filter_map(|(id, _, symbol)| Some((*id, *self.taken.get(symbol)?)))
            .collect();
        ViewImports { views, taken }
    }
}

/// The declarations an independently cached caller must bind again after an edit.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ViewUses(Vec<(FuncId, TypeId, String)>);

impl ViewUses {
    pub fn of(module: &Module, symbols: &[String]) -> Self {
        Self(
            module
                .functions
                .iter()
                .zip(symbols)
                .enumerate()
                .filter_map(|(i, (f, symbol))| {
                    let sig = &module.signatures[f.signature.index()];
                    if f.body.is_some() || !result_contract_candidate(sig) {
                        return None;
                    }
                    Some((FuncId(i as u32), sig.dest?, symbol.clone()))
                })
                .collect(),
        )
    }
}

pub fn specialize(m: &mut Module, recipes: &[RecipeRow]) {
    specialize_unit(m, recipes, &ViewImports::new(), None);
}

pub fn specialize_unit(
    m: &mut Module,
    recipes: &[RecipeRow],
    imported: &ViewImports,
    symbols: Option<&mut Vec<String>>,
) {
    specialize_views(m, recipes, imported);
    taken_results::specialize(m, recipes, imported, symbols);
}

fn specialize_views(m: &mut Module, recipes: &[RecipeRow], imported: &ViewImports) {
    let mut address_taken = HashSet::new();
    for f in &m.functions {
        if let Some(body) = &f.body {
            for inst in &body.insts {
                if let Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } =
                    *inst
                {
                    address_taken.insert(function);
                }
            }
        }
    }
    let is_callable_code = |f: &Function| {
        matches!(
            m.signatures[f.signature.index()].params.first(),
            Some(Param::Value(Ty::Ptr(pt)))
                if matches!(
                    m.pointees.get(pt.index()),
                    Some(Pointee::Env(_) | Pointee::Token(TokenKind::Env))
                ) || matches!(
                    m.pointees.get(pt.index()),
                    Some(Pointee::Place(PlaceTy::Declared(t)))
                        if m.types.get(t.index()).is_some_and(|r| {
                            r.repr == Repr::Scoped && r.name.starts_with("$scoped_env_")
                        })
                )
        )
    };
    let mut plans: Vec<_> = m
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if address_taken.contains(&FuncId(i as u32)) || is_callable_code(f) {
                None
            } else {
                returns(m, recipes, f)
            }
        })
        .collect();
    if imported.views.is_empty() && plans.iter().all(Option::is_none) {
        return;
    }
    let mut signatures = m.signatures.clone();
    let mut pointees = m.pointees.clone();
    let changes = select_signatures(
        &mut signatures,
        &mut pointees,
        &m.functions,
        &plans,
        imported,
    );
    let trial = Trial {
        plans: &plans,
        signatures,
        changes,
    };
    let summaries = infer(m, imported, Some(&trial));
    drop(trial);
    for (i, plan) in plans.iter_mut().enumerate() {
        let dest = m.signatures[m.functions[i].signature.index()]
            .dest
            .map(PlaceTy::Declared);
        if !summaries[i]
            .as_ref()
            .is_some_and(|arms| arms.iter().all(|a| Some(a.1) == dest))
        {
            *plan = None;
        }
    }
    apply(m, &plans, imported);
}

pub(crate) fn check_view_returns(m: &Module, imported: &ViewImports) -> Result<(), String> {
    let summaries = infer(m, imported, None);
    for (i, f) in m.functions.iter().enumerate() {
        let sig = &m.signatures[f.signature.index()];
        if sig.dest.is_none() && !sig.anchors.is_empty() && summaries[i].is_none() {
            return Err(format!(
                "f{i}: return is not a place projected from a result anchor"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
