use super::*;

pub(super) fn shadowed_scalar_slots(
    old: &Body,
    slot_at: &[Option<u64>],
    site_slots: &BTreeMap<usize, Vec<usize>>,
) -> Vec<bool> {
    let mut eligible: Vec<bool> = old
        .slots
        .iter()
        .zip(slot_at)
        .map(|(&ty, off)| off.is_some() && matches!(ty, PlaceTy::Value(Ty::Scalar(_))))
        .collect();
    if !eligible.iter().any(|&e| e) {
        return eligible;
    }
    let na = old.addresses.len();
    let mut root_slot: Vec<Option<usize>> = vec![None; na];
    for (ai, info) in old.addresses.iter().enumerate() {
        root_slot[ai] = match info.base {
            AddressBase::Slot(s) => Some(s.index()),
            AddressBase::Address(x) => root_slot[x.index()],
            AddressBase::Value(_) => None,
        };
        if let Some(s) = root_slot[ai]
            && eligible[s]
        {
            let direct = matches!(info.base, AddressBase::Slot(x) if x.index() == s)
                && info
                    .steps
                    .get(&old.pools.steps)
                    .unwrap_or_default()
                    .is_empty()
                && info.ty == old.slots[s];
            if !direct {
                eligible[s] = false;
            }
        }
    }
    let nv = old.values.len();
    for inst in &old.insts {
        if matches!(
            *inst,
            Inst::Address { .. }
                | Inst::Read {
                    mode: ReadMode::Bits,
                    ..
                }
                | Inst::Store { .. }
                | Inst::StorageLive { .. }
                | Inst::StorageDead { .. }
        ) {
            continue;
        }
        crate::extent::visit_operands(
            old,
            inst,
            |u| {
                if u >= nv
                    && let Some(s) = root_slot[u - nv]
                {
                    eligible[s] = false;
                }
            },
            |_| {},
        );
    }
    for term in &old.terminators {
        if let Terminator::Raise { cause, .. } = term {
            for a in cause.addresses() {
                if let Some(s) = root_slot[a.index()] {
                    eligible[s] = false;
                }
            }
        }
    }
    for slots in site_slots.values() {
        for (i, &s1) in slots.iter().enumerate() {
            if !eligible[s1] {
                continue;
            }
            for &s2 in &slots[i + 1..] {
                if eligible[s2] && slot_at[s1] == slot_at[s2] {
                    eligible[s1] = false;
                    eligible[s2] = false;
                }
            }
        }
    }
    eligible
}

