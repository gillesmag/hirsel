use super::*;

#[derive(Clone, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SignatureAbi {
    pub params: Vec<bool>,
    pub result: bool,
    pub indirect: bool,
}

pub(crate) fn mut_place(types: &[hirsel_core_layout::Row], id: TypeId) -> PlaceTy {
    let row = &types[id.index()];
    if matches!(row.body, hirsel_core_layout::Body::Variant(_)) {
        return PlaceTy::Declared(id);
    }
    match row.carried {
        Carried::Value(t) => PlaceTy::Value(t),
        Carried::Nothing | Carried::Address => PlaceTy::Declared(id),
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Change {
    Keep,
    Value(Ty, TypeId),
    Place(Ty, Loan),
    Nothing(TypeId),
}

impl SignatureAbi {
    pub(super) fn recorded(&self) -> bool {
        self.result || self.params.contains(&true)
    }

    fn parameter_change(&self, module: &Module, i: usize, param: Param) -> Change {
        let Param::Address {
            place: PlaceTy::Declared(id),
            loan,
        } = param
        else {
            return Change::Keep;
        };
        if self.params.get(i) == Some(&true) {
            match module.types[id.index()].carried {
                Carried::Value(t @ Ty::Vector(_)) if self.indirect => Change::Place(t, loan),
                Carried::Value(t) => Change::Value(t, id),
                Carried::Nothing => Change::Nothing(id),
                Carried::Address => Change::Keep,
            }
        } else if loan == Loan::Mut
            && let PlaceTy::Value(t) = mut_place(&module.types, id)
        {
            Change::Place(t, loan)
        } else {
            Change::Keep
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Plan {
    pub params: Vec<Change>,
    pub result: Change,
}

impl Plan {
    pub(super) fn signature(module: &Module, sig: &mut Signature, abi: &SignatureAbi) -> Self {
        let mut params = Vec::with_capacity(sig.params.len());
        let mut remap = Vec::with_capacity(sig.params.len());
        let mut new_params = Vec::with_capacity(sig.params.len());
        for (i, &param) in sig.params.iter().enumerate() {
            let change = abi.parameter_change(module, i, param);
            params.push(change);
            let mapped = match change {
                Change::Keep => Some(param),
                Change::Value(t, _) => match param {
                    Param::Address { loan, .. } => Some(lent_param(loan, t, &module.pointees)),
                    _ => unreachable!("only an address parameter changes to a value"),
                },
                Change::Place(t, loan) => Some(Param::Address {
                    place: PlaceTy::Value(t),
                    loan,
                }),
                Change::Nothing(_) => None,
            };
            if let Some(p) = mapped {
                let idx = new_params.len() as u32;
                new_params.push(p);
                remap.push(Some(idx));
            } else {
                remap.push(None);
            }
        }
        sig.params = new_params;
        let result = match sig.dest.filter(|_| abi.result) {
            Some(id) => match module.types[id.index()].carried {
                Carried::Value(Ty::Vector(_)) if abi.indirect => Change::Keep,
                Carried::Value(t) => {
                    sig.dest = None;
                    sig.results = vec![Result_::carried(t)];
                    Change::Value(t, id)
                }
                Carried::Nothing => {
                    sig.dest = None;
                    Change::Nothing(id)
                }
                Carried::Address => Change::Keep,
            },
            None => Change::Keep,
        };
        let moved = |k: u32| remap.get(k as usize).copied().flatten();
        let address =
            |k| moved(k).filter(|&j| matches!(sig.params[j as usize], Param::Address { .. }));
        sig.anchors = sig
            .anchors
            .iter()
            .filter_map(|a| {
                let into = match a.into {
                    Held::Input(k) => Held::Input(moved(k)?),
                    Held::Param(k) => Held::Param(address(k)?),
                    Held::Result => {
                        sig.dest?;
                        Held::Result
                    }
                };
                Some(Kept {
                    fields: a.fields.clone(),
                    into,
                    from: match a.from {
                        hirsel_core_ir::KeptFrom::Place(_)
                        | hirsel_core_ir::KeptFrom::RegionOf(_) => a.from.remap(address)?,
                        hirsel_core_ir::KeptFrom::Region(_) => a.from.remap(moved)?,
                    },
                })
            })
            .collect();
        sig.anchors.sort_unstable();
        sig.anchors.dedup();
        Self { params, result }
    }
}

struct Code<'a> {
    body: &'a mut Body,
    insts: Vec<Inst>,
    anchors: Vec<Option<Anchor>>,
    anchor: Option<Anchor>,
}
impl Code<'_> {
    fn emit(&mut self, inst: Inst) {
        self.insts.push(inst);
        self.anchors.push(self.anchor);
    }
    fn value(&mut self, ty: Ty) -> ValueId {
        let id = ValueId(self.body.values.len() as u32);
        self.body.values.push(ty);
        id
    }
    fn address(&mut self, base: AddressBase, steps: &[Step], ty: PlaceTy) -> AddressId {
        let address = AddressId(self.body.addresses.len() as u32);
        let steps = PoolRange::push(&mut self.body.pools.steps, steps.iter().copied());
        self.body.addresses.push(AddressInfo { base, steps, ty });
        self.emit(Inst::Address {
            address,
            fail: None,
        });
        address
    }
    fn field(&mut self, address: AddressId, ty: Ty) -> AddressId {
        if self.body.addresses[address.index()].ty == PlaceTy::Value(ty) {
            address
        } else {
            self.address(AddressBase::Address(address), &[], PlaceTy::Value(ty))
        }
    }
    fn load(&mut self, address: AddressId, ty: Ty) -> ValueId {
        let address = self.field(address, ty);
        let result = self.value(ty);
        self.emit(Inst::Read {
            result,
            address,
            mode: ReadMode::Bits,
        });
        result
    }
    fn store(&mut self, address: AddressId, value: ValueId) {
        let address = self.field(address, self.body.values[value.index()]);
        self.emit(Inst::Store { address, value });
    }
    fn local(&mut self, row: TypeId, pointer: ValueId) -> AddressId {
        let slot = SlotId(self.body.slots.len() as u32);
        self.body.slots.push(PlaceTy::Declared(row));
        self.emit(Inst::StorageLive { slot });
        let address = self.address(AddressBase::Slot(slot), &[], PlaceTy::Declared(row));
        self.emit(Inst::Pointer {
            result: pointer,
            address,
        });
        address
    }
}

pub(super) struct CallPlan {
    pub(super) signature: SigId,
    pub(super) conversion: Plan,
}
impl CallPlan {
    pub(super) fn fixed(module: &Module, signature: SigId) -> Self {
        Self {
            signature,
            conversion: Plan::keep(&module.signatures[signature.index()]),
        }
    }
}

pub(super) fn rewrite(
    module: &mut Module,
    recipes: &[RecipeRow],
    body: &mut Body,
    old_signature: SigId,
    own: &Plan,
    old_calls: &[CallPlan],
    numeric_sites: &[NumericSite],
) -> Result<(), &'static str> {
    let unchanged = !own.changed() && old_calls.iter().all(|call| !call.conversion.changed());
    let dest = convert(module, body, old_signature, own, old_calls);
    numeric::inline(module, body, numeric_sites)?;
    // A closed slot cleanup query is a layout constant; a separately compiled
    // own finalizer must not call out for its value.
    for inst in &mut body.insts {
        let Inst::Call { call } = *inst else { continue };
        let site = &body.calls[call.index()];
        let Callee::Direct(f) = site.callee else {
            continue;
        };
        let key = &module.instances[module.functions[f.index()].instance.index()];
        if let Some((key_glue::KeyOp::NeedsDrop, ty)) = key_glue::KeyOp::of(key) {
            *inst = Inst::Const {
                result: site.results.get(&body.pools.values).unwrap()[0],
                bits: u64::from(recipes[ty.index()].drop.is_some()),
            };
        }
    }
    key_glue::inline_ordered(module, body);
    let scalar_place = |p| matches!(p, PlaceTy::Declared(_)) && place_scalar(module, p).is_some();
    let needs_places = body.slots.iter().any(|&p| scalar_place(p))
        || body.insts.iter().any(|inst| match inst {
            Inst::Drop { ty, .. } => {
                recipes[ty.index()].drop.is_none() || scalar_place(PlaceTy::Declared(*ty))
            }
            Inst::Copy { to, from, .. }
            | Inst::Move { to, from, .. }
            | Inst::Exchange { a: to, b: from }
            | Inst::SeqPush { carrier: to, from }
            | Inst::SeqPop { carrier: from, to } => {
                scalar_place(body.addresses[to.index()].ty)
                    || scalar_place(body.addresses[from.index()].ty)
            }
            Inst::Pointer { address, .. } => scalar_place(body.addresses[address.index()].ty),
            Inst::PromoteFrame { carrier } => scalar_place(body.addresses[carrier.index()].ty),
            _ => false,
        });
    body.fold_zero_size_branches(|ty| {
        hirsel_core_ir::LayoutQuery::HeldSize(ty).native(&module.types, recipes) == 0
    });
    if unchanged && !needs_places {
        remap::calls(body);
    } else {
        promote(module, recipes, body, dest);
    }
    Ok(())
}

impl Plan {
    fn changed(&self) -> bool {
        !matches!(self.result, Change::Keep)
            || self.params.iter().any(|p| !matches!(p, Change::Keep))
    }
    fn keep(sig: &Signature) -> Self {
        Self {
            params: vec![Change::Keep; sig.params.len()],
            result: Change::Keep,
        }
    }
}

pub(super) fn seal<T>(
    module: &mut Module,
    abis: &[SignatureAbi],
    skip: &std::collections::BTreeSet<FuncId>,
    rigid: &std::collections::BTreeMap<TypeId, T>,
) {
    crate::cost_scope!("phase", "body seal");
    let mut plans: HashMap<SigId, Plan> = HashMap::default();
    let mut sealed = HashMap::default();
    let by_address = |t: TypeId| matches!(module.types[t.index()].carried, Carried::Address);
    for (i, abi) in abis.iter().enumerate().filter(|(_, abi)| abi.recorded()) {
        let id = SigId(i as u32);
        let sig = &module.signatures[id.index()];
        if !sig
            .params
            .iter()
            .enumerate()
            .any(|(i, &p)| !matches!(abi.parameter_change(module, i, p), Change::Keep))
            && !sig.dest.is_some_and(|t| abi.result && !by_address(t))
        {
            continue;
        }
        let mut rows = sig.params.iter().filter_map(|p| p.row());
        if rows.any(|t| rigid.contains_key(&t)) || sig.dest.is_some_and(|t| rigid.contains_key(&t))
        {
            continue;
        }
        let mut sig = sig.clone();
        let plan = Plan::signature(module, &mut sig, abi);
        if plan.changed() {
            plans.insert(id, plan);
            sealed.insert(id, sig);
        }
    }
    if plans.is_empty() {
        return;
    }
    let renamed: HashMap<SigId, SigId> = sealed
        .into_iter()
        .map(|(old, sig)| {
            let id = match module.signatures.iter().position(|s| *s == sig) {
                Some(i) => SigId(i as u32),
                None => {
                    module.signatures.push(sig);
                    SigId(module.signatures.len() as u32 - 1)
                }
            };
            (old, id)
        })
        .collect();
    struct RenameSigs<'a>(&'a HashMap<SigId, SigId>);
    impl hirsel_core_layout::RefMap for RenameSigs<'_> {
        fn ty(&mut self, id: TypeRef) -> TypeRef {
            id
        }
        fn sig(&mut self, id: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
            self.0
                .get(&SigId(id.0))
                .map_or(id, |&new| hirsel_core_layout::SigRef(new.0))
        }
        fn pointee(&mut self, pt: hirsel_core_layout::PtRef) -> hirsel_core_layout::PtRef {
            pt
        }
    }
    let mut rename_sigs = RenameSigs(&renamed);
    for row in &mut module.types {
        if row.names_sig() {
            std::sync::Arc::make_mut(row).map_refs(&mut rename_sigs);
        }
    }
    for pt in &mut module.pointees {
        pt.map_refs(&mut rename_sigs);
    }
    for row in &mut module.statics {
        if let hirsel_core_ir::Static::Computed { ty, .. } = row {
            ty.map_refs(&mut rename_sigs);
        }
    }
    for f in 0..module.functions.len() {
        if skip.contains(&FuncId(f as u32)) {
            continue;
        }
        let own = module.functions[f].signature;
        if let Some(mut body) = module.functions[f].body.take() {
            let old_calls = body
                .calls
                .iter()
                .map(|call| {
                    if matches!(call.callee, Callee::Runtime(_)) {
                        CallPlan::fixed(module, call.signature)
                    } else {
                        CallPlan {
                            signature: call.signature,
                            conversion: plans.get(&call.signature).cloned().unwrap_or_else(|| {
                                Plan::keep(&module.signatures[call.signature.index()])
                            }),
                        }
                    }
                })
                .collect::<Vec<_>>();
            let own_plan = plans
                .get(&own)
                .cloned()
                .unwrap_or_else(|| Plan::keep(&module.signatures[own.index()]));
            if own_plan.changed() || old_calls.iter().any(|call| call.conversion.changed()) {
                convert(module, &mut body, own, &own_plan, &old_calls);
                for call in &mut body.calls {
                    if !matches!(call.callee, Callee::Runtime(_))
                        && let Some(&id) = renamed.get(&call.signature)
                    {
                        call.signature = id;
                    }
                }
            }
            for inst in &mut body.insts {
                match inst {
                    Inst::LayoutConst { query, .. } => query.map_refs(&mut rename_sigs),
                    Inst::Alloc {
                        kind: AllocKind::Own { edge },
                        ..
                    } => {
                        if edge.names_sig() {
                            std::sync::Arc::make_mut(edge).map_refs(&mut rename_sigs);
                        }
                    }
                    _ => {}
                }
            }
            module.functions[f].body = Some(body);
        }
        if let Some(&id) = renamed.get(&own) {
            module.functions[f].signature = id;
        }
    }
}

