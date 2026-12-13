use super::rows;
use super::*;

#[derive(Default)]
pub(super) struct Fills {
    pub(super) puts: Vec<(Vec<Pl>, Vec<Pl>, bool, bool)>,
    pub(super) lends: Vec<(usize, usize, bool)>,
    pub(super) copies: Vec<(usize, usize, bool)>,
}

impl Fills {
    pub(super) fn is_empty(&self) -> bool {
        self.puts.is_empty() && self.lends.is_empty() && self.copies.is_empty()
    }

    pub(super) fn coarsen(&mut self) {
        for (into, from, _, _) in &mut self.puts {
            coarsen_vec(into);
            coarsen_vec(from);
        }
    }
}

fn is_data_pointee(m: &Module, pt: hirsel_core_layout::PtRef) -> bool {
    !matches!(
        m.pointees.get(pt.0 as usize),
        Some(
            Pointee::Function(_)
                | Pointee::Descriptor(_)
                | Pointee::Pack(_)
                | Pointee::PackSlot(_)
                | Pointee::PackEntry(_)
                | Pointee::Static(_)
        )
    )
}

fn may_carry_borrow(m: &Module, ty: PlaceTy) -> bool {
    fn field(m: &Module, f: &hirsel_core_layout::FieldTy, depth: usize) -> bool {
        use hirsel_core_layout::FieldTy;
        if depth >= DEEP {
            return true;
        }
        match f {
            FieldTy::Scalar(_) | FieldTy::Vector(_) | FieldTy::Fn(_) => false,
            FieldTy::Ptr(pt) | FieldTy::BorrowMut(pt) => is_data_pointee(m, *pt),
            FieldTy::Inline(r) => declared(m, TypeId(r.0), depth + 1),
            FieldTy::Array(inner, n) => *n != 0 && field(m, inner, depth + 1),
            _ => true,
        }
    }
    fn declared(m: &Module, t: TypeId, depth: usize) -> bool {
        if depth >= DEEP {
            return true;
        }
        let Some(row) = m.types.get(t.index()) else {
            return true;
        };
        if matches!(row.repr, hirsel_core_layout::Repr::Compact(_)) {
            return false;
        }
        match &row.body {
            hirsel_core_layout::Body::Record(fs) => fs.iter().any(|f| field(m, &f.ty, depth + 1)),
            hirsel_core_layout::Body::Variant(cs) => cs
                .iter()
                .any(|c| c.fields.iter().any(|f| field(m, &f.ty, depth + 1))),
        }
    }
    match ty {
        PlaceTy::Value(Ty::Ptr(pt)) => is_data_pointee(m, pt),
        PlaceTy::Value(_) => false,
        PlaceTy::Declared(t) => declared(m, t, 0),
    }
}

fn has_borrow_word(m: &Module, ty: PlaceTy) -> bool {
    fn field(m: &Module, f: &hirsel_core_layout::FieldTy, seen: &mut Vec<TypeId>) -> bool {
        use hirsel_core_layout::FieldTy;
        match f {
            FieldTy::Ptr(pt) | FieldTy::BorrowMut(pt) => is_data_pointee(m, *pt),
            FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::Mut(_)
            | FieldTy::View(_)
            | FieldTy::ScopedFn(_) => true,
            FieldTy::Inline(r)
            | FieldTy::Box(r)
            | FieldTy::Rc(r)
            | FieldTy::Arc(r)
            | FieldTy::Shared(r) => declared(m, TypeId(r.0), seen),
            FieldTy::Seq(inner) | FieldTy::Columns(inner) => field(m, inner, seen),
            FieldTy::Map(k, v) => field(m, k, seen) || field(m, v, seen),
            FieldTy::Array(inner, n) => *n != 0 && field(m, inner, seen),
            _ => false,
        }
    }
    fn declared(m: &Module, t: TypeId, seen: &mut Vec<TypeId>) -> bool {
        if seen.contains(&t) {
            return false;
        }
        seen.push(t);
        let Some(row) = m.types.get(t.index()) else {
            return true;
        };
        if matches!(row.repr, hirsel_core_layout::Repr::Compact(_)) {
            return false;
        }
        match &row.body {
            hirsel_core_layout::Body::Record(fs) => fs.iter().any(|f| field(m, &f.ty, seen)),
            hirsel_core_layout::Body::Variant(cs) => cs
                .iter()
                .any(|c| c.fields.iter().any(|f| field(m, &f.ty, seen))),
        }
    }
    let mut seen = Vec::new();
    match ty {
        PlaceTy::Value(Ty::Ptr(pt)) => is_data_pointee(m, pt),
        PlaceTy::Value(_) => false,
        PlaceTy::Declared(t) => declared(m, t, &mut seen),
    }
}

