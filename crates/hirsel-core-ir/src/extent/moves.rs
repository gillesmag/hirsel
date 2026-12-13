use super::*;
use hirsel_core_layout::{Layout, RecipeRow, Repr};
use std::borrow::Cow;

pub const MOVE_BYTES: u64 = native_layout::REGISTER_RECORD_BYTES;

pub fn forward_moves<'a>(mut module: Cow<'a, Module>, recipes: &[RecipeRow]) -> Cow<'a, Module> {
    for index in 0..module.functions.len() {
        let f = &module.functions[index];
        let Some(body) = &f.body else {
            continue;
        };
        let sig = &module.signatures[f.signature.index()];
        if let Some(rewritten) = forward_body(&module, recipes, sig, body) {
            module.to_mut().functions[index].body = Some(rewritten);
        }
    }
    module
}

pub(super) fn forward_body(
    m: &Module,
    recipes: &[RecipeRow],
    sig: &Signature,
    body: &Body,
) -> Option<Body> {
    let mut out: Option<Body> = None;
    loop {
        let b = out.as_ref().unwrap_or(body);
        let take_homes = take_param_homes(m, recipes, sig, b);
        let merges = round(m, recipes, b, &take_homes);
        if merges.is_empty() {
            break;
        }
        let mut next = b.clone();
        apply(&mut next, &merges, &take_homes);
        out = Some(next);
    }
    if let Some(b) = &mut out {
        compact(b);
    }
    out
}

fn take_param_homes(
    m: &Module,
    recipes: &[RecipeRow],
    sig: &Signature,
    b: &Body,
) -> Vec<(ValueId, TypeId, u64)> {
    let Some(entry) = b.blocks.first() else {
        return vec![];
    };
    if !predecessors(b)[0].is_empty() {
        return vec![];
    }
    let Some(params) = entry.params.get(&b.pools.values) else {
        return vec![];
    };
    let mut out = Vec::new();
    for (&value, param) in params[usize::from(sig.dest.is_some())..]
        .iter()
        .zip(&sig.params)
    {
        if let Param::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::Take,
        } = *param
            && matches!(m.types[ty.index()].repr, Repr::Own)
            && !recipes[ty.index()].plain
            && let Layout::Fixed(f) = &recipes[ty.index()].layout
            && f.size > MOVE_BYTES
        {
            out.push((value, ty, f.size));
        }
    }
    out
}

struct Merge {
    slot: usize,
    home: usize,
    path: Vec<Step>,
    copy: usize,
}

#[derive(Clone)]
struct Root {
    slot: usize,
    path: Vec<Step>,
    exact: bool,
}

struct Access {
    slot: usize,
    path: Vec<Step>,
    write: bool,
    kill: bool,
    begin: bool,
}

fn overlap(x: &[Step], y: &[Step]) -> bool {
    for (a, b) in x.iter().zip(y) {
        if a != b {
            return match (*a, *b) {
                (Step::Field(_), Step::Field(_)) => false,
                (Step::CaseField { case: p, .. }, Step::CaseField { case: q, .. }) => p != q,
                _ => true,
            };
        }
    }
    true
}

fn fixed_size(m: &Module, recipes: &[RecipeRow], ty: PlaceTy) -> Option<u64> {
    let PlaceTy::Declared(t) = ty else {
        return None;
    };
    if !matches!(m.types[t.index()].repr, Repr::Own | Repr::Scoped) {
        return None;
    }
    match &recipes[t.index()].layout {
        Layout::Fixed(f) => Some(f.size),
        _ => None,
    }
}

fn row_at(m: &Module, ty: PlaceTy, path: &[Step]) -> Option<TypeId> {
    let PlaceTy::Declared(mut t) = ty else {
        return None;
    };
    for step in path {
        let (case, field) = match *step {
            Step::Field(field) => (None, field),
            Step::CaseField { case, field } => (Some(case), field),
            _ => return None,
        };
        let row = m.types.get(t.index())?;
        if !matches!(row.repr, Repr::Own | Repr::Scoped) {
            return None;
        }
        match &row.fields(case)?.get(field as usize)?.ty {
            hirsel_core_layout::FieldTy::Inline(inner) => t = TypeId(inner.0),
            _ => return None,
        }
    }
    Some(t)
}