pub(super) fn homed_slot_stores_borrow(
    module: &Module,
    signature: &Signature,
    body: &Body,
    homed: &[bool],
) -> bool {
    if !homed.iter().any(|&h| h) {
        return false;
    }
    let is_block_ptr = |ty: Ty| {
        matches!(
            ty,
            Ty::Ptr(pt)
                if matches!(
                    module.pointees.get(pt.index()),
                    Some(Pointee::Node(_) | Pointee::Storage(_) | Pointee::Token(TokenKind::Region))
                )
        )
    };
    let is_borrow_pt = |ty: Ty| {
        matches!(
            ty,
            Ty::Ptr(pt)
                if !matches!(
                    module.pointees.get(pt.index()),
                    Some(
                        Pointee::Static(_)
                            | Pointee::Function(_)
                            | Pointee::Descriptor(_)
                            | Pointee::Pack(_)
                            | Pointee::PackSlot(_)
                            | Pointee::PackEntry(_)
                    )
                )
        )
    };
    let nv = body.values.len();
    let na = body.addresses.len();
    let mut owned_or_null = vec![false; nv];
    let entry = body
        .blocks
        .first()
        .and_then(|k| k.params.get(&body.pools.values))
        .unwrap_or_default();
    let skip = usize::from(signature.dest.is_some());
    for (k, p) in signature.params.iter().enumerate() {
        if let (Param::Own(_), Some(&v)) = (p, entry.get(k + skip))
            && is_block_ptr(body.values[v.index()])
        {
            owned_or_null[v.index()] = true;
        }
    }
    for inst in &body.insts {
        match *inst {
            Inst::Alloc { result, .. }
            | Inst::RegionOpen { result }
            | Inst::Share { to: result, .. }
            | Inst::TryUnwrap { result, .. }
            | Inst::Read {
                result,
                mode: ReadMode::Take,
                ..
            } => {
                if is_block_ptr(body.values[result.index()]) {
                    owned_or_null[result.index()] = true;
                }
            }
            Inst::Const { result, bits: 0 } => {
                if matches!(body.values[result.index()], Ty::Ptr(_)) {
                    owned_or_null[result.index()] = true;
                }
            }
            _ => {}
        }
    }
    for call in &body.calls {
        let csig = &module.signatures[call.signature.index()];
        for (&r, res) in call
            .results
            .get(&body.pools.values)
            .unwrap_or_default()
            .iter()
            .zip(&csig.results)
        {
            if matches!(res, Result_::Own(_)) && is_block_ptr(body.values[r.index()]) {
                owned_or_null[r.index()] = true;
            }
        }
    }

    let mut val_origin = vec![false; nv];
    let mut val_homed = vec![false; nv];
    let mut addr_origin = vec![false; na];
    let mut addr_homed = vec![false; na];
    for &v in entry {
        if matches!(body.values[v.index()], Ty::Ptr(_)) {
            val_origin[v.index()] = true;
        }
    }
    for call in &body.calls {
        let csig = &module.signatures[call.signature.index()];
        if csig.dest.is_none() && csig.result_anchors().next().is_some() {
            for &r in call.results.get(&body.pools.values).unwrap_or_default() {
                if matches!(body.values[r.index()], Ty::Ptr(_)) {
                    val_origin[r.index()] = true;
                }
            }
        }
    }
    for (ai, info) in body.addresses.iter().enumerate() {
        if let AddressBase::Slot(s) = info.base {
            let steps = info.steps.get(&body.pools.steps).unwrap_or_default();
            if !steps.contains(&Step::Deref) {
                addr_origin[ai] = true;
                if homed[s.index()] {
                    addr_homed[ai] = true;
                }
            }
        }
    }
    loop {
        let mut changed = false;
        for (ai, info) in body.addresses.iter().enumerate() {
            let steps = info.steps.get(&body.pools.steps).unwrap_or_default();
            if steps.contains(&Step::Deref) {
                continue;
            }
            let (orig, home) = match info.base {
                AddressBase::Address(x) => (addr_origin[x.index()], addr_homed[x.index()]),
                AddressBase::Value(v) => (val_origin[v.index()], val_homed[v.index()]),
                AddressBase::Slot(_) => continue,
            };
            if orig && !addr_origin[ai] {
                addr_origin[ai] = true;
                changed = true;
            }
            if home && !addr_homed[ai] {
                addr_homed[ai] = true;
                changed = true;
            }
        }
        for inst in &body.insts {
            if let Inst::Pointer { result, address } = *inst {
                let r = result.index();
                if addr_origin[address.index()] && !val_origin[r] {
                    val_origin[r] = true;
                    changed = true;
                }
                if addr_homed[address.index()] && !val_homed[r] {
                    val_homed[r] = true;
                    changed = true;
                }
            }
        }
        for edge in &body.edges {
            let args = edge.args.get(&body.pools.values).unwrap_or_default();
            let params = body.blocks[edge.target.index()]
                .params
                .get(&body.pools.values)
                .unwrap_or_default();
            for (&a, &p) in args.iter().zip(params) {
                if val_origin[a.index()] && !val_origin[p.index()] {
                    val_origin[p.index()] = true;
                    changed = true;
                }
                if val_homed[a.index()] && !val_homed[p.index()] {
                    val_homed[p.index()] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    body.insts.iter().any(|inst| {
        matches!(
            *inst,
            Inst::Store { address, value }
                if addr_homed[address.index()]
                    && val_origin[value.index()]
                    && is_borrow_pt(body.values[value.index()])
                    && !owned_or_null[value.index()]
        )
    })
}

pub(super) fn homed_slot_needs_storage_live(module: &Module, body: &Body, homed: &[bool]) -> bool {
    let mut cand_of = vec![None; body.slots.len()];
    let mut nc = 0usize;
    for (s, &ty) in body.slots.iter().enumerate() {
        if homed[s] && matches!(ty, PlaceTy::Declared(_)) {
            cand_of[s] = Some(nc);
            nc += 1;
        }
    }
    if nc == 0 {
        return false;
    }
    let na = body.addresses.len();
    let nv = body.values.len();
    let mut any_cands: Vec<Vec<usize>> = vec![vec![]; na];
    let mut whole_cand: Vec<Option<usize>> = vec![None; na];
    let mut val_any: Vec<Vec<usize>> = vec![vec![]; nv];
    let mut val_whole: Vec<Option<Option<usize>>> = vec![None; nv];
    let merge = |dst: &mut Vec<usize>, src: &[usize]| -> bool {
        let before = dst.len();
        for &x in src {
            if !dst.contains(&x) {
                dst.push(x);
            }
        }
        dst.len() != before
    };
    loop {
        let mut changed = false;
        for (ai, info) in body.addresses.iter().enumerate() {
            let empty = info
                .steps
                .get(&body.pools.steps)
                .unwrap_or_default()
                .is_empty();
            let (src_any, src_whole) = match info.base {
                AddressBase::Slot(s) => (
                    cand_of[s.index()].into_iter().collect::<Vec<_>>(),
                    cand_of[s.index()],
                ),
                AddressBase::Address(x) => (any_cands[x.index()].clone(), whole_cand[x.index()]),
                AddressBase::Value(v) => {
                    (val_any[v.index()].clone(), val_whole[v.index()].flatten())
                }
            };
            changed |= merge(&mut any_cands[ai], &src_any);
            let w = if empty { src_whole } else { None };
            if w != whole_cand[ai] {
                whole_cand[ai] = w;
                changed = true;
            }
        }
        for inst in &body.insts {
            if let Inst::Pointer { result, address } = *inst {
                let r = result.index();
                changed |= merge(&mut val_any[r], &any_cands[address.index()]);
                let next = match val_whole[r] {
                    None => Some(whole_cand[address.index()]),
                    Some(prev) if prev == whole_cand[address.index()] => Some(prev),
                    Some(_) => Some(None),
                };
                if next != val_whole[r] {
                    val_whole[r] = next;
                    changed = true;
                }
            }
        }
        for edge in &body.edges {
            let args = edge.args.get(&body.pools.values).unwrap_or_default();
            let params = body.blocks[edge.target.index()]
                .params
                .get(&body.pools.values)
                .unwrap_or_default();
            for (&a, &p) in args.iter().zip(params) {
                let src = val_any[a.index()].clone();
                changed |= merge(&mut val_any[p.index()], &src);
                if val_whole[p.index()] != Some(None) {
                    val_whole[p.index()] = Some(None);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let (mut has_live, mut has_drop) = (vec![false; nc], vec![false; nc]);
    for inst in &body.insts {
        match *inst {
            Inst::StorageLive { slot } => {
                if let Some(c) = cand_of[slot.index()] {
                    has_live[c] = true;
                }
            }
            Inst::Drop { address, .. }
            | Inst::Copy {
                from: address,
                transfer: Transfer::Move,
                ..
            }
            | Inst::Read {
                address,
                mode: ReadMode::Take,
                ..
            } => {
                for &c in &any_cands[address.index()] {
                    has_drop[c] = true;
                }
            }
            _ => {}
        }
    }
    if !(0..nc).any(|c| has_live[c] && has_drop[c]) {
        return false;
    }
    let nb = body.blocks.len();
    let mut in_st: Vec<Option<Vec<u8>>> = vec![None; nb];
    let mut queued = vec![false; nb];
    let mut work = vec![];
    if nb > 0 {
        in_st[0] = Some(vec![0u8; nc]);
        queued[0] = true;
        work.push(0usize);
    }
    let send = |in_st: &mut [Option<Vec<u8>>],
                queued: &mut [bool],
                work: &mut Vec<usize>,
                t: usize,
                st: &[u8]| {
        let ch = if let Some(old) = &mut in_st[t] {
            let mut c = false;
            for (x, &y) in old.iter_mut().zip(st) {
                let n = *x | y;
                c |= *x != n;
                *x = n;
            }
            c
        } else {
            in_st[t] = Some(st.to_vec());
            true
        };
        if ch && !queued[t] {
            queued[t] = true;
            work.push(t);
        }
    };
    let mut step = |bi: usize,
                    cur: &mut [u8],
                    check: bool,
                    in_st: &mut [Option<Vec<u8>>],
                    queued: &mut [bool],
                    work: &mut Vec<usize>|
     -> bool {
        let uses_bad =
            |cur: &[u8], a: AddressId| any_cands[a.index()].iter().any(|&c| (cur[c] & 2) != 0);
        for inst in body.blocks[bi].insts.get(&body.insts).unwrap_or_default() {
            let fail = inst.fail(body);
            if !check && let (Some(f), false) = (fail, matches!(inst, Inst::Drop { .. })) {
                send(in_st, queued, work, f.index(), cur);
            }
            match *inst {
                Inst::StorageLive { slot } => {
                    if let Some(c) = cand_of[slot.index()]
                        && (cur[c] & 1) != 0
                    {
                        cur[c] = 2;
                    }
                }
                Inst::StorageDead { slot } => {
                    if let Some(c) = cand_of[slot.index()] {
                        cur[c] |= 1;
                    }
                }
                Inst::Drop { address, .. } => {
                    if check && uses_bad(cur, address) {
                        return true;
                    }
                    for &c in &any_cands[address.index()] {
                        cur[c] |= 1;
                    }
                }
                Inst::Copy {
                    to,
                    from,
                    len,
                    transfer,
                } => {
                    if check && uses_bad(cur, from) {
                        return true;
                    }
                    if transfer == Transfer::Move {
                        for &c in &any_cands[from.index()] {
                            cur[c] |= 1;
                        }
                    }
                    if len == CopyLen::Whole
                        && let Some(c) = whole_cand[to.index()]
                    {
                        cur[c] = 0;
                    }
                }
                Inst::Move { to, from, len } => {
                    if check && uses_bad(cur, from) {
                        return true;
                    }
                    if len == CopyLen::Whole
                        && let Some(c) = whole_cand[to.index()]
                    {
                        cur[c] = 0;
                    }
                }
                Inst::SetCase { address, .. }
                | Inst::Closure { to: address, .. }
                | Inst::PutLanes { to: address, .. } => {
                    if let Some(c) = whole_cand[address.index()] {
                        cur[c] = 0;
                    }
                }
                Inst::Carrier { to, kind } => {
                    if check
                        && let CarrierKind::Slice { from, .. }
                        | CarrierKind::Column { from, .. }
                        | CarrierKind::MapGroups { from }
                        | CarrierKind::LocatorWindow { from }
                        | CarrierKind::FrozenView { from } = kind
                        && uses_bad(cur, from)
                    {
                        return true;
                    }
                    if let Some(c) = whole_cand[to.index()] {
                        cur[c] = 0;
                    }
                }
                Inst::Read { address, mode, .. } => {
                    if check && uses_bad(cur, address) {
                        return true;
                    }
                    if mode == ReadMode::Take {
                        for &c in &any_cands[address.index()] {
                            cur[c] |= 1;
                        }
                    }
                }
                Inst::Case { address, .. }
                | Inst::Grow {
                    carrier: address, ..
                }
                | Inst::PromoteFrame { carrier: address } => {
                    if check && uses_bad(cur, address) {
                        return true;
                    }
                }
                Inst::Call { call } => {
                    let site = &body.calls[call.index()];
                    let sig = &module.signatures[site.signature.index()];
                    if check
                        && let Callee::Closure(a) = site.callee
                        && uses_bad(cur, a)
                    {
                        return true;
                    }
                    let dest = usize::from(sig.dest.is_some());
                    let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
                    for (k, arg) in site
                        .args
                        .get(&body.pools.args)
                        .unwrap_or_default()
                        .iter()
                        .enumerate()
                    {
                        let Arg::Address(a) = *arg else { continue };
                        let param = k.checked_sub(dest).map(|k| sig.params.get(k + skip));
                        if param.is_some() && check && uses_bad(cur, a) {
                            return true;
                        }
                        if matches!(
                            param,
                            None | Some(Some(Param::Address {
                                loan: Loan::Mut,
                                ..
                            }))
                        ) && let Some(c) = whole_cand[a.index()]
                        {
                            cur[c] = 0;
                        }
                    }
                }
                _ => {}
            }
            if !check && let (Some(f), true) = (fail, matches!(inst, Inst::Drop { .. })) {
                send(in_st, queued, work, f.index(), cur);
            }
        }
        if check
            && let Terminator::Raise { cause, .. } = body.terminators[bi]
            && cause.addresses().into_iter().any(|a| uses_bad(cur, a))
        {
            return true;
        }
        if !check {
            for t in successors(body, bi) {
                send(in_st, queued, work, t, cur);
            }
        }
        false
    };
    let mut cur = vec![0u8; nc];
    while let Some(bi) = work.pop() {
        queued[bi] = false;
        cur.copy_from_slice(in_st[bi].as_ref().unwrap());
        step(bi, &mut cur, false, &mut in_st, &mut queued, &mut work);
    }
    for bi in 0..nb {
        if let Some(st) = in_st[bi].clone() {
            cur.copy_from_slice(&st);
            if step(bi, &mut cur, true, &mut in_st, &mut queued, &mut work) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
#[path = "slot_checks_tests.rs"]
mod tests;