fn extend_pl(base: &Pl, steps: &[(u8, u32, u32)], cut: bool) -> Pl {
    let mut q = base.clone();
    if !q.cut {
        if q.steps.len() + steps.len() > DEEP {
            q.cut = true;
        } else {
            q.steps.extend(steps.iter().copied());
            q.cut = cut;
        }
    }
    q
}

pub(super) fn origins(
    m: &Module,
    b: &Body,
    n: &Names,
    ats: &[places::Walked],
    scratch: &Debit<'_>,
) -> Result<(Vec<Vec<Pl>>, Fills), Error> {
    let slots = b.slots.len();
    let own = |v: ValueId| {
        n.vals[v.index()]
            .iter()
            .any(|p| p.root == slots + v.index())
    };
    let anywhere = |ps: &[Pl]| -> Vec<Pl> {
        ps.iter()
            .map(|p| Pl {
                cut: true,
                ..p.clone()
            })
            .collect()
    };
    let mut origins: Vec<Vec<Pl>> = Vec::new();
    let mut reads: Vec<(usize, usize)> = Vec::new();
    let mut fills = Fills::default();
    for i in &b.insts {
        match *i {
            Inst::Read {
                result,
                address,
                mode: ReadMode::Bits | ReadMode::Take,
            } if matches!(b.values[result.index()], Ty::Ptr(_)) && own(result) => {
                scratch.reserve(&mut reads, 1)?;
                reads.push((result.index(), address.index()));
            }
            Inst::Store { address, value } if matches!(b.values[value.index()], Ty::Ptr(pt) if is_data_pointee(m, pt)) =>
            {
                let writable = !ats[address.index()].view;
                scratch.reserve(&mut fills.puts, 1)?;
                fills.puts.push((
                    n.addrs[address.index()].clone(),
                    n.vals[value.index()].clone(),
                    false,
                    writable,
                ));
            }
            Inst::Carrier { to, kind } => match kind {
                CarrierKind::Block { block, .. } => {
                    let writable = !ats[to.index()].view
                        && !places::unwrap_view(m, ats[to.index()].at.clone()).1;
                    if !writable {
                        scratch.reserve(&mut fills.puts, 1)?;
                        fills.puts.push((
                            n.addrs[to.index()].clone(),
                            n.vals[block.index()].clone(),
                            false,
                            false,
                        ));
                    }
                }
                CarrierKind::Slice { from, .. }
                | CarrierKind::Column { from, .. }
                | CarrierKind::MapGroups { from }
                | CarrierKind::LocatorWindow { from }
                | CarrierKind::FrozenView { from } => {
                    scratch.reserve(&mut fills.lends, 1)?;
                    fills.lends.push((to.index(), from.index(), false));
                }
                CarrierKind::Frame { storage, .. } => {
                    let writable = !ats[to.index()].view
                        && !places::unwrap_view(m, ats[to.index()].at.clone()).1;
                    scratch.reserve(&mut fills.lends, 1)?;
                    fills.lends.push((to.index(), storage.index(), writable));
                }
                _ => {}
            },
            Inst::Copy {
                to, from, transfer, ..
            } => {
                let ty = b.addresses[to.index()].ty;
                match transfer {
                    Transfer::Lend if may_carry_borrow(m, ty) => {
                        scratch.reserve(&mut fills.lends, 1)?;
                        fills.lends.push((to.index(), from.index(), false));
                    }
                    Transfer::Lend => {}
                    Transfer::Plain => {
                        scratch.reserve(&mut fills.copies, 1)?;
                        fills
                            .copies
                            .push((to.index(), from.index(), may_carry_borrow(m, ty)));
                    }
                    Transfer::Move => {
                        scratch.reserve(&mut fills.copies, 1)?;
                        fills
                            .copies
                            .push((to.index(), from.index(), has_borrow_word(m, ty)));
                    }
                }
            }
            Inst::Move { to, from, .. } => {
                let ty = b.addresses[to.index()].ty;
                scratch.reserve(&mut fills.copies, 1)?;
                fills
                    .copies
                    .push((to.index(), from.index(), has_borrow_word(m, ty)));
            }
            Inst::Call { call } => {
                let site = &b.calls[call.index()];
                let args = site.args.get(&b.pools.args).unwrap_or_default();
                if matches!(
                    site.callee,
                    Callee::Runtime(
                        RtOp::LocatorElement { .. }
                            | RtOp::LocatorField { .. }
                            | RtOp::LocatorStep { .. }
                            | RtOp::SeqIndexElement { .. }
                    )
                ) && let [Arg::Address(to), Arg::Address(from), ..] = args
                {
                    scratch.reserve(&mut fills.lends, 1)?;
                    fills.lends.push((to.index(), from.index(), false));
                }
                let sig = &m.signatures[site.signature.index()];
                if sig.anchors.is_empty() {
                    continue;
                }
                let dest = usize::from(sig.dest.is_some());
                let param_arg = |k: u32| -> Option<Arg> {
                    match (site.callee, k) {
                        (Callee::Closure(c), 0) => Some(Arg::Address(c)),
                        (Callee::Closure(_), k) => args.get(dest + k as usize - 1).copied(),
                        (_, k) => args.get(dest + k as usize).copied(),
                    }
                };
                let param = |k: u32| -> &[Pl] { param_arg(k).map_or(&[], |a| n.places(a)) };
                for kept in &sig.anchors {
                    let KeptFrom::Place(j) = kept.from else {
                        continue;
                    };
                    let from_param = sig.params.get(j as usize);
                    if matches!(
                        from_param,
                        Some(
                            Param::Address {
                                loan: Loan::Take,
                                ..
                            } | Param::Own(_)
                        )
                    ) {
                        continue;
                    }
                    let from_view = matches!(
                        from_param,
                        Some(
                            Param::Address {
                                loan: Loan::View,
                                ..
                            } | Param::Borrow {
                                loan: Loan::View,
                                ..
                            }
                        )
                    );
                    let from = anywhere(param(j));
                    scratch.allocation::<Pl>(from.len())?;
                    let target_arg = match kept.into {
                        Held::Input(_) => continue,
                        Held::Param(k) => param_arg(k),
                        Held::Result if dest == 1 => args.first().copied(),
                        Held::Result => {
                            let results = site.results.get(&b.pools.values).unwrap_or_default();
                            if let Some(&r) = results.first() {
                                if origins.is_empty() {
                                    scratch.reserve(&mut origins, b.values.len())?;
                                    origins.resize_with(b.values.len(), Vec::new);
                                }
                                origins[r.index()].extend(from);
                            }
                            continue;
                        }
                    };
                    let Some(target) = target_arg else { continue };
                    let steps: Vec<(u8, u32, u32)> =
                        kept.fields.iter().map(|&f| (0, f, 0)).collect();
                    let into: Vec<Pl> = if steps.is_empty() {
                        n.places(target).to_vec()
                    } else {
                        n.places(target)
                            .iter()
                            .map(|p| extend_pl(p, &steps, p.cut))
                            .collect()
                    };
                    let target_view_only = match target {
                        Arg::Address(a) => {
                            ats[a.index()].view
                                || match b.addresses[a.index()].ty {
                                    PlaceTy::Declared(t) => !rows::may_hold_mut_borrow(m, t),
                                    PlaceTy::Value(_) => false,
                                }
                        }
                        Arg::Value(_) => false,
                    };
                    let writable = !from_view && !target_view_only;
                    scratch.reserve(&mut fills.puts, 1)?;
                    fills.puts.push((into, from, true, writable));
                }
            }
            _ => {}
        }
    }
    if reads.is_empty() {
        return Ok((coarse(origins), fills));
    }
    if origins.is_empty() {
        scratch.reserve(&mut origins, b.values.len())?;
        origins.resize_with(b.values.len(), Vec::new);
    }
    for (r, a) in reads {
        for (p, _) in held(n, &fills, &n.addrs[a], scratch)? {
            let out = &mut origins[r];
            if !out.contains(&p) {
                scratch.reserve(out, 1)?;
                scratch.allocation::<(u8, u32, u32)>(p.steps.len())?;
                out.push(p);
            }
        }
    }
    Ok((coarse(origins), fills))
}