fn roots(b: &Body, take_homes: &[(ValueId, TypeId, u64)]) -> Vec<Option<Root>> {
    let k = b.slots.len();
    let mut pointers = vec![None; b.values.len()];
    for inst in &b.insts {
        if let Inst::Pointer { result, address } = *inst {
            pointers[result.index()] = Some(address.index());
        }
    }
    let mut done = vec![false; b.addresses.len()];
    let mut out: Vec<Option<Root>> = vec![None; b.addresses.len()];
    let mut progress = true;
    while progress {
        progress = false;
        for (i, info) in b.addresses.iter().enumerate() {
            if done[i] {
                continue;
            }
            let base = match info.base {
                AddressBase::Slot(s) => Some(Root {
                    slot: s.index(),
                    path: vec![],
                    exact: true,
                }),
                AddressBase::Address(x) if done[x.index()] => out[x.index()].clone(),
                AddressBase::Value(v) => {
                    if let Some(idx) = take_homes.iter().position(|(param, _, _)| *param == v) {
                        let expected = PlaceTy::Declared(take_homes[idx].1);
                        Some(Root {
                            slot: k + idx,
                            path: vec![],
                            exact: info.steps.len != 0 || info.ty == expected,
                        })
                    } else {
                        match pointers[v.index()] {
                            Some(x) if done[x] => out[x].clone().map(|mut r| {
                                r.exact &= info.steps.len == 0 || b.addresses[x].ty == info.ty;
                                r
                            }),
                            Some(_) => continue,
                            None => None,
                        }
                    }
                }
                AddressBase::Address(_) => continue,
            };
            out[i] = base.map(|mut r| {
                if r.exact {
                    for step in info.steps.get(&b.pools.steps).unwrap_or_default() {
                        if matches!(step, Step::Field(_) | Step::CaseField { .. }) {
                            r.path.push(*step);
                        } else {
                            r.exact = false;
                            break;
                        }
                    }
                }
                r
            });
            done[i] = true;
            progress = true;
        }
    }
    out
}

struct Flow {
    base: Vec<usize>,
    lens: Vec<usize>,
    succ: Vec<Vec<usize>>,
    fail: Vec<Option<usize>>,
    points: usize,
}

fn flow(b: &Body) -> Flow {
    let mut base = Vec::with_capacity(b.blocks.len());
    let mut lens = Vec::with_capacity(b.blocks.len());
    let mut points = 0;
    for blk in &b.blocks {
        base.push(points);
        lens.push(blk.insts.len as usize);
        points += blk.insts.len as usize + 1;
    }
    let mut fail = vec![None; points];
    for (bi, blk) in b.blocks.iter().enumerate() {
        for (j, inst) in blk
            .insts
            .get(&b.insts)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            fail[base[bi] + j] = inst.fail(b).map(|f| f.index());
        }
    }
    Flow {
        succ: (0..b.blocks.len()).map(|bi| targets(b, bi)).collect(),
        base,
        lens,
        fail,
        points,
    }
}

fn needed_after(f: &Flow, accesses: &[Vec<Access>], slot: usize, path: &[Step]) -> Vec<bool> {
    let effect: Vec<u8> = accesses
        .iter()
        .map(|at| {
            let mut e = 0;
            for a in at
                .iter()
                .filter(|a| a.slot == slot && overlap(&a.path, path))
            {
                if a.kill && path.starts_with(&a.path) {
                    e = e.max(2);
                } else {
                    return 1;
                }
            }
            e
        })
        .collect();
    let nb = f.base.len();
    let mut entry = vec![false; nb];
    let mut after = vec![false; f.points];
    let mut changed = true;
    while changed {
        changed = false;
        for bi in (0..nb).rev() {
            let mut state = f.succ[bi].iter().any(|&t| entry[t]);
            let term = f.base[bi] + f.lens[bi];
            after[term] = state;
            state |= effect[term] == 1;
            for p in (f.base[bi]..term).rev() {
                let failed = f.fail[p].is_some_and(|t| entry[t]);
                after[p] = state || failed;
                state = match effect[p] {
                    1 => true,
                    2 => false,
                    _ => state,
                } || failed;
            }
            if state != entry[bi] {
                entry[bi] = state;
                changed = true;
            }
        }
    }
    after
}

