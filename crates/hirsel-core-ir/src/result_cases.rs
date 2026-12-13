use crate::extent::result_provenance;
use crate::{native_layout::is_result, *};
use hirsel_core_layout::{Fixed, Layout, RecipeRow, case_word};

const OK: u8 = 1;
const ERROR: u8 = 2;
const BOTH: u8 = OK | ERROR;

#[derive(serde::Serialize)]
pub struct ResultCases(Vec<u8>);

impl ResultCases {
    pub fn new(module: &Module, recipes: &[RecipeRow]) -> Self {
        let layouts: Vec<_> = module
            .types
            .iter()
            .zip(recipes)
            .map(|(shape, recipe)| match &recipe.layout {
                Layout::Fixed(layout) if is_result(shape) && layout.tag.is_some() => Some(layout),
                _ => None,
            })
            .collect();
        let mut cases = vec![BOTH; module.functions.len()];
        let mut callers = vec![Vec::new(); module.functions.len()];
        let mut pending = Vec::new();
        let plans: Vec<_> = module
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let sig = &module.signatures[f.signature.index()];
                let ty = sig.dest?;
                let body = f.body.as_ref()?;
                if f.pack_export || !body.parked_returns.is_empty() {
                    return None;
                }
                layouts[ty.index()]?;
                let plan = Places::new(module, body, ty, &layouts)?;
                for call in &body.calls {
                    if let Callee::Direct(callee) = call.callee {
                        callers[callee.index()].push(i);
                    }
                }
                cases[i] = 0;
                pending.push(i);
                Some(plan)
            })
            .collect();
        let mut dispatch = vec![Vec::new(); cases.len()];
        for (&f, variant) in module.step_free.iter().filter(|(_, v)| v.dispatch) {
            dispatch[f.index()].push(variant.body.index());
            dispatch[variant.body.index()].push(f.index());
            callers[f.index()].push(variant.body.index());
            callers[variant.body.index()].push(f.index());
        }
        while let Some(i) = pending.pop() {
            let Some(plan) = &plans[i] else {
                continue;
            };
            let mut next = plan.returns(module, &cases);
            for &other in &dispatch[i] {
                next |= cases[other];
            }
            if next & !cases[i] != 0 {
                cases[i] |= next;
                pending.extend(callers[i].iter().copied());
            }
        }
        Self(cases)
    }

    pub fn project(&self, functions: &[FuncId]) -> Self {
        Self(functions.iter().map(|f| self.0[f.index()]).collect())
    }

    pub fn only_ok(&self, function: FuncId) -> bool {
        self.0[function.index()] == OK
    }
}

#[derive(Clone, Copy)]
struct Access {
    slot: usize,
    whole: bool,
}

struct Places<'a> {
    body: &'a Body,
    addresses: Vec<Option<Access>>,
    slots: Vec<Option<usize>>,
    layouts: Vec<&'a Fixed>,
    dest: usize,
    constants: Vec<Option<u64>>,
}