fn convert(
    module: &mut Module,
    body: &mut Body,
    old_signature: SigId,
    own: &Plan,
    old_calls: &[CallPlan],
) -> Option<SlotId> {
    if !own.changed() && old_calls.iter().all(|call| !call.conversion.changed()) {
        return None;
    }
    let old = std::mem::take(&mut body.insts);
    let old_anchors = std::mem::take(&mut body.inst_anchors);
    let entry = body.blocks[0]
        .params
        .get(&body.pools.values)
        .unwrap()
        .to_vec();
    let original_dest = module.signatures[old_signature.index()].dest;
    let mut c = Code {
        body,
        insts: Vec::with_capacity(old.len()),
        anchors: Vec::with_capacity(old.len()),
        anchor: None,
    };
    let mut params = Vec::with_capacity(entry.len());
    let mut index = usize::from(original_dest.is_some());
    let scalar_dest = match own.result {
        Change::Place(..) => unreachable!("a result is never lent"),
        Change::Keep => {
            if original_dest.is_some() {
                params.push(entry[0]);
            }
            None
        }
        Change::Nothing(row) => {
            c.local(row, entry[0]);
            None
        }
        Change::Value(t, row) => Some((c.local(row, entry[0]), t)),
    };
    let mut placed_vals: Vec<(ValueId, Ty, hirsel_core_layout::PtRef)> = Vec::new();
    for change in &own.params {
        let old_value = entry[index];
        index += 1;
        match *change {
            Change::Keep => params.push(old_value),
            Change::Place(t, _) => {
                let pt = Pointee::Place(PlaceTy::Value(t));
                let id = match module.pointees.iter().position(|p| *p == pt) {
                    Some(i) => hirsel_core_layout::PtRef(i as u32),
                    None => {
                        let i = hirsel_core_layout::PtRef(module.pointees.len() as u32);
                        module.pointees.push(pt);
                        i
                    }
                };
                c.body.values[old_value.index()] = Ty::Ptr(id);
                placed_vals.push((old_value, t, id));
                params.push(old_value);
            }
            Change::Nothing(row) => {
                c.local(row, old_value);
            }
            Change::Value(t, row) => {
                let value = c.value(t);
                params.push(value);
                let at = c.local(row, old_value);
                c.store(at, value);
            }
        }
    }
    if !placed_vals.is_empty() {
        let mut val_place: Vec<Option<(Ty, hirsel_core_layout::PtRef)>> =
            vec![None; c.body.values.len()];
        let mut addr_place: Vec<Option<(Ty, hirsel_core_layout::PtRef)>> =
            vec![None; c.body.addresses.len()];
        for (v, t, pt) in placed_vals {
            val_place[v.index()] = Some((t, pt));
        }
        loop {
            let mut changed = false;
            for i in 0..c.body.addresses.len() {
                if addr_place[i].is_some() {
                    continue;
                }
                let info = c.body.addresses[i].clone();
                let parent = match info.base {
                    AddressBase::Value(v) => val_place.get(v.index()).copied().flatten(),
                    AddressBase::Address(a) => addr_place.get(a.index()).copied().flatten(),
                    AddressBase::Slot(_) => None,
                };
                let Some((t, pt)) = parent else { continue };
                let steps = info.steps.get(&c.body.pools.steps).unwrap();
                let unwrap_fields = steps.iter().all(|s| matches!(s, Step::Field(0)));
                if unwrap_fields && place_scalar(module, info.ty) == Some(t) {
                    c.body.addresses[i].ty = PlaceTy::Value(t);
                    c.body.addresses[i].steps = PoolRange::EMPTY;
                    addr_place[i] = Some((t, pt));
                    changed = true;
                }
            }
            for inst in &old {
                if let Inst::Pointer { result, address } = *inst
                    && val_place[result.index()].is_none()
                    && let Some((t, pt)) = addr_place[address.index()]
                {
                    c.body.values[result.index()] = Ty::Ptr(pt);
                    val_place[result.index()] = Some((t, pt));
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }
    c.body.blocks[0].params = PoolRange::push(&mut c.body.pools.values, params);
    for bi in 0..c.body.blocks.len() {
        let range = c.body.blocks[bi].insts;
        let start = if bi == 0 { 0 } else { c.insts.len() as u32 };
        for i in range.start as usize..(range.start + range.len) as usize {
            c.anchor = old_anchors[i];
            if let Inst::Call { call } = old[i] {
                let plan = &old_calls[call.index()].conversion;
                let site = c.body.calls[call.index()].clone();
                let args = site.args.get(&c.body.pools.args).unwrap().to_vec();
                let old_sig = &module.signatures[old_calls[call.index()].signature.index()];
                let mut k = usize::from(old_sig.dest.is_some());
                let mut passed = Vec::with_capacity(args.len());
                let mut spills = Vec::new();
                let output = match plan.result {
                    Change::Place(..) => unreachable!("a result is never lent"),
                    Change::Keep => {
                        if old_sig.dest.is_some() {
                            passed.push(args[0]);
                        }
                        None
                    }
                    Change::Nothing(_) => None,
                    Change::Value(t, _) => {
                        let Arg::Address(at) = args[0] else {
                            unreachable!(
                                "scalar result conversion starts from a destination-passing signature"
                            )
                        };
                        let v = c.value(t);
                        Some((at, v))
                    }
                };
                let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
                for (pi, change) in plan.params.iter().enumerate().skip(skip) {
                    let arg = args[k];
                    k += 1;
                    match *change {
                        Change::Keep => {
                            if let Arg::Address(at) = arg
                                && let Some(Param::Address {
                                    place: PlaceTy::Declared(row),
                                    loan: Loan::View,
                                }) = old_sig.params.get(pi).copied()
                                && let Some(t) = place_scalar(module, PlaceTy::Declared(row))
                                && c.body.addresses[at.index()].ty == PlaceTy::Value(t)
                            {
                                let value = c.load(at, t);
                                let slot = SlotId(c.body.slots.len() as u32);
                                c.body.slots.push(PlaceTy::Declared(row));
                                c.emit(Inst::StorageLive { slot });
                                let tmp =
                                    c.address(AddressBase::Slot(slot), &[], PlaceTy::Declared(row));
                                c.store(tmp, value);
                                spills.push(slot);
                                passed.push(Arg::Address(tmp));
                            } else {
                                passed.push(arg);
                            }
                        }
                        Change::Place(t, _) => {
                            let Arg::Address(at) = arg else {
                                unreachable!(
                                    "place conversion applies only to original address parameters"
                                )
                            };
                            passed.push(Arg::Address(c.field(at, t)));
                        }
                        Change::Nothing(_) => {}
                        Change::Value(t, _) => {
                            let Arg::Address(at) = arg else {
                                unreachable!(
                                    "scalar argument conversion applies only to original address parameters"
                                )
                            };
                            passed.push(Arg::Value(c.load(at, t)));
                        }
                    }
                }
                c.body.calls[call.index()].args = PoolRange::push(&mut c.body.pools.args, passed);
                if let Some((_, value)) = output {
                    c.body.calls[call.index()].results =
                        PoolRange::push(&mut c.body.pools.values, [value]);
                }
                c.emit(old[i].clone());
                for slot in spills {
                    c.emit(Inst::StorageDead { slot });
                }
                if let Some((address, value)) = output {
                    c.store(address, value);
                }
            } else if let Inst::Store { address, value } = old[i]
                && let PlaceTy::Value(Ty::Ptr(field)) = c.body.addresses[address.index()].ty
                && c.body.values[value.index()] != Ty::Ptr(field)
                && let Some(&Pointee::Place(place)) = module.pointees.get(field.index())
            {
                let at = c.address(AddressBase::Value(value), &[], place);
                let pointer = c.value(Ty::Ptr(field));
                c.emit(Inst::Pointer {
                    result: pointer,
                    address: at,
                });
                c.emit(Inst::Store {
                    address,
                    value: pointer,
                });
            } else {
                c.emit(old[i].clone());
            }
        }
        if matches!(c.body.terminators[bi], Terminator::Return(_))
            && let Some((address, t)) = scalar_dest
        {
            c.anchor = c.body.blocks[bi].anchor;
            let value = c.load(address, t);
            c.body.terminators[bi] =
                Terminator::Return(PoolRange::push(&mut c.body.pools.values, [value]));
        }
        c.body.blocks[bi].insts = PoolRange::new(start, c.insts.len() as u32 - start);
    }
    let dest = scalar_dest.map(
        |(address, _)| match c.body.addresses[address.index()].base {
            AddressBase::Slot(s) => s,
            _ => unreachable!("the result address was constructed from its newly allocated slot"),
        },
    );
    c.body.insts = c.insts;
    c.body.inst_anchors = c.anchors;
    dest
}

fn place_scalar(module: &Module, place: PlaceTy) -> Option<Ty> {
    match place {
        PlaceTy::Value(t) => Some(t),
        PlaceTy::Declared(row) => {
            let shape = &module.types[row.index()];
            let Carried::Value(t) = shape.carried else {
                return None;
            };
            match &shape.body {
                hirsel_core_layout::Body::Record(_) => Some(t),
                hirsel_core_layout::Body::Variant(cases)
                    if cases.iter().all(|c| c.fields.is_empty()) =>
                {
                    Some(t)
                }
                _ => None,
            }
        }
    }
}
fn width(t: Ty) -> u64 {
    match t {
        Ty::Scalar(s) => s.size(),
        Ty::Ptr(_) => hirsel_core_layout::POINTER,
        Ty::Vector(v) => v.size(),
    }
}

mod places;
mod remap;
mod views;
use places::promote;
use remap::{compact, values};
use views::{scalar_copies, scalar_views};

mod numeric;
pub use numeric::Site as NumericSite;

pub(super) fn finish_closed(module: &Module, body: &mut Body, has_work_code: bool) {
    if key_glue::inline_ordered(module, body) || has_work_code {
        let aliases = (0..body.values.len())
            .map(|v| ValueId(v as u32))
            .collect::<Vec<_>>();
        let dead = vec![false; body.values.len()];
        let promoted = vec![false; body.slots.len()];
        compact(module, body, &aliases, &dead, &promoted, false);
    }
}