pub(super) fn held(
    n: &Names,
    fills: &Fills,
    at: &[Pl],
    scratch: &Debit<'_>,
) -> Result<Vec<(Pl, Option<usize>)>, Error> {
    let meets = |w: &[(Pl, bool)], t: &[Pl]| w.iter().any(|(p, _)| t.iter().any(|q| overlap(p, q)));
    let mut w: Vec<(Pl, bool)> = Vec::new();
    scratch.reserve(&mut w, at.len())?;
    w.extend(at.iter().map(|p| (p.clone(), false)));
    let mut out: Vec<(Pl, Option<usize>)> = Vec::new();
    let mut add = |p: Pl, put: Option<usize>| -> Result<(), Error> {
        if !out.iter().any(|(q, k)| *q == p && *k == put) {
            scratch.reserve(&mut out, 1)?;
            scratch.allocation::<(u8, u32, u32)>(p.steps.len())?;
            out.push((p, put));
        }
        Ok(())
    };
    let mut next = 0;
    while let Some((p, _)) = w.get(next).cloned() {
        scratch.check()?;
        next += 1;
        for &(to, from, _) in &fills.copies {
            for t in &n.addrs[to] {
                if !overlap(&p, t) {
                    continue;
                }
                let within = t.root == p.root && !t.cut && p.steps.starts_with(&t.steps);
                for f in &n.addrs[from] {
                    let mut q = f.clone();
                    let lost = !within || f.cut;
                    if lost || f.steps.len() + p.steps.len() - t.steps.len() > DEEP {
                        q.cut = true;
                    } else {
                        q.steps.extend(p.steps[t.steps.len()..].iter().copied());
                        q.cut = p.cut;
                    }
                    if !w.iter().any(|(e, _)| *e == q) {
                        scratch.reserve(&mut w, 1)?;
                        scratch.allocation::<(u8, u32, u32)>(q.steps.len())?;
                        w.push((q, lost));
                    }
                }
            }
        }
        for &(to, from, _) in &fills.lends {
            for t in &n.addrs[to] {
                if !overlap(&p, t) {
                    continue;
                }
                let within = t.root == p.root && !t.cut && p.steps.starts_with(&t.steps);
                for f in &n.addrs[from] {
                    let mut q = f.clone();
                    let lost = !within || f.cut;
                    if within {
                        q = extend_pl(f, &p.steps[t.steps.len()..], p.cut);
                    }
                    add(q.clone(), None)?;
                    if !w.iter().any(|(e, _)| *e == q) {
                        scratch.reserve(&mut w, 1)?;
                        scratch.allocation::<(u8, u32, u32)>(q.steps.len())?;
                        w.push((q, lost));
                    }
                }
            }
        }
    }
    for (p, copied) in &w {
        if *copied {
            add(p.clone(), None)?;
        } else {
            let mut q = p.clone();
            if !q.cut && q.steps.last() == Some(&(2, SeqWord::Data as u32, 0)) {
                q.steps.pop();
            }
            enter(&mut q, 0);
            add(q, None)?;
        }
    }
    for (k, (into, from, _, _)) in fills.puts.iter().enumerate() {
        scratch.check()?;
        if meets(&w, into) {
            for p in from {
                add(p.clone(), Some(k))?;
            }
        }
    }
    Ok(out)
}

