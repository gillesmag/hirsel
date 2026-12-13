use super::*;

pub(super) fn view_install(modes: &Modes, to: AddressId, block: ValueId) -> bool {
    modes.owned(block) && !modes.installs(to, block)
}

pub(super) fn stored_owner(modes: &Modes, b: &Body, address: AddressId, value: ValueId) -> bool {
    modes.owned(value) && !modes.store_takes(b, address, value)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn copied(
    l: &Names,
    copies: &[(usize, usize, usize, bool)],
    projected: &mut Vec<Vec<Pl>>,
    stores: &mut Vec<(usize, usize)>,
    first: usize,
    slots: Option<usize>,
    carried: &mut Vec<bool>,
    activations: &mut Vec<Activation<usize>>,
    allow_region_only: Option<&dyn Fn(usize) -> bool>,
    scratch: &Debit<'_>,
) -> Result<(), Error> {
    let mut k = 0;
    while k < stores.len() {
        scratch.check()?;
        let (a, v) = stores[k];
        k += 1;
        if !carried[k - 1] {
            continue;
        }
        for &(index, to, from, region_only) in copies {
            if region_only && !allow_region_only.is_some_and(|f| f(v)) {
                continue;
            }
            scratch.check()?;
            let Some(to) = projection::copied(l, projected, to, from, a, slots, scratch)? else {
                continue;
            };
            let target = if let Some(i) = stores
                .iter()
                .enumerate()
                .position(|(i, s)| *s == (to, v) && carried[i])
            {
                i
            } else {
                scratch.reserve(stores, 1)?;
                scratch.reserve(carried, 1)?;
                stores.push((to, v));
                carried.push(true);
                stores.len() - 1
            };
            activate(
                activations,
                index,
                first + target,
                Some(first + k - 1),
                false,
                scratch,
            )?;
        }
    }
    Ok(())
}

pub(super) fn exits(
    sig: &Signature,
    own: &Own<'_>,
    entry: &[ValueId],
    ctx: &Sources<'_>,
    carried: &[bool],
    holder_lends: &[bool],
    regions: &region_tokens::Origins,
    scratch: &Debit<'_>,
) -> Result<Vec<(Id, Id, bool, bool)>, Error> {
    let skip = usize::from(own.has_dest);
    let formal = |root: usize| {
        let k = entry.iter().position(|v| own.slots + v.index() == root)?;
        Some(match k.checked_sub(skip) {
            Some(i) => Held::Param(i as u32),
            None => Held::Result,
        })
    };
    let output = |root| match formal(root)? {
        Held::Result => Some(Held::Result),
        Held::Param(k)
            if matches!(
                sig.params.get(k as usize),
                Some(
                    Param::Address {
                        loan: Loan::Mut,
                        ..
                    } | Param::Borrow {
                        loan: Loan::Mut,
                        ..
                    }
                )
            ) =>
        {
            Some(Held::Param(k))
        }
        _ => None,
    };
    let mut exits = Vec::new();
    for (e, &(a, v)) in ctx.stores.iter().enumerate() {
        if !carried[e] {
            continue;
        }
        for target in ctx.addr(a) {
            let Some(into) = output(target.root) else {
                continue;
            };
            let original_input = v
                .checked_sub(own.b.values.len())
                .and_then(|i| ctx.snapshots.get(i))
                .and_then(|s| match s {
                    region_tokens::Source::Input(j, _) => Some(*j),
                    _ => None,
                });
            let place_anchored = original_input.is_some_and(|j| {
                Held::Param(j) == into || sig.anchors.iter().any(|k| {
                    k.into == into
                        && matches!(k.from, KeptFrom::Place(x) | KeptFrom::RegionOf(x) if x == j)
                        && k.fields.len() <= target.steps.len()
                        && k.fields
                            .iter()
                            .zip(&target.steps)
                            .all(|(&f, &step)| step == (0, f, 0))
                })
            });
            let permits = place_anchored
                || regions.by_value.get(&v).is_none_or(|tokens| {
                    tokens.iter().all(|&token| {
                        let Some(Held::Param(j)) = formal(own.slots + token) else {
                            return false;
                        };
                        sig.anchors.iter().any(|k| {
                            k.into == into
                                && k.from == KeptFrom::Region(j)
                                && k.fields.len() <= target.steps.len()
                                && k.fields
                                    .iter()
                                    .zip(&target.steps)
                                    .all(|(&f, &step)| step == (0, f, 0))
                        })
                    })
                });
            scratch.reserve(&mut exits, 1)?;
            exits.push((
                Id::Hold(e as u32),
                Id::Armed(e as u32),
                into == Held::Result,
                permits,
            ));
        }
    }
    for (i, &(to, _)) in ctx.lends.iter().enumerate() {
        if !holder_lends[i] {
            continue;
        }
        let e = (ctx.stores.len() + i) as u32;
        for target in ctx.addr(to) {
            if let Some(into) = output(target.root) {
                scratch.reserve(&mut exits, 1)?;
                exits.push((Id::Hold(e), Id::Armed(e), into == Held::Result, false));
            }
        }
    }
    Ok(exits)
}

pub(super) struct Activation<I> {
    pub(super) index: usize,
    pub(super) target: I,
    pub(super) source: Option<I>,
    on_failure: bool,
}

pub(super) fn activate(
    acts: &mut Vec<Activation<usize>>,
    index: usize,
    target: usize,
    source: Option<usize>,
    on_failure: bool,
    scratch: &Debit<'_>,
) -> Result<(), Error> {
    scratch.reserve(acts, 1)?;
    acts.push(Activation {
        index,
        target,
        source,
        on_failure,
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn call(
    m: &Module,
    sig: &Signature,
    args: &[Arg],
    skip: usize,
    index: usize,
    ctx: &mut Sources<'_>,
    carried: &mut Vec<bool>,
    copies: &mut Vec<(usize, usize, usize, bool)>,
    acts: &mut Vec<Activation<usize>>,
    scratch: &Debit<'_>,
) -> Result<(), Error> {
    let dest = usize::from(sig.dest.is_some());
    for keep in &sig.anchors {
        let arg = |k: u32| {
            (k as usize)
                .checked_sub(skip)
                .and_then(|i| args.get(dest + i))
        };
        if let KeptFrom::Place(j) | KeptFrom::RegionOf(j) = keep.from {
            let out = match keep.into {
                Held::Result if dest != 0 => args.first(),
                Held::Param(k) => arg(k),
                Held::Input(_) | Held::Result => None,
            };
            let region_only = matches!(keep.from, KeptFrom::RegionOf(_));
            if let (Some(Arg::Address(to)), Some(Arg::Address(from))) = (out, arg(j)) {
                let to = projection::fields(
                    ctx.l,
                    &mut ctx.projected,
                    to.index(),
                    &keep.fields,
                    scratch,
                )?;
                scratch.reserve(copies, 1)?;
                copies.push((index, to, from.index(), region_only));
            }
            continue;
        }
        let KeptFrom::Region(j) = keep.from else {
            continue;
        };
        let token = match arg(j) {
            Some(Arg::Value(v)) => v.index(),
            Some(Arg::Address(a)) => {
                let id = ctx.l.vals.len() + ctx.snapshots.len();
                scratch.reserve(&mut ctx.snapshots, 1)?;
                ctx.snapshots.push(region_tokens::Source::Word(index, *a));
                id
            }
            None => continue,
        };
        if let Held::Input(k) = keep.into {
            let places = match arg(k) {
                Some(Arg::Address(a)) => ctx.addr(a.index()).to_vec(),
                Some(Arg::Value(v)) => ctx.l.vals[v.index()].clone(),
                None => return Err(Error::Invalid("region input has no argument".into())),
            };
            let mut selected = Vec::new();
            for p in places {
                let steps: Vec<_> = keep.fields.iter().map(|&f| (0, f, 0)).collect();
                scratch.reserve(&mut selected, 1)?;
                selected.push(extend(&p, &steps, false));
            }
            let target = projection::intern(ctx.l, &mut ctx.projected, None, selected, scratch)?;
            scratch.reserve(&mut ctx.requirements, 1)?;
            ctx.requirements.push((index, target, token));
            continue;
        }
        let out = match keep.into {
            Held::Result if dest != 0 => args.first(),
            Held::Input(_) => continue,
            Held::Param(k) => arg(k),
            Held::Result => None,
        };
        if let Some(Arg::Address(a)) = out {
            activate(
                acts,
                index,
                ctx.stores.len(),
                None,
                matches!(keep.into, Held::Param(_)),
                scratch,
            )?;
            scratch.reserve(&mut ctx.stores, 1)?;
            scratch.reserve(carried, 1)?;
            let to = if keep.into == Held::Result
                && keep.fields.is_empty()
                && let Some(result) = sig.dest
                && let Some(payload) = projection::region_payload(m, result, scratch)?
            {
                projection::part(ctx.l, &mut ctx.projected, a.index(), &[payload], scratch)?
            } else {
                projection::fields(ctx.l, &mut ctx.projected, a.index(), &keep.fields, scratch)?
            };
            ctx.stores.push((to, token));
            carried.push(true);
        }
    }

    Ok(())
}

pub(super) fn compact(
    acts: Vec<Activation<usize>>,
    bits: &HashMap<Id, u32>,
    scratch: &Debit<'_>,
) -> Result<HashMap<usize, Vec<Activation<u32>>>, Error> {
    let mut result = HashMap::<_, Vec<_>>::new();
    for a in acts {
        let bit = |k| bits.get(&Id::Armed(k as u32)).copied();
        let Some(target) = bit(a.target) else {
            continue;
        };
        let source = a
            .source
            .map(|src| bit(src).expect("copy checks its source hold"));
        scratch.allocation::<Activation<u32>>(1)?;
        result.entry(a.index).or_default().push(Activation {
            index: a.index,
            target,
            source,
            on_failure: a.on_failure,
        });
    }
    Ok(result)
}

impl Stale {
    pub(in crate::wf) fn activated(
        &self,
        index: usize,
        now: &[u8],
        pending: &mut Vec<(u32, bool)>,
    ) {
        pending.clear();
        for a in self.activations.get(&index).into_iter().flatten() {
            if a.source.is_none_or(|b| now[self.at + b as usize] != 0) {
                pending.push((a.target, a.on_failure));
            }
        }
    }

    pub(in crate::wf) fn arm(&self, pending: &[(u32, bool)], now: &mut [u8], failed: bool) {
        for &(bit, on_failure) in pending {
            if !failed || on_failure {
                now[self.at + bit as usize] = 1;
                if let Some(listeners) = self.on_arm.get(&bit) {
                    for &(reach, armed_via, hold_via, hold_e) in listeners {
                        if now[self.at + reach as usize] != 0 {
                            now[self.at + armed_via as usize] = 1;
                            if now[self.at + hold_e as usize] != 0 {
                                now[self.at + hold_via as usize] = 1;
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn mut_holes(
    own: &Own<'_>,
    sig: &Signature,
    dropped: &[bool],
    scratch: &Debit<'_>,
) -> Result<Vec<usize>, Error> {
    let mut holes = Vec::new();
    for (a, &buffer) in own.modes.buffers.iter().enumerate() {
        if !buffer || !dropped[a] {
            continue;
        }
        for p in &own.n.addrs[a] {
            let param = p
                .root
                .checked_sub(own.slots + usize::from(own.has_dest))
                .and_then(|i| sig.params.get(i));
            if matches!(
                param,
                Some(Param::Address {
                    loan: Loan::Mut,
                    ..
                })
            ) && !p.steps.iter().any(|&(k, ..)| matches!(k, 6 | 7))
                && let Some(q) = own.tracked.iter().position(|t| t == p)
            {
                scratch.reserve(&mut holes, 1)?;
                push(&mut holes, q);
            }
        }
    }
    Ok(holes)
}

pub(super) fn payload_case(tag: &Pl, targets: &[Pl]) -> Option<u32> {
    let case = |p: &Pl| match p.steps.get(tag.steps.len()) {
        Some(&(1, c, _)) if over(tag, p) => Some(c),
        _ => None,
    };
    let c = case(targets.first()?)?;
    targets.iter().all(|p| case(p) == Some(c)).then_some(c)
}

pub(super) fn copy_source(body: &Body, inst: &Inst) -> Option<(AddressId, AddressId, bool)> {
    match *inst {
        Inst::Call { call } => {
            let site = body.calls.get(call.index())?;
            if !matches!(
                site.callee,
                Callee::Runtime(
                    RtOp::LocatorElement { .. }
                        | RtOp::LocatorField { .. }
                        | RtOp::LocatorStep { .. }
                        | RtOp::SeqIndexElement { .. }
                )
            ) {
                return None;
            }
            let [Arg::Address(to), Arg::Address(from), ..] = site.args.get(&body.pools.args)?
            else {
                return None;
            };
            Some((*to, *from, false))
        }
        Inst::Copy {
            to, from, transfer, ..
        } => Some((to, from, transfer == Transfer::Lend)),
        Inst::Move { to, from, .. } => Some((to, from, false)),
        Inst::Carrier {
            to,
            kind:
                CarrierKind::Slice { from, .. }
                | CarrierKind::Column { from, .. }
                | CarrierKind::MapGroups { from }
                | CarrierKind::LocatorWindow { from }
                | CarrierKind::FrozenView { from },
        } => Some((to, from, true)),
        _ => None,
    }
}

pub(super) fn holds<'a>(
    ctx: &'a Sources<'_>,
    regions: &region_tokens::Origins,
    scratch: &Debit<'_>,
) -> Result<(Vec<&'a [Pl]>, ByRoot<(u32, bool)>), Error> {
    let l = ctx.l;
    let mut out = Vec::new();
    let mut holds: Vec<&[Pl]> = Vec::new();
    let mut held: ByRoot<(u32, bool)> = ByRoot::new();
    scratch.reserve(&mut holds, ctx.stores.len() + ctx.lends.len())?;
    for &(a, v) in &ctx.stores {
        out.clear();
        for o in l.vals.get(v).into_iter().flatten() {
            ctx.resolve(o, 3, &mut out);
        }
        if let Some(tokens) = regions.by_value.get(&v) {
            for &token in tokens {
                for p in l.vals.get(token).into_iter().flatten() {
                    scratch.reserve(&mut out, 1)?;
                    push(&mut out, p.clone());
                }
            }
        }
        for o in out.drain(..) {
            held.push(o, (holds.len() as u32, false), scratch)?;
        }
        holds.push(ctx.addr(a));
    }
    for &(to, from) in &ctx.lends {
        for o in &l.addrs[from] {
            held.push(o.clone(), (holds.len() as u32, true), scratch)?;
        }
        holds.push(ctx.addr(to));
    }
    for &(to, _) in &ctx.shared_places {
        scratch.reserve(&mut holds, 1)?;
        holds.push(ctx.addr(to));
    }
    Ok((holds, held))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn copies(
    m: &Module,
    b: &Body,
    l: &Names,
    ctx: &mut Sources<'_>,
    copies: &[(usize, usize, usize, bool)],
    carried: &mut Vec<bool>,
    holder_lends: &mut Vec<bool>,
    lend_sites: Vec<usize>,
    share_sites: Vec<usize>,
    activations: &mut Vec<Activation<usize>>,
    scratch: &Debit<'_>,
) -> Result<usize, Error> {
    let is_region = |v: usize| {
        v >= b.values.len()
            || matches!(
                b.values[v],
                Ty::Ptr(pt) if m.pointees[pt.index()] == Pointee::Token(TokenKind::Region)
            )
    };
    copied(
        l,
        copies,
        &mut ctx.projected,
        &mut ctx.stores,
        0,
        Some(ctx.slots),
        carried,
        activations,
        Some(&is_region),
        scratch,
    )?;
    for (k, index) in lend_sites.into_iter().enumerate() {
        activate(
            activations,
            index,
            ctx.stores.len() + k,
            None,
            false,
            scratch,
        )?;
    }
    copied(
        l,
        copies,
        &mut ctx.projected,
        &mut ctx.lends,
        ctx.stores.len(),
        None,
        holder_lends,
        activations,
        None,
        scratch,
    )?;
    let first_share = ctx.stores.len() + ctx.lends.len();
    let mut follows = Vec::new();
    scratch.reserve(&mut follows, share_sites.len())?;
    follows.resize(share_sites.len(), true);
    for (i, index) in share_sites.into_iter().enumerate() {
        activate(activations, index, first_share + i, None, false, scratch)?;
    }
    copied(
        l,
        copies,
        &mut ctx.projected,
        &mut ctx.shared_places,
        first_share,
        None,
        &mut follows,
        activations,
        None,
        scratch,
    )?;
    Ok(first_share)
}
