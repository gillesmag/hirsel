use super::*;

/// The shape of `body`'s variant whose sites are `sites`, with the callee
/// layouts `callee`.
pub(super) fn shape(
    module: &Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    body: &Body,
    signature: &Signature,
    sites: BTreeMap<usize, Site>,
    callees: &BTreeMap<usize, Shape>,
) -> Result<Shape, Refusal> {
    if sites.is_empty() {
        return Err(Refusal::NoSite);
    }
    // The result place, the leading parameter, is used only as an address
    // base, so every access to it can be moved into the record.
    let dest = signature.dest.map(|t| (params(body, 0)[0], t));
    if let Some((d, _)) = dest {
        let based = |a: AddressId| matches!(body.addresses[a.index()].base, AddressBase::Value(x) if x == d);
        let stray = body.insts.iter().any(|inst| match *inst {
            Inst::Address { address, .. } => {
                let (values, _) = address_values(body, address);
                values.iter().filter(|&&v| v == d).count() > usize::from(based(address))
            }
            _ => operands(body, inst).0.contains(&d.index()),
        }) || (0..body.blocks.len())
            .any(|bi| terminator_uses(body, bi).contains(&d.index()));
        if stray {
            return Err(Refusal::ResultPlace);
        }
    }
    let nv = body.values.len();
    let (prologue, _) = prologue_plan(body);
    let wanted: BTreeSet<usize> = sites.keys().copied().collect();
    let live = live_after(body, &wanted);
    let job_dead = job::job_dead(body, dest.map(|d| d.0), &live);
    let mut demote = vec![false; nv];
    let homed = homed_slots(body, &module.signatures, &wanted, &live);
    let mut saved_addresses = BTreeMap::new();
    let origins = std::cell::OnceCell::new();
    let has_calls = body.calls.iter().any(|c| {
        let sig = &module.signatures[c.signature.index()];
        sig.dest.is_none() && !sig.anchors.is_empty()
    });
    let mut addresses = BTreeMap::new();
    // An address needed after a site is evaluated again at the resume, under
    // its own name, from parameters and constants alone.
    let needed = |a: AddressId, list: &mut Vec<AddressId>| -> Result<(), Refusal> {
        let mut stack = vec![a];
        let mut chain = vec![];
        while let Some(x) = stack.pop() {
            if derefs(body, x) {
                return Err(Refusal::LiveAddress);
            }
            let (values, base) = address_values(body, x);
            if values.iter().any(|v| !prologue[v.index()]) {
                return Err(Refusal::LiveAddress);
            }
            chain.push(x);
            stack.extend(base);
        }
        for x in chain.into_iter().rev() {
            if !list.contains(&x) {
                list.push(x);
            }
        }
        Ok(())
    };
    let mut cloned = BTreeMap::new();
    let mut kept = BTreeMap::new();
    for (&k, set) in &live {
        let Inst::Call { call } = body.insts[k] else {
            unreachable!("a site is a call")
        };
        let mut list = vec![];
        let mut keep = BTreeSet::new();
        for name in (0..nv + body.addresses.len()).filter(|&n| has(set, n)) {
            if name < nv {
                if !prologue[name] {
                    demote[name] = true;
                    keep.insert(name);
                }
            } else {
                let address = AddressId((name - nv) as u32);
                match has_calls
                    && origins
                        .get_or_init(|| {
                            let summaries = crate::extent::projected_summaries(module);
                            crate::extent::projections::Origins::new(
                                body,
                                module,
                                &module.signatures,
                                signature,
                                &summaries,
                            )
                        })
                        .projected[name]
                {
                    true => {
                        list.push(address);
                        saved_addresses.insert(address, 0);
                    }
                    false => needed(address, &mut list)?,
                }
            }
        }
        // The call's own operands: its values come from the record, and an
        // address it takes that nothing needs after it is built afresh at the
        // resume from operands kept in the record.
        let mut fresh = vec![];
        let site = &body.calls[call.index()];
        if let Callee::Indirect(v) = site.callee
            && !prologue[v.index()]
        {
            demote[v.index()] = true;
            keep.insert(v.index());
        }
        for arg in site.args.get(&body.pools.args).unwrap_or_default() {
            match *arg {
                Arg::Value(v) if !prologue[v.index()] => {
                    demote[v.index()] = true;
                    keep.insert(v.index());
                }
                Arg::Value(_) => {}
                Arg::Address(a) if list.contains(&a) => {}
                Arg::Address(a) => {
                    let mut stack = vec![a];
                    let mut chain = vec![];
                    while let Some(x) = stack.pop() {
                        if list.contains(&x) {
                            continue;
                        }
                        if derefs(body, x) {
                            return Err(Refusal::LiveAddress);
                        }
                        let (values, base) = address_values(body, x);
                        for v in values {
                            if !prologue[v.index()] {
                                demote[v.index()] = true;
                                keep.insert(v.index());
                            }
                        }
                        chain.push(x);
                        stack.extend(base);
                    }
                    for x in chain.into_iter().rev() {
                        if !fresh.contains(&x) {
                            fresh.push(x);
                        }
                    }
                }
            }
        }
        addresses.insert(k, list);
        cloned.insert(k, fresh);
        for r in site.results.get(&body.pools.values).unwrap_or_default() {
            keep.remove(&r.index());
        }
        kept.insert(k, keep.into_iter().map(|v| ValueId(v as u32)).collect());
    }
    // An address whose operands are kept in the record is evaluated where it
    // was, from reloaded operands: that needs one evaluation.
    let mut evaluations = vec![0u32; body.addresses.len()];
    for inst in &body.insts {
        if let Inst::Address { address, .. } = *inst {
            evaluations[address.index()] += 1;
        }
    }
    for (a, &count) in evaluations.iter().enumerate() {
        if count > 1 {
            let (values, _) = address_values(body, AddressId(a as u32));
            if values.iter().any(|v| demote[v.index()]) {
                return Err(Refusal::LiveAddress);
            }
        }
    }
    let child = sites::child_area(sites.values(), &|g| callees[&g.index()].area);
    let mut at = round(CHILD + child, ALIGN);
    let mut sizes = Sizes {
        child,
        receives: sites
            .values()
            .filter(|s| matches!(s, Site::Leaf(RtOp::ReceiveRec { .. })))
            .count() as u64,
        job_dead,
        ..Sizes::default()
    };
    let mut slot_at = vec![None; body.slots.len()];
    // Homed slots share bytes when no point needs both ([`crate::extent::place_slots`]).
    let mut placing = vec![];
    for (s, (&t, &home)) in body.slots.iter().zip(&homed).enumerate() {
        if !home {
            sizes.all_slots += place_layout(module, recipes, t).map_or(0, |l| l.0);
            continue;
        }
        let (size, align) = place_layout(module, recipes, t).ok_or(Refusal::SlotLayout)?;
        if align > ALIGN {
            return Err(Refusal::SlotLayout);
        }
        sizes.all_slots += size;
        placing.push((s, size, align));
    }
    let base = at;
    for (s, off, end) in crate::extent::place_slots(body, &module.signatures, base, &placing) {
        slot_at[s] = Some(off);
        at = at.max(end);
    }
    sizes.slots = at - base;
    let dest = match dest {
        Some((d, t)) => {
            let (size, align) =
                place_layout(module, recipes, PlaceTy::Declared(t)).ok_or(Refusal::ResultPlace)?;
            if align > ALIGN {
                return Err(Refusal::ResultPlace);
            }
            at = round(at, align);
            let off = at;
            at += size;
            sizes.dest = size;
            Some((d, t, off, size))
        }
        None => None,
    };
    at = round(at, 8);
    let demoted: Vec<ValueId> = (0..nv)
        .filter(|&v| demote[v])
        .map(|v| ValueId(v as u32))
        .collect();
    for offset in saved_addresses.values_mut() {
        *offset = at;
        at += 8;
    }
    let kept_at = at;
    let most = kept.values().map(Vec::len).max().unwrap_or(0) as u64;
    at += 8 * most;
    sizes.demoted = 8 * (most + saved_addresses.len() as u64);
    sizes.area = round(at, ALIGN);
    let mut result = Shape {
        required: BTreeSet::new(),
        sites,
        demoted,
        kept,
        reevaluated: addresses,
        cloned,
        slot_at,
        kept_at,
        saved_addresses,
        dest,
        area: round(at, ALIGN),
        sizes,
    };
    result.required = projected::verify(
        module,
        body,
        signature,
        &result,
        callees,
        origins.into_inner(),
    )?;
    Ok(result)
}
