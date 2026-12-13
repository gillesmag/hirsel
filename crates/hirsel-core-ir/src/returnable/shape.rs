use super::*;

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
    let (prologue, pointers) = prologue_plan(body);
    let read = std::cell::RefCell::new(vec![false; nv]);
    let at_entry = |v: ValueId| {
        read.borrow_mut()[v.index()] = true;
        prologue[v.index()]
    };
    let wanted: BTreeSet<usize> = sites.keys().copied().collect();
    let live = live_after(body, &wanted);
    let job_dead = job::job_dead(body, dest.map(|d| d.0), &live);
    let mut demote = vec![false; nv];
    let (homed, site_slots) = homed_slots_with_sites(body, &module.signatures, &wanted, &live);
    if slot_checks::homed_slot_stores_borrow(module, signature, body, &homed)
        || slot_checks::homed_slot_needs_storage_live(module, body, &homed)
    {
        return Err(Refusal::LiveAddress);
    }
    let mut saved_addresses = BTreeMap::new();
    let origins = std::cell::OnceCell::new();
    let has_calls = body.calls.iter().any(|c| {
        let sig = &module.signatures[c.signature.index()];
        sig.dest.is_none() && !sig.anchors.is_empty()
    });
    let mut addresses = BTreeMap::new();
    let needed = |a: AddressId, list: &mut Vec<AddressId>| -> Result<(), Refusal> {
        let mut stack = vec![a];
        let mut chain = vec![];
        while let Some(x) = stack.pop() {
            if derefs(body, x) {
                return Err(Refusal::LiveAddress);
            }
            let (values, base) = address_values(body, x);
            if values.iter().any(|&v| !at_entry(v)) {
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
    let mut kept: BTreeMap<usize, Vec<ValueId>> = BTreeMap::new();
    for (&k, set) in &live {
        let Inst::Call { call } = body.insts[k] else {
            unreachable!("a site is a call")
        };
        let mut list = vec![];
        let mut keep = BTreeSet::new();
        for name in (0..nv + body.addresses.len()).filter(|&n| has(set, n)) {
            if name < nv {
                if !at_entry(ValueId(name as u32)) {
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
        let mut fresh = vec![];
        let site = &body.calls[call.index()];
        if let Callee::Indirect(v) = site.callee
            && !at_entry(v)
        {
            demote[v.index()] = true;
            keep.insert(v.index());
        }
        for arg in site.args.get(&body.pools.args).unwrap_or_default() {
            match *arg {
                Arg::Value(v) if !at_entry(v) => {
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
                            if !at_entry(v) {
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
    let (child, child_at) = sites::child_area(sites.values(), &|g| callees[&g.index()].area);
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
    let mut kinds: Vec<(PlaceTy, Vec<(usize, u64, u64)>)> = vec![];
    for p in placing {
        let t = body.slots[p.0];
        match kinds.iter_mut().find(|(k, _)| *k == t) {
            Some((_, group)) => group.push(p),
            None => kinds.push((t, vec![p])),
        }
    }
    for (_, group) in &kinds {
        let from = at;
        let placed = crate::extent::place_slots(body, &module.signatures, from, group);
        for &(s, off, end) in &placed {
            if placed
                .iter()
                .any(|&(_, o, e)| o != off && o < end && off < e)
            {
                return Err(Refusal::SlotLayout);
            }
            slot_at[s] = Some(off);
            // A zero-size place still takes its offset, so the next type's
            // place starts past it.
            at = at.max(end.max(off + 1));
        }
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
            at += size.max(1);
            sizes.dest = size;
            Some((d, t, off, size))
        }
        None => None,
    };
    at = round(at, 8);
    let saved_at = at;
    let demoted: Vec<ValueId> = (0..nv)
        .filter(|&v| demote[v])
        .map(|v| ValueId(v as u32))
        .collect();
    for offset in saved_addresses.values_mut() {
        *offset = at;
        at += 8;
    }
    // A resumed pointer keeps the origins of every pointer stored in its
    // field. Give each pointer value its own field so a later wait cannot
    // lend its origins to an earlier one. Bits can share fields by type.
    let mut pointer_cells = BTreeMap::new();
    let mut cells: Vec<(Ty, Vec<u64>)> = vec![];
    let mut kept_at = BTreeMap::new();
    for (&k, values) in &kept {
        let mut used: Vec<(Ty, usize)> = vec![];
        for &v in values {
            let t = body.values[v.index()];
            if matches!(t, Ty::Ptr(_)) {
                let offset = pointer_cells.entry(v).or_insert_with(|| {
                    let offset = at;
                    at += cell_size(t);
                    offset
                });
                kept_at.insert((k, v), *offset);
                continue;
            }
            let j = match used.iter_mut().find(|(u, _)| *u == t) {
                Some((_, n)) => {
                    *n += 1;
                    *n - 1
                }
                None => {
                    used.push((t, 1));
                    0
                }
            };
            let i = match cells.iter().position(|(c, _)| *c == t) {
                Some(i) => i,
                None => {
                    cells.push((t, vec![]));
                    cells.len() - 1
                }
            };
            if cells[i].1.len() == j {
                cells[i].1.push(at);
                at += round(cell_size(t), 8);
            }
            kept_at.insert((k, v), cells[i].1[j]);
        }
    }
    sizes.demoted = at - saved_at;
    sizes.area = round(at, ALIGN);
    let mut result = Shape {
        required: BTreeSet::new(),
        prologue: resumed_pointers(body, &pointers, read.into_inner()),
        sites,
        demoted,
        kept,
        reevaluated: addresses,
        cloned,
        slot_at,
        site_slots,
        kept_at,
        child_at,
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

pub(super) fn cell_size(t: Ty) -> u64 {
    match t {
        Ty::Scalar(s) => s.size(),
        Ty::Ptr(_) => 8,
        Ty::Vector(v) => v.size(),
    }
}

/// The pointer instructions of `pointers` (in prologue-plan order) whose results
/// a resume reads (`read`), with the pointers their places are based on. Every
/// other pointer is taken where the body takes it: taken in the prologue it would
/// borrow a slot before the slot's `live` and before the writes the body made
/// first, a borrow of a place that may since have died.
fn resumed_pointers(body: &Body, pointers: &[usize], mut read: Vec<bool>) -> Vec<usize> {
    for &k in pointers.iter().rev() {
        let Inst::Pointer { result, address } = body.insts[k] else {
            unreachable!("the prologue plan records indices of pointer instructions")
        };
        if read[result.index()] {
            for a in chain(body, address) {
                for v in address_values(body, a).0 {
                    read[v.index()] = true;
                }
            }
        }
    }
    pointers
        .iter()
        .copied()
        .filter(|&k| matches!(body.insts[k], Inst::Pointer { result, .. } if read[result.index()]))
        .collect()
}
