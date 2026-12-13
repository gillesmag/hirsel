use super::*;

pub(super) fn tail_like(module: &Module, f: &Function, body: &Body, k: usize) -> bool {
    let Inst::Call { call } = body.insts[k] else {
        return false;
    };
    let c = &body.calls[call.index()];
    let own = &module.signatures[f.signature.index()];
    let sig = &module.signatures[c.signature.index()];
    let (Some(r), Some(mine)) = (sig.dest, own.dest) else {
        return false;
    };
    if c.fail.is_some() || r != mine || !sig.results.is_empty() || !own.results.is_empty() {
        return false;
    }
    let d = params(body, 0)[0];
    let bare = |a: AddressId| {
        let info = &body.addresses[a.index()];
        info.steps
            .get(&body.pools.steps)
            .unwrap_or_default()
            .is_empty()
            && info.ty == PlaceTy::Declared(r)
    };
    let Some(&Arg::Address(to)) = c.args.get(&body.pools.args).unwrap_or_default().first() else {
        return false;
    };
    if !bare(to) {
        return false;
    }
    let relay = match body.addresses[to.index()].base {
        AddressBase::Value(v) if v == d => None,
        AddressBase::Slot(slot) => Some(slot),
        _ => return false,
    };
    let on_slot = |a: AddressId| {
        bare(a)
            && matches!(body.addresses[a.index()].base, AddressBase::Slot(x) if Some(x) == relay)
    };
    let pointer_of = |v: ValueId| {
        body.insts.iter().any(
            |i| matches!(*i, Inst::Pointer { result, address } if result == v && on_slot(address)),
        )
    };
    let mut copied = false;
    let Some(mut bi) = body.blocks.iter().position(|b| {
        (b.insts.start as usize..(b.insts.start + b.insts.len) as usize).contains(&k)
    }) else {
        return false;
    };
    let mut from = k + 1;
    let mut seen = BTreeSet::new();
    loop {
        if !seen.insert(bi) {
            return false;
        }
        let range = body.blocks[bi].insts;
        for inst in &body.insts[from..(range.start + range.len) as usize] {
            match *inst {
                Inst::Pointer { .. }
                | Inst::Address { fail: None, .. }
                | Inst::LayoutConst { .. }
                | Inst::Const { .. }
                | Inst::StorageDead { .. } => {}
                Inst::Copy { to, from, .. } if relay.is_some() && !copied => {
                    let into_own = bare(to)
                        && matches!(body.addresses[to.index()].base, AddressBase::Value(v) if v == d);
                    let out_of_slot = on_slot(from)
                        || bare(from)
                            && matches!(body.addresses[from.index()].base, AddressBase::Value(v) if pointer_of(v));
                    if !into_own || !out_of_slot {
                        return false;
                    }
                    copied = true;
                }
                _ => return false,
            }
        }
        match &body.terminators[bi] {
            Terminator::Jump(e) => {
                let edge = &body.edges[e.index()];
                if !edge
                    .args
                    .get(&body.pools.values)
                    .unwrap_or_default()
                    .is_empty()
                {
                    return false;
                }
                bi = edge.target.index();
                from = body.blocks[bi].insts.start as usize;
            }
            Terminator::Return(values) => {
                return values
                    .get(&body.pools.values)
                    .unwrap_or_default()
                    .is_empty()
                    && copied == relay.is_some();
            }
            _ => return false,
        }
    }
}

pub(super) fn verify_variants(
    module: &Module,
    variant: &BTreeMap<usize, (FuncId, SigId)>,
    transfer_root: &BTreeMap<usize, (FuncId, RtOp, SigId, Ty, bool)>,
    bodies: &[(FuncId, Body)],
    root_keys: &[(FuncId, FuncId)],
    root_bodies: &[(Function, ContentHash)],
) -> (Vec<usize>, Vec<(FuncId, FuncId)>) {
    let mut to_check: Vec<(SigId, &Body)> = Vec::with_capacity(bodies.len() + root_bodies.len());
    let mut owners: Vec<Result<usize, (FuncId, FuncId)>> =
        Vec::with_capacity(bodies.len() + root_bodies.len());
    for ((&f, &(_, sig)), (_, body)) in variant.iter().zip(&bodies[..variant.len()]) {
        to_check.push((sig, body));
        owners.push(Ok(f));
    }
    for ((&g, &(id, ..)), (_, body)) in transfer_root.iter().zip(&bodies[variant.len()..]) {
        to_check.push((module.functions[id.index()].signature, body));
        owners.push(Ok(g));
    }
    for (&key, (function, _)) in root_keys.iter().zip(root_bodies) {
        to_check.push((function.signature, function.body.as_ref().unwrap()));
        owners.push(Err(key));
    }
    let failed = crate::wf::metering::check_bodies(module, to_check);
    let mut bad_funcs = Vec::new();
    let mut bad_roots = Vec::new();
    for idx in failed {
        match owners[idx] {
            Ok(f) => bad_funcs.push(f),
            Err(key) => bad_roots.push(key),
        }
    }
    (bad_funcs, bad_roots)
}