pub(super) fn coarsen(p: &mut Pl) {
    if let Some(at) = p.steps.iter().position(|&(k, ..)| k == 10) {
        let behind = p.steps.split_off(at);
        p.cut = true;
        for &(k, node, boxed) in &behind {
            if matches!(k, 6 | 7) && node != 0 && !p.steps.contains(&(7, node, 0)) {
                p.steps.push((7, node, 0));
            }
            if matches!(k, 6 | 7) && boxed != 0 && !p.steps.contains(&(7, 0, 1)) {
                p.steps.push((7, 0, 1));
            }
        }
    }
}

fn coarsen_vec(ps: &mut Vec<Pl>) {
    let mut out: Vec<Pl> = Vec::with_capacity(ps.len());
    for mut p in ps.drain(..) {
        coarsen(&mut p);
        if !out.contains(&p) {
            out.push(p);
        }
    }
    *ps = out;
}

fn coarse(mut origins: Vec<Vec<Pl>>) -> Vec<Vec<Pl>> {
    for ps in &mut origins {
        coarsen_vec(ps);
    }
    origins
}

pub(in crate::wf) fn traced<'n>(
    n: &Names,
    slots: usize,
    from: &'n [Pl],
    scratch: &Debit<'_>,
) -> Result<std::borrow::Cow<'n, [Pl]>, Error> {
    traced_origins(&n.origins, slots, from, scratch)
}