fn begun_before(b: &Body, f: &Flow, slot: usize) -> Vec<bool> {
    let nb = f.base.len();
    let first: Vec<Option<usize>> = b
        .blocks
        .iter()
        .map(|blk| {
            blk.insts
                .get(&b.insts)
                .unwrap_or_default()
                .iter()
                .position(|i| matches!(*i, Inst::StorageLive { slot: s } if s.index() == slot))
        })
        .collect();
    let preds = predecessors(b);
    let mut entry = vec![true; nb];
    entry[0] = false;
    let mut changed = true;
    while changed {
        changed = false;
        for bi in 1..nb {
            let all = preds[bi].iter().all(|&(p, ran)| {
                entry[p as usize] || first[p as usize].is_some_and(|j| j < ran as usize)
            });
            if entry[bi] && !all {
                entry[bi] = false;
                changed = true;
            }
        }
    }
    let mut out = vec![false; f.points];
    for bi in 0..nb {
        for j in 0..=f.lens[bi] {
            out[f.base[bi] + j] = entry[bi] || first[bi].is_some_and(|k| k < j);
        }
    }
    out
}

fn round(
    m: &Module,
    recipes: &[RecipeRow],
    b: &Body,
    take_homes: &[(ValueId, TypeId, u64)],
) -> Vec<Merge> {
    let k = b.slots.len();
    let total = k + take_homes.len();
    let mut sizes: Vec<Option<u64>> = b
        .slots
        .iter()
        .map(|&t| fixed_size(m, recipes, t).filter(|&s| s > MOVE_BYTES))
        .collect();
    sizes.extend(take_homes.iter().map(|&(_, _, s)| Some(s)));
    if !sizes[..k].iter().any(Option::is_some)
        || sizes.iter().filter(|s| s.is_some()).count() < 2
        || !b.insts.iter().any(|i| matches!(i, Inst::Copy { .. }))
    {
        return vec![];
    }
    let mut constants = failure::constants(b);
    for inst in &b.insts {
        if let Inst::LayoutConst {
            result,
            query: LayoutQuery::HeldSize(t),
        } = *inst
        {
            constants[result.index()] = Some(LayoutQuery::HeldSize(t).native(&m.types, recipes));
        }
    }
    let roots = roots(b, take_homes);
    let f = flow(b);
    let slot_ty = |s: usize| {
        if s < k {
            b.slots[s]
        } else {
            PlaceTy::Declared(take_homes[s - k].1)
        }
    };
    let mut copies = vec![];
    for (bi, blk) in b.blocks.iter().enumerate() {
        for (j, inst) in blk
            .insts
            .get(&b.insts)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            let Inst::Copy { to, from, len, .. } = *inst else {
                continue;
            };
            let (Some(dst), Some(src)) = (&roots[to.index()], &roots[from.index()]) else {
                continue;
            };
            if !dst.exact || !src.exact || dst.slot == src.slot {
                continue;
            }
            let ty = b.addresses[to.index()].ty;
            if b.addresses[from.index()].ty != ty {
                continue;
            }
            let (slot, home) = if dst.slot < k && dst.path.is_empty() && b.slots[dst.slot] == ty {
                (dst, src)
            } else if src.slot < k && src.path.is_empty() && b.slots[src.slot] == ty {
                (src, dst)
            } else {
                continue;
            };
            let len_matches = match len {
                CopyLen::Whole => true,
                CopyLen::Bytes(bytes) => constants[bytes.index()] == sizes[slot.slot],
                CopyLen::Elements(_) => false,
            };
            if sizes[slot.slot].is_none()
                || sizes[home.slot].is_none()
                || row_at(m, slot_ty(home.slot), &home.path).map(PlaceTy::Declared) != Some(ty)
                || !len_matches
            {
                continue;
            }
            copies.push((
                slot.slot,
                home.slot,
                home.path.clone(),
                f.base[bi] + j,
                blk.insts.start as usize + j,
            ));
        }
    }
    if copies.is_empty() {
        return vec![];
    }
    let take_values: Vec<ValueId> = take_homes.iter().map(|&(v, _, _)| v).collect();
    let from = provenance_with_formals(b, &m.signatures, &take_values);
    let escapes = escaping(b, &m.signatures, &from, Loans::Typed, take_homes.len());
    let anchored = anchored(b, &m.signatures, &from, total);
    let mut private: Vec<bool> = (0..total)
        .map(|s| sizes[s].is_some() && !escapes[s] && !anchored[s])
        .collect();
    for address in b.frame_obligations() {
        if let Some(r) = &roots[address.index()] {
            private[r.slot] = false;
        }
        for &s in &from[b.values.len() + address.index()] {
            private[s as usize] = false;
        }
    }
    copies.retain(|c| private[c.0] && private[c.1]);
    if copies.is_empty() {
        return vec![];
    }
    let accesses = accesses(m, recipes, b, &f, &roots, &from, &private, &constants);
    let mut busy = vec![false; total];
    let mut merges = vec![];
    for (slot, home, path, point, copy) in copies {
        if busy[slot] || busy[home] {
            continue;
        }
        let slot_needed = needed_after(&f, &accesses, slot, &[]);
        let home_needed = needed_after(&f, &accesses, home, &path);
        let begun = if home < k {
            begun_before(b, &f, home)
        } else {
            vec![true; f.points]
        };
        let sound = (0..f.points).all(|p| {
            let (mut slot_any, mut slot_write, mut home_any, mut home_write) =
                (false, false, false, false);
            for a in &accesses[p] {
                if a.slot == slot && !a.begin {
                    slot_any = true;
                    slot_write |= a.write;
                } else if a.slot == home && overlap(&a.path, &path) {
                    home_any = true;
                    home_write |= a.write;
                }
            }
            if slot_any && !begun[p] {
                return false;
            }
            p == point
                || !(slot_any && home_any && (slot_write || home_write)
                    || slot_write && home_needed[p]
                    || home_write && slot_needed[p])
        });
        if sound {
            busy[slot] = true;
            busy[home] = true;
            merges.push(Merge {
                slot,
                home,
                path,
                copy,
            });
        }
    }
    merges
}