impl<'a> Places<'a> {
    fn new(
        module: &Module,
        body: &'a Body,
        ty: TypeId,
        layouts: &[Option<&'a Fixed>],
    ) -> Option<Self> {
        let dest = *body
            .blocks
            .first()?
            .params
            .get(&body.pools.values)?
            .first()?;
        if body.edges.iter().any(|edge| edge.target.0 == 0) {
            return None;
        }
        let (from, mut escapes) = result_provenance(body, &module.signatures, dest);
        let n = body.values.len();
        let mut pointers = vec![None; n];
        for inst in &body.insts {
            if let Inst::Pointer { result, address } = *inst {
                pointers[result.index()] = Some(address);
            }
        }
        // A typed payload at or past the tag's end cannot reach it. A
        // projection into a niche's dataful payload can instead overwrite the
        // shared tag word. Raw projections, joins and retyping lose the proof.
        let kinds: Vec<_> = body
            .slots
            .iter()
            .copied()
            .chain([PlaceTy::Declared(ty)])
            .collect();
        let mut addresses = vec![None; body.addresses.len()];
        for (i, address) in body.addresses.iter().enumerate() {
            let roots = &from[n + i];
            let &[root] = roots.as_slice() else {
                for &root in roots {
                    escapes[root as usize] = true;
                }
                continue;
            };
            let root = root as usize;
            let PlaceTy::Declared(ty) = kinds[root] else {
                continue;
            };
            let Some(layout) = layouts[ty.index()] else {
                continue;
            };
            let tag = layout.tag.unwrap();
            let base = if root == body.slots.len() {
                AddressBase::Value(dest)
            } else {
                AddressBase::Slot(SlotId(root as u32))
            };
            match projection(body, &pointers, AddressId(i as u32), base) {
                Some(None) if address.ty == kinds[root] => {
                    addresses[i] = Some(Access {
                        slot: root,
                        whole: true,
                    });
                }
                Some(Some(Step::CaseField { case, field })) => {
                    let Some(offset) = layout
                        .offsets
                        .get(case as usize)
                        .and_then(|fields| fields.get(field as usize))
                    else {
                        escapes[root] = true;
                        continue;
                    };
                    if *offset < tag.offset + tag.width {
                        addresses[i] = Some(Access {
                            slot: root,
                            whole: false,
                        });
                    }
                }
                _ => escapes[root] = true,
            }
        }
        for call in &body.calls {
            let sig = &module.signatures[call.signature.index()];
            let args = call.args.get(&body.pools.args).unwrap();
            for (&arg, param) in args
                .iter()
                .skip(usize::from(sig.dest.is_some()))
                .zip(&sig.params)
            {
                if let (
                    Arg::Address(a),
                    Param::Address {
                        loan: Loan::Mut, ..
                    },
                ) = (arg, param)
                {
                    for &root in &from[n + a.index()] {
                        escapes[root as usize] = true;
                    }
                }
            }
        }
        let mut tracked_layouts = Vec::new();
        let slots: Vec<_> = kinds
            .into_iter()
            .zip(escapes)
            .map(|(kind, escapes)| {
                let PlaceTy::Declared(ty) = kind else {
                    return None;
                };
                let layout = layouts[ty.index()].filter(|_| !escapes)?;
                let id = tracked_layouts.len();
                tracked_layouts.push(layout);
                Some(id)
            })
            .collect();
        let dest = slots[body.slots.len()]?;
        for access in &mut addresses {
            *access = access.and_then(|a| slots[a.slot].map(|slot| Access { slot, ..a }));
        }
        Some(Self {
            body,
            addresses,
            slots,
            layouts: tracked_layouts,
            dest,
            constants: crate::failure::constants(body),
        })
    }

    fn returns(&self, module: &Module, cases: &[u8]) -> u8 {
        let body = self.body;
        let mut entries = vec![None; body.blocks.len()];
        entries[0] = Some(vec![BOTH; self.layouts.len()]);
        let mut pending = vec![BlockId(0)];
        let mut result = 0;
        let mut tags = Vec::new();
        while let Some(block) = pending.pop() {
            let mut state = entries[block.index()].as_ref().unwrap().clone();
            let mut send = |target: BlockId, state: &[u8]| {
                let entry = &mut entries[target.index()];
                if let Some(before) = entry {
                    let mut changed = false;
                    for (slot, &new) in before.iter_mut().zip(state) {
                        changed |= new & !*slot != 0;
                        *slot |= new;
                    }
                    if changed {
                        pending.push(target);
                    }
                } else {
                    *entry = Some(state.to_vec());
                    pending.push(target);
                }
            };
            tags.clear();
            let mut continues = true;
            let access = |a: AddressId| self.addresses[a.index()];
            let at = |a| access(a).filter(|a| a.whole).map(|a| a.slot);
            for inst in body.blocks[block.index()].insts.get(&body.insts).unwrap() {
                let mut written = None;
                match *inst {
                    Inst::SetCase { address, case } => {
                        written = access(address).map(|a| {
                            let tag = self.layouts[a.slot].tag.unwrap();
                            // Setting a niche's dataful case writes no tag. Its
                            // payload must establish the bits before publication.
                            let mask = if a.whole && case_word(&tag, case).is_some() {
                                case_bit(u64::from(case))
                            } else {
                                BOTH
                            };
                            (a.slot, mask)
                        });
                    }
                    Inst::Store { address, .. }
                    | Inst::PutLanes { to: address, .. }
                    | Inst::Drop { address, .. }
                    | Inst::Grow {
                        carrier: address, ..
                    }
                    | Inst::PromoteFrame { carrier: address }
                    | Inst::SeqPush {
                        carrier: address, ..
                    }
                    | Inst::SeqTruncate {
                        carrier: address, ..
                    } => {
                        written = access(address).map(|a| (a.slot, BOTH));
                    }
                    Inst::SeqPop { carrier: a, to: b } | Inst::Exchange { a, b } => {
                        if let Some(b) = access(b) {
                            state[b.slot] = BOTH;
                        }
                        written = access(a).map(|a| (a.slot, BOTH));
                    }
                    Inst::Copy { to, from, len, .. } | Inst::Move { to, from, len } => {
                        written = access(to).map(|a| {
                            let len_ok = match len {
                                CopyLen::Whole => true,
                                CopyLen::Bytes(bytes) => {
                                    self.constants[bytes.index()] == Some(self.layouts[a.slot].size)
                                }
                                CopyLen::Elements(_) => false,
                            };
                            let mask = if a.whole
                                && body.addresses[to.index()].ty == body.addresses[from.index()].ty
                                && len_ok
                            {
                                at(from).map_or(BOTH, |j| state[j])
                            } else {
                                BOTH
                            };
                            (a.slot, mask)
                        });
                    }
                    Inst::Call { call } => {
                        let call = &body.calls[call.index()];
                        let sig = &module.signatures[call.signature.index()];
                        if sig.dest.is_some()
                            && let Some(Arg::Address(address)) =
                                call.args.get(&body.pools.args).unwrap().first()
                            && let Some(a) = access(*address)
                        {
                            let mask = match call.callee {
                                Callee::Direct(f) if a.whole => cases[f.index()],
                                _ => BOTH,
                            };
                            written = Some((a.slot, mask));
                            continues = mask != 0;
                        }
                    }
                    Inst::StorageLive { slot } | Inst::StorageDead { slot } => {
                        written = self.slots[slot.index()].map(|i| (i, BOTH));
                    }
                    Inst::Case { result, address } => {
                        if let Some(i) = at(address) {
                            tags.push((result, state[i]));
                        }
                    }
                    Inst::Compare {
                        result,
                        op: CompareOp::Eq | CompareOp::Ne,
                        left,
                        right,
                    } => {
                        let tag = |v| tags.iter().find(|&&(id, _)| id == v).map(|&(_, mask)| mask);
                        let compared = tag(left)
                            .zip(self.constants[right.index()])
                            .or_else(|| tag(right).zip(self.constants[left.index()]));
                        if let Some((mask, literal)) = compared {
                            let bit = case_bit(literal);
                            let equal = u8::from(mask & bit != 0);
                            let different = u8::from(mask & !bit != 0);
                            let truth = if matches!(
                                inst,
                                Inst::Compare {
                                    op: CompareOp::Eq,
                                    ..
                                }
                            ) {
                                (equal << 1) | different
                            } else {
                                (different << 1) | equal
                            };
                            tags.push((result, truth));
                        }
                    }
                    _ => {}
                }
                if let Some(fail) = inst.fail(body) {
                    if let Some((i, _)) = written {
                        state[i] = BOTH;
                    }
                    send(fail, &state);
                }
                if let Some((i, mask)) = written {
                    state[i] = mask;
                }
                if !continues {
                    break;
                }
            }
            if !continues {
                continue;
            }
            let mut edge = |e: EdgeId| send(body.edges[e.index()].target, &state);
            let mask = |v| {
                tags.iter()
                    .find(|&&(id, _)| id == v)
                    .map_or(BOTH, |&(_, mask)| mask)
            };
            match body.terminators[block.index()] {
                Terminator::Return(_) => {
                    result |= state[self.dest];
                    if result == BOTH {
                        return result;
                    }
                }
                Terminator::Jump(to) => edge(to),
                Terminator::Branch { condition, yes, no } => {
                    let truth = mask(condition);
                    if truth & 2 != 0 {
                        edge(yes);
                    }
                    if truth & 1 != 0 {
                        edge(no);
                    }
                }
                Terminator::Switch {
                    value,
                    arms,
                    otherwise,
                } => {
                    if let Some(&(_, mut left)) = tags.iter().find(|&&(id, _)| id == value) {
                        for arm in arms.get(&body.pools.arms).unwrap() {
                            let bit = case_bit(arm.value);
                            if left & bit != 0 {
                                edge(arm.edge);
                                left &= !bit;
                            }
                        }
                        if left != 0 {
                            edge(otherwise);
                        }
                    } else {
                        for arm in arms.get(&body.pools.arms).unwrap() {
                            edge(arm.edge);
                        }
                        edge(otherwise);
                    }
                }
                Terminator::Raise {
                    cleanup: Some(target),
                    ..
                } => send(target, &state),
                Terminator::Raise { cleanup: None, .. }
                | Terminator::Propagate
                | Terminator::Unreachable => {}
            }
        }
        result
    }
}

fn case_bit(case: u64) -> u8 {
    match case {
        0 => OK,
        1 => ERROR,
        _ => 0,
    }
}

fn projection(
    body: &Body,
    pointers: &[Option<AddressId>],
    mut address: AddressId,
    base: AddressBase,
) -> Option<Option<Step>> {
    let mut first = None;
    for _ in 0..body.addresses.len() {
        let info = &body.addresses[address.index()];
        let steps = info.steps.get(&body.pools.steps)?;
        if !steps.iter().all(|step| {
            matches!(
                step,
                Step::Field(_) | Step::CaseField { .. } | Step::Element(_)
            )
        }) {
            return None;
        }
        first = steps.first().copied().or(first);
        if info.base == base {
            return Some(first);
        }
        address = match info.base {
            AddressBase::Address(parent) => parent,
            AddressBase::Value(v) => pointers[v.index()]?,
            AddressBase::Slot(_) => return None,
        };
    }
    None
}