pub(super) fn traced_origins<'n>(
    origins: &[Vec<Pl>],
    slots: usize,
    from: &'n [Pl],
    scratch: &Debit<'_>,
) -> Result<std::borrow::Cow<'n, [Pl]>, Error> {
    let has = |p: &Pl| {
        p.root
            .checked_sub(slots)
            .and_then(|v| origins.get(v))
            .is_some_and(|o| !o.is_empty())
    };
    if !from.iter().any(has) {
        return Ok(std::borrow::Cow::Borrowed(from));
    }
    let mut out = from.to_vec();
    scratch.allocation::<Pl>(out.len())?;
    let mut at = 0;
    while let Some(p) = out.get(at).cloned() {
        scratch.check()?;
        at += 1;
        let Some(os) = p.root.checked_sub(slots).and_then(|v| origins.get(v)) else {
            continue;
        };
        for o in os {
            let q = extend_pl(o, &p.steps, p.cut);
            if !out.contains(&q) {
                scratch.reserve(&mut out, 1)?;
                scratch.allocation::<(u8, u32, u32)>(q.steps.len())?;
                out.push(q);
            }
        }
    }
    Ok(std::borrow::Cow::Owned(out))
}

pub(super) fn reaches_tagged(
    addrs: &[Vec<Pl>],
    origins: &[Vec<Pl>],
    slots: usize,
    fills: &Fills,
    initial: &[(Pl, Option<usize>)],
    writable_only: bool,
    scratch: &Debit<'_>,
) -> Result<Vec<(Pl, Option<usize>)>, Error> {
    let mut reached: Vec<(Pl, Option<usize>)> = Vec::new();
    let mut sources: Vec<(Pl, Option<usize>)> = Vec::new();
    scratch.reserve(&mut reached, initial.len())?;
    scratch.reserve(&mut sources, initial.len())?;
    for (p, tag) in initial {
        if !reached.iter().any(|(q, t)| q == p && t == tag) {
            scratch.allocation::<(u8, u32, u32)>(p.steps.len())?;
            reached.push((p.clone(), *tag));
        }
    }
    let mut r_at = 0;
    let mut s_at = 0;
    while r_at < reached.len() || s_at < sources.len() {
        scratch.check()?;
        if r_at < reached.len() {
            let (p, tag) = reached[r_at].clone();
            r_at += 1;
            if !sources.iter().any(|(q, t)| *q == p && *t == tag) {
                scratch.reserve(&mut sources, 1)?;
                scratch.allocation::<(u8, u32, u32)>(p.steps.len())?;
                sources.push((p.clone(), tag));
            }
            if let Some(os) = p.root.checked_sub(slots).and_then(|v| origins.get(v)) {
                for o in os {
                    let q = extend_pl(o, &p.steps, p.cut);
                    if !reached.iter().any(|(e, t)| *e == q && *t == tag) {
                        scratch.reserve(&mut reached, 1)?;
                        scratch.allocation::<(u8, u32, u32)>(q.steps.len())?;
                        reached.push((q, tag));
                    }
                }
            }
            continue;
        }
        let (p, tag) = sources[s_at].clone();
        s_at += 1;
        for &(to, from, carries_borrow) in &fills.copies {
            if !carries_borrow {
                continue;
            }
            for t in &addrs[to] {
                if !overlap(&p, t) {
                    continue;
                }
                for f in &addrs[from] {
                    let q = if p.root == t.root && !p.cut && t.steps.starts_with(&p.steps) {
                        f.clone()
                    } else if t.root == p.root && !t.cut && p.steps.starts_with(&t.steps) {
                        extend_pl(f, &p.steps[t.steps.len()..], p.cut)
                    } else {
                        Pl {
                            cut: true,
                            ..f.clone()
                        }
                    };
                    if !sources.iter().any(|(e, k)| *e == q && *k == tag) {
                        scratch.reserve(&mut sources, 1)?;
                        scratch.allocation::<(u8, u32, u32)>(q.steps.len())?;
                        sources.push((q, tag));
                    }
                }
            }
        }
        for &(to, from, writable) in &fills.lends {
            if writable_only && !writable {
                continue;
            }
            for t in &addrs[to] {
                if !overlap(&p, t) {
                    continue;
                }
                let within = t.root == p.root && !t.cut && p.steps.starts_with(&t.steps);
                for f in &addrs[from] {
                    let q = if within {
                        extend_pl(f, &p.steps[t.steps.len()..], p.cut)
                    } else {
                        f.clone()
                    };
                    if !reached.iter().any(|(e, k)| *e == q && *k == tag) {
                        scratch.reserve(&mut reached, 1)?;
                        scratch.allocation::<(u8, u32, u32)>(q.steps.len())?;
                        reached.push((q, tag));
                    }
                }
            }
        }
        for (k, (into, from, kept, writable)) in fills.puts.iter().enumerate() {
            if writable_only && !*writable {
                continue;
            }
            let next_tag = if *kept { Some(k) } else { tag };
            for t in into {
                if !overlap(&p, t) {
                    continue;
                }
                let deref_tail = if t.root == p.root && !t.cut && p.steps.starts_with(&t.steps) {
                    p.steps[t.steps.len()..]
                        .split_first()
                        .filter(|&(&(k, ..), _)| k == 6)
                        .map(|(_, rest)| rest)
                } else {
                    None
                };
                for q in from {
                    let next = match deref_tail {
                        Some(rest) => extend_pl(q, rest, p.cut),
                        None => q.clone(),
                    };
                    if !reached.iter().any(|(e, tk)| *e == next && *tk == next_tag) {
                        scratch.reserve(&mut reached, 1)?;
                        scratch.allocation::<(u8, u32, u32)>(next.steps.len())?;
                        reached.push((next, next_tag));
                    }
                }
            }
        }
    }
    Ok(reached)
}