fn anchored(b: &Body, signatures: &[Signature], from: &[Vec<u32>], total: usize) -> Vec<bool> {
    let mut out = vec![false; total];
    for site in &b.calls {
        let Some(g) = signatures.get(site.signature.index()) else {
            continue;
        };
        let dest = usize::from(g.dest.is_some());
        let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
        let args = site.args.get(&b.pools.args).unwrap_or_default();
        for (i, (arg, param)) in args[dest.min(args.len())..]
            .iter()
            .zip(g.params.get(skip..).unwrap_or_default())
            .enumerate()
        {
            if let (
                Arg::Address(x),
                Param::Address {
                    loan: Loan::View, ..
                },
            ) = (*arg, param)
                && (g.returns_pointer() || g.result_keeps(i + skip))
            {
                for &s in &from[b.values.len() + x.index()] {
                    out[s as usize] = true;
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn accesses(
    m: &Module,
    recipes: &[RecipeRow],
    b: &Body,
    f: &Flow,
    roots: &[Option<Root>],
    from: &[Vec<u32>],
    private: &[bool],
    constants: &[Option<u64>],
) -> Vec<Vec<Access>> {
    let n = b.values.len();
    let mut out: Vec<Vec<Access>> = (0..f.points).map(|_| vec![]).collect();
    let note = |at: &mut Vec<Access>, name: usize, write: bool, kill: bool| {
        if name >= n
            && let Some(r) = &roots[name - n]
        {
            if private[r.slot] {
                at.push(Access {
                    slot: r.slot,
                    path: r.path.clone(),
                    write,
                    kill: kill && r.exact,
                    begin: false,
                });
            }
            return;
        }
        for &s in &from[name] {
            if private[s as usize] {
                at.push(Access {
                    slot: s as usize,
                    path: vec![],
                    write: write || name < n,
                    kill: false,
                    begin: false,
                });
            }
        }
    };
    for (bi, blk) in b.blocks.iter().enumerate() {
        let insts = blk.insts.get(&b.insts).unwrap_or_default();
        for (j, inst) in insts.iter().enumerate() {
            let at = &mut out[f.base[bi] + j];
            match *inst {
                Inst::StorageLive { slot } => {
                    if private[slot.index()] {
                        at.push(Access {
                            slot: slot.index(),
                            path: vec![],
                            write: true,
                            kill: true,
                            begin: true,
                        });
                    }
                }
                Inst::StorageDead { .. } | Inst::Pointer { .. } => {}
                Inst::Address { address, .. } => {
                    let steps = b.addresses[address.index()].steps;
                    if steps
                        .get(&b.pools.steps)
                        .unwrap_or_default()
                        .contains(&Step::Deref)
                    {
                        note(at, n + address.index(), false, false);
                    }
                }
                Inst::Call { call } => {
                    let site = &b.calls[call.index()];
                    let sig = m.signatures.get(site.signature.index());
                    let dest = usize::from(sig.is_some_and(|g| g.dest.is_some()));
                    let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
                    let args = site.args.get(&b.pools.args).unwrap_or_default();
                    let views: Vec<usize> = args
                        .iter()
                        .enumerate()
                        .filter_map(|(i, arg)| match *arg {
                            Arg::Address(x)
                                if i >= dest
                                    && matches!(
                                        sig.and_then(|g| g.params.get(i - dest + skip)),
                                        Some(Param::Address {
                                            loan: Loan::View,
                                            ..
                                        })
                                    ) =>
                            {
                                Some(n + x.index())
                            }
                            _ => None,
                        })
                        .collect();
                    visit_operands(b, inst, |u| note(at, u, !views.contains(&u), false), |_| {});
                }
                _ => visit_operands(
                    b,
                    inst,
                    |u| {
                        let (write, kill) = match *inst {
                            Inst::Read {
                                address,
                                mode: ReadMode::Bits,
                                ..
                            }
                            | Inst::Case { address, .. } => (u != n + address.index(), false),
                            Inst::Copy { to, from, len, .. } => {
                                let whole_len = match len {
                                    CopyLen::Whole => true,
                                    CopyLen::Bytes(bytes) => {
                                        constants[bytes.index()].is_some()
                                            && constants[bytes.index()]
                                                == fixed_size(
                                                    m,
                                                    recipes,
                                                    b.addresses[to.index()].ty,
                                                )
                                    }
                                    CopyLen::Elements(_) => false,
                                };
                                let whole = from != to && u == n + to.index() && whole_len;
                                (from == to || u != n + from.index(), whole)
                            }
                            _ => (true, false),
                        };
                        note(at, u, write, kill);
                    },
                    |_| {},
                ),
            }
        }
        let at = &mut out[f.base[bi] + insts.len()];
        visit_terminator_uses(b, bi, |u| note(at, u, true, false));
    }
    out
}

fn apply(b: &mut Body, merges: &[Merge], take_homes: &[(ValueId, TypeId, u64)]) {
    let k = b.slots.len();
    let mut into: Vec<Option<&Merge>> = vec![None; k];
    let mut homes = vec![false; k];
    let mut omit = HashSet::new();
    for merge in merges {
        into[merge.slot] = Some(merge);
        if merge.home < k {
            homes[merge.home] = true;
        }
        omit.insert(merge.copy);
    }
    let mut take_roots: Vec<Option<AddressId>> = vec![None; take_homes.len()];
    let mut new_roots: Vec<AddressId> = Vec::new();
    let mut take_root = |b: &mut Body, idx: usize| {
        if let Some(id) = take_roots[idx] {
            return id;
        }
        let (param, ty, _) = take_homes[idx];
        let id = AddressId(b.addresses.len() as u32);
        b.addresses.push(AddressInfo {
            base: AddressBase::Value(param),
            steps: PoolRange::EMPTY,
            ty: PlaceTy::Declared(ty),
        });
        take_roots[idx] = Some(id);
        new_roots.push(id);
        id
    };
    let original_addresses = b.addresses.len();
    for i in 0..original_addresses {
        let AddressBase::Slot(s) = b.addresses[i].base else {
            continue;
        };
        let Some(merge) = into[s.index()] else {
            continue;
        };
        if merge.home < k {
            b.addresses[i].base = AddressBase::Slot(SlotId(merge.home as u32));
        } else {
            let idx = merge.home - k;
            if merge.path.is_empty() && b.addresses[i].steps.len == 0 {
                b.addresses[i].base = AddressBase::Value(take_homes[idx].0);
            } else {
                let root = take_root(b, idx);
                b.addresses[i].base = AddressBase::Address(root);
            }
        }
        if !merge.path.is_empty() {
            let mut steps = merge.path.clone();
            steps.extend_from_slice(b.addresses[i].steps.get(&b.pools.steps).unwrap_or_default());
            b.addresses[i].steps = PoolRange::push(&mut b.pools.steps, steps);
        }
    }
    let mut insts = Vec::with_capacity(b.insts.len() + new_roots.len());
    let mut anchors = Vec::with_capacity(b.inst_anchors.len() + new_roots.len());
    for bi in 0..b.blocks.len() {
        let r = b.blocks[bi].insts;
        let start = insts.len();
        if bi == 0 {
            for &address in &new_roots {
                insts.push(Inst::Address {
                    address,
                    fail: None,
                });
                anchors.push(None);
            }
        }
        for j in r.start as usize..(r.start + r.len) as usize {
            let gone = match b.insts[j] {
                Inst::StorageLive { slot } => into[slot.index()].is_some(),
                Inst::StorageDead { slot } => into[slot.index()].is_some() || homes[slot.index()],
                _ => omit.contains(&j),
            };
            if !gone {
                insts.push(b.insts[j].clone());
                anchors.push(b.inst_anchors[j]);
            }
        }
        b.blocks[bi].insts = PoolRange::new(start as u32, (insts.len() - start) as u32);
    }
    b.insts = insts;
    b.inst_anchors = anchors;
}

fn compact(b: &mut Body) {
    let mut named = vec![false; b.slots.len()];
    for info in &b.addresses {
        if let AddressBase::Slot(s) = info.base {
            named[s.index()] = true;
        }
    }
    for inst in &b.insts {
        if let Inst::StorageLive { slot } | Inst::StorageDead { slot } = *inst {
            named[slot.index()] = true;
        }
    }
    let mut index = vec![u32::MAX; b.slots.len()];
    let mut kept = vec![];
    for s in 0..b.slots.len() {
        if named[s] {
            index[s] = kept.len() as u32;
            kept.push(b.slots[s]);
        }
    }
    for info in &mut b.addresses {
        if let AddressBase::Slot(s) = &mut info.base {
            *s = SlotId(index[s.index()]);
        }
    }
    for inst in &mut b.insts {
        if let Inst::StorageLive { slot } | Inst::StorageDead { slot } = inst {
            *slot = SlotId(index[slot.index()]);
        }
    }
    b.slots = kept;
}