pub(in crate::wf) fn reaches<'n>(
    n: &Names,
    slots: usize,
    from: &'n [Pl],
    writable_only: bool,
    scratch: &Debit<'_>,
) -> Result<std::borrow::Cow<'n, [Pl]>, Error> {
    if n.fills.is_empty() {
        return traced(n, slots, from, scratch);
    }
    let init: Vec<(Pl, Option<usize>)> = from.iter().map(|p| (p.clone(), None)).collect();
    let reached = reaches_tagged(
        &n.addrs,
        &n.origins,
        slots,
        &n.fills,
        &init,
        writable_only,
        scratch,
    )?;
    let mut out = Vec::with_capacity(reached.len());
    for (mut p, _) in reached {
        coarsen(&mut p);
        if !out.contains(&p) {
            out.push(p);
        }
    }
    Ok(std::borrow::Cow::Owned(out))
}

pub(in crate::wf) fn check_call(
    m: &Module,
    b: &Body,
    site: &CallSite,
    n: &Names,
    scratch: &Debit<'_>,
) -> Result<(), Error> {
    let sig = &m.signatures[site.signature.index()];
    let args = site.args.get(&b.pools.args).unwrap_or_default();
    let dest = usize::from(sig.dest.is_some());
    let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
    let slots = b.slots.len();
    let mutable = |i: usize, arg: Arg| match (arg, i.checked_sub(dest)) {
        (Arg::Address(_), None) => true,
        (_, None) => false,
        (_, Some(k)) => matches!(
            sig.params[k + skip],
            Param::Address {
                loan: Loan::Mut,
                ..
            } | Param::Borrow {
                loan: Loan::Mut,
                ..
            }
        ),
    };
    if !args.iter().enumerate().any(|(i, &a)| mutable(i, a)) {
        return Ok(());
    }
    let mut all_reaches = Vec::new();
    scratch.reserve(&mut all_reaches, args.len())?;
    let mut mut_reaches = Vec::new();
    scratch.reserve(&mut mut_reaches, args.len())?;
    for (i, &arg) in args.iter().enumerate() {
        let places = n.places(arg);
        if i < dest {
            // The call's `dest` is write-only storage for this call: do not expand
            // borrows written into it (including this call's own anchored outputs).
            let dest_places = traced(n, slots, places, scratch)?;
            all_reaches.push(dest_places.clone());
            mut_reaches.push(Some(dest_places));
        } else {
            all_reaches.push(reaches(n, slots, places, false, scratch)?);
            if mutable(i, arg) {
                mut_reaches.push(Some(reaches(n, slots, places, true, scratch)?));
            } else {
                mut_reaches.push(None);
            }
        }
    }
    let callee = match site.callee {
        Callee::Closure(c) => Some((c, reaches(n, slots, &n.addrs[c.index()], false, scratch)?)),
        _ => None,
    };
    let name = |arg: Arg| match arg {
        Arg::Address(a) => format!("a{}", a.0),
        Arg::Value(v) => format!("v{}", v.0),
    };
    for (i, &arg) in args.iter().enumerate() {
        let Some(mine) = &mut_reaches[i] else {
            continue;
        };
        for (j, places) in all_reaches.iter().enumerate() {
            if i == j
                || site.callee == Callee::Runtime(RtOp::ZeroBytes) && i.max(j) == 1 && i.min(j) == 0
            {
                continue;
            }
            for p in mine.iter() {
                scratch.check()?;
                refuse(
                    !places.iter().any(|q| overlap(p, q)),
                    Kind::MutOverlapsArgument,
                    || format!("{}: a mut place overlaps argument {j}", name(arg)),
                )
                .map_err(Error::Own)?;
            }
        }
        if let Some((closure_addr, places)) = &callee {
            for p in mine.iter() {
                scratch.check()?;
                let apart = !places.iter().any(|q| overlap(p, q));
                refuse(apart, Kind::MutOverlapsCallee, || {
                    format!(
                        "{}: a mut place overlaps closure callee a{}",
                        name(arg),
                        closure_addr.0
                    )
                })
                .map_err(Error::Own)?;
            }
        }
    }
    Ok(())
}
