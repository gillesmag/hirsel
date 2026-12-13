use super::*;
use crate::wf::places::{At, CarrierAccess, Walked, unwrap_view};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::wf) enum Mode {
    Plain,
    Other,
    Null,
    Owned,
}

pub(in crate::wf) struct Modes {
    pub(in crate::wf) mode: Vec<Mode>,
    pub(in crate::wf) bit: Vec<u32>,
    pub(in crate::wf) owned: usize,
    pub(in crate::wf) base: Vec<Option<ValueId>>,
    pub(in crate::wf) holder: Vec<bool>,
    pub(in crate::wf) gives_up: bool,
    pub(in crate::wf) owning: Vec<bool>,
    pub(in crate::wf) buffers: Vec<bool>,
    pub(in crate::wf) owns_storage: Vec<bool>,
    pub(in crate::wf) region_installs: HashMap<(AddressId, ValueId), ValueId>,
}

impl Modes {
    pub(in crate::wf) fn owned(&self, v: ValueId) -> bool {
        self.mode[v.index()] == Mode::Owned
    }
    pub(in crate::wf) fn installs(&self, to: AddressId, block: ValueId) -> bool {
        self.owned(block) && self.owns_storage.get(to.index()).copied().unwrap_or(false)
    }
}

pub(in crate::wf) fn modes(
    m: &Module,
    sig: &Signature,
    b: &Body,
    ats: &[Walked],
    layouts: &mut crate::wf::own_names::Layouts<'_, '_>,
    scratch: &Debit<'_>,
) -> Result<Modes, Error> {
    let mut mode = Vec::new();
    scratch.reserve(&mut mode, b.values.len())?;
    let ptr = |v: ValueId| match b.values[v.index()] {
        Ty::Ptr(pt) => matches!(
            m.pointees.get(pt.index()),
            Some(
                Pointee::Node(_)
                    | Pointee::Storage(_)
                    | Pointee::Writer(_)
                    | Pointee::Token(TokenKind::Region)
            )
        ),
        _ => false,
    };
    mode.extend((0..b.values.len()).map(|v| {
        if ptr(ValueId(v as u32)) {
            Mode::Other
        } else {
            Mode::Plain
        }
    }));
    let mut holder = Vec::new();
    scratch.reserve(&mut holder, b.addresses.len())?;
    holder.extend(
        ats.iter()
            .map(|w| matches!(w.at, At::Pointer(_) | At::Counted(_))),
    );
    let mut base: Vec<Option<ValueId>> = Vec::new();
    scratch.reserve(&mut base, b.addresses.len())?;
    for a in &b.addresses {
        let v = match a.base {
            AddressBase::Value(v) => Some(v),
            AddressBase::Address(x) => base[x.index()],
            AddressBase::Slot(_) => None,
        };
        base.push(v);
    }
    let entry = b
        .blocks
        .first()
        .and_then(|k| k.params.get(&b.pools.values))
        .unwrap_or_default();
    let skip = usize::from(sig.dest.is_some());
    for (k, p) in sig.params.iter().enumerate() {
        if let (Param::Own(_), Some(&v)) = (p, entry.get(k + skip))
            && ptr(v)
        {
            mode[v.index()] = Mode::Owned;
        }
    }
    for i in &b.insts {
        match *i {
            Inst::Alloc { result, .. }
            | Inst::RegionOpen { result }
            | Inst::Share { to: result, .. }
                if ptr(result) =>
            {
                mode[result.index()] = Mode::Owned
            }
            Inst::Const { result, bits: 0 } if ptr(result) => mode[result.index()] = Mode::Null,
            Inst::Read {
                result,
                address,
                mode: ReadMode::Take,
            } if ptr(result) && (holder[address.index()] || data_word(b, address)) => {
                let w = &ats[address.index()];
                refuse(
                    !(data_word(b, address) && (w.view || w.buffer)),
                    Kind::ForgedOwner,
                    || {
                        format!(
                            "a{}: taking borrowed or region storage as an owner",
                            address.0
                        )
                    },
                )
                .map_err(Error::Own)?;
                mode[result.index()] = Mode::Owned
            }
            Inst::Call { call } => {
                let site = &b.calls[call.index()];
                let csig = &m.signatures[site.signature.index()];
                let results = site.results.get(&b.pools.values).unwrap_or_default();
                for (v, r) in results.iter().zip(&csig.results) {
                    if matches!(r, Result_::Own(_)) && ptr(*v) {
                        mode[v.index()] = Mode::Owned;
                    }
                }
            }
            _ => {}
        }
    }
    let mut param: Vec<Option<Mode>> = Vec::new();
    scratch.reserve(&mut param, b.values.len())?;
    param.resize(b.values.len(), None);
    let mut joined = Vec::new();
    scratch.reserve(&mut joined, b.values.len())?;
    joined.resize(b.values.len(), false);
    for k in b.blocks.iter().skip(1) {
        for v in k.params.get(&b.pools.values).unwrap_or_default() {
            joined[v.index()] = true;
        }
    }
    let at = |param: &[Option<Mode>], v: ValueId| {
        if joined[v.index()] {
            param[v.index()]
        } else {
            Some(mode[v.index()])
        }
    };
    loop {
        scratch.check()?;
        let mut grew = false;
        for e in &b.edges {
            for (a, p) in ptr_args(b, e).into_iter().filter(|&(_, p)| ptr(p)) {
                let Some(x) = at(&param, a) else { continue };
                let old = param[p.index()];
                let next = match (old, x) {
                    (None, x) => x,
                    (Some(y), x) if y == x => y,
                    (Some(Mode::Null), x) | (Some(x), Mode::Null) => x,
                    (Some(_), _) => {
                        refuse(false, Kind::ModeJoin, || {
                            format!(
                                "v{}: joins an owned pointer with one that owns nothing",
                                p.0
                            )
                        })
                        .map_err(|r| Error::Own(r.in_block(e.target.index())))?;
                        Mode::Owned
                    }
                };
                if old != Some(next) {
                    param[p.index()] = Some(next);
                    grew = true;
                }
            }
        }
        if !grew {
            break;
        }
    }
    for (v, p) in param.iter().enumerate() {
        if let Some(p) = p {
            mode[v] = *p;
        }
    }
    let mut bit = Vec::new();
    scratch.reserve(&mut bit, b.values.len())?;
    let mut owned = 0;
    for x in &mode {
        bit.push(if *x == Mode::Owned {
            owned += 1;
            owned as u32 - 1
        } else {
            u32::MAX
        });
    }
    let own_param = |site: &CallSite, k: usize| {
        let csig = &m.signatures[site.signature.index()];
        let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
        k.checked_sub(usize::from(csig.dest.is_some()))
            .and_then(|k| csig.params.get(k + skip))
            .is_some_and(|p| matches!(p, Param::Own(_)))
    };
    let mut region_installs = HashMap::new();
    let mut allocations = HashMap::new();
    for inst in &b.insts {
        if let Inst::Alloc {
            result,
            place: AllocPlace::Region(token),
            ..
        } = *inst
        {
            scratch.allocation::<(ValueId, ValueId)>(1)?;
            allocations.insert(result, token);
        }
    }
    let mut owns_storage = Vec::new();
    scratch.reserve(&mut owns_storage, b.addresses.len())?;
    owns_storage.resize(b.addresses.len(), false);
    for i in &b.insts {
        if let Inst::Carrier {
            to,
            kind: CarrierKind::Block { block, .. },
        } = *i
            && let Some(w) = ats.get(to.index())
        {
            if w.carrier(m) == Some(CarrierAccess::Buffer) {
                let r = allocations.get(&block).copied();
                refuse(
                    mode[block.index()] == Mode::Owned && r.is_some(),
                    Kind::ForgedOwner,
                    || format!("a{}: a buffer requires an owned region allocation", to.0),
                )
                .map_err(Error::Own)?;
                scratch.allocation::<((AddressId, ValueId), ValueId)>(1)?;
                region_installs.insert((to, block), r.expect("checked region allocation"));
            }
            owns_storage[to.index()] = !w.view && !unwrap_view(m, w.at.clone()).1;
        }
    }
    let gives_up = b.insts.iter().any(|i| match *i {
        Inst::Free { .. } | Inst::RegionClose { .. } | Inst::Release { .. } => true,
        Inst::Carrier {
            to,
            kind: CarrierKind::Block { block, .. },
        } => mode[block.index()] == Mode::Owned && owns_storage[to.index()],
        Inst::Store { address, value } => store_takes(b, &holder, &mode, address, value),
        Inst::Call { call } => {
            let site = &b.calls[call.index()];
            let args = site.args.get(&b.pools.args).unwrap_or_default();
            args.iter()
                .enumerate()
                .any(|(k, a)| matches!(*a, Arg::Value(v) if ptr(v) && own_param(site, k)))
        }
        _ => false,
    }) || b.terminators.iter().any(|t| {
        matches!(t, Terminator::Return(r) if r
            .get(&b.pools.values)
            .unwrap_or_default()
            .iter()
            .zip(&sig.results)
            .any(|(&v, r)| ptr(v) && matches!(r, Result_::Own(_))))
    });
    let mut buffers = Vec::new();
    if b.insts.iter().any(|i| {
        matches!(
            i,
            Inst::Copy { .. } | Inst::Drop { .. } | Inst::Carrier { .. }
        )
    }) {
        let rows = layouts.rows()?;
        scratch.reserve(&mut buffers, b.addresses.len())?;
        buffers.extend(ats.iter().map(|w| {
            w.carrier(m) == Some(CarrierAccess::Buffer)
                || matches!(w.at, At::Declared(t) if rows[t.index()].has_buffer)
        }));
    }
    let mut owning = Vec::new();
    let moves = b.insts.iter().any(|i| {
        matches!(
            i,
            Inst::Copy {
                transfer: Transfer::Move,
                ..
            }
        )
    });
    if moves {
        let rows = layouts.rows()?;
        scratch.reserve(&mut owning, b.addresses.len())?;
        owning.extend(b.addresses.iter().zip(&holder).map(|(a, &h)| {
            h || matches!(a.ty, PlaceTy::Declared(t) if rows.get(t.index()).is_some_and(|r| !r.plain))
        }));
    }
    Ok(Modes {
        mode,
        bit,
        owned,
        base,
        holder,
        gives_up,
        owning,
        buffers,
        owns_storage,
        region_installs,
    })
}

fn store_takes(
    b: &Body,
    holder: &[bool],
    mode: &[Mode],
    address: AddressId,
    value: ValueId,
) -> bool {
    if !matches!(b.values[value.index()], Ty::Ptr(_)) {
        return false;
    }
    if holder[address.index()] {
        return true;
    }
    let a = &b.addresses[address.index()];
    mode[value.index()] == Mode::Owned
        && (data_word(b, address)
            || matches!(a.base, AddressBase::Slot(_))
                && a.steps.get(&b.pools.steps).is_none_or(|s| s.is_empty()))
}

impl Modes {
    pub(in crate::wf) fn store_takes(&self, b: &Body, address: AddressId, value: ValueId) -> bool {
        store_takes(b, &self.holder, &self.mode, address, value)
    }
}

fn data_word(b: &Body, a: AddressId) -> bool {
    b.addresses[a.index()]
        .steps
        .get(&b.pools.steps)
        .and_then(|s| s.last())
        .is_some_and(|s| matches!(s, Step::Seq(SeqWord::Data)))
}

pub(in crate::wf) fn keeps(
    m: &Module,
    sig: &Signature,
    b: &Body,
    n: &Names,
    modes: &Modes,
    entry: usize,
    scratch: &Debit<'_>,
) -> Result<(), Error> {
    let slots = b.slots.len();
    let mut projected = Vec::new();
    for i in &b.insts {
        if let Inst::Call { call } = *i {
            let s = &m.signatures[b.calls[call.index()].signature.index()];
            if s.dest.is_none() && s.result_anchors().next().is_some() {
                scratch.reserve(&mut projected, 1)?;
                projected.push(call.index());
            }
        }
    }
    let origins = |v: ValueId| -> Result<Vec<usize>, Error> {
        let (mut out, mut seen) = (Vec::new(), Vec::new());
        let mut work = Vec::new();
        scratch.reserve(&mut work, n.vals[v.index()].len())?;
        work.extend(n.vals[v.index()].iter().map(|q| q.root));
        while let Some(r) = work.pop() {
            if seen.contains(&r) {
                continue;
            }
            scratch.reserve(&mut seen, 1)?;
            seen.push(r);
            let Some(&call) = r.checked_sub(slots + entry).and_then(|k| projected.get(k)) else {
                scratch.reserve(&mut out, 1)?;
                out.push(r);
                continue;
            };
            let site = &b.calls[call];
            let csig = &m.signatures[site.signature.index()];
            let args = site.args.get(&b.pools.args).unwrap_or_default();
            let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
            for k in csig.result_anchors() {
                let at = (k as usize).checked_sub(skip).and_then(|i| args.get(i));
                if let Some(Arg::Address(a)) = at {
                    let from = n.addrs[a.index()].iter().chain(&n.derefs[a.index()]);
                    scratch.reserve(&mut work, from.clone().count())?;
                    work.extend(from.map(|p| p.root));
                }
            }
        }
        Ok(out)
    };
    let skip = usize::from(sig.dest.is_some());
    let held = |root: usize| -> Option<Held> {
        let e = root.checked_sub(slots).filter(|&e| e < entry)?;
        match e.checked_sub(skip) {
            None => Some(Held::Result),
            Some(k) => Some(Held::Param(k as u32)),
        }
    };
    for (bi, block) in b.blocks.iter().enumerate() {
        for i in block.insts.get(&b.insts).unwrap_or_default() {
            let Inst::Store { address, value } = *i else {
                continue;
            };
            let Ty::Ptr(pt) = b.values[value.index()] else {
                continue;
            };
            if matches!(modes.mode[value.index()], Mode::Owned | Mode::Null)
                || matches!(
                    m.pointees.get(pt.index()),
                    Some(
                        Pointee::Static(_)
                            | Pointee::Function(_)
                            | Pointee::Descriptor(_)
                            | Pointee::Pack(_)
                            | Pointee::PackSlot(_)
                            | Pointee::PackEntry(_)
                    )
                )
            {
                continue;
            }
            for into in n.addrs[address.index()].iter().filter_map(|p| held(p.root)) {
                let lent = match into {
                    Held::Input(_) => unreachable!("a store target is an output"),
                    Held::Result => true,
                    Held::Param(k) => matches!(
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
                    ),
                };
                if !lent {
                    continue;
                }
                for root in origins(value)? {
                    let kept = held(root).is_some_and(|from| match from {
                        Held::Param(j) => sig.anchors.contains(&Kept {
                            fields: vec![],
                            into,
                            from: if matches!(
                                m.pointees[pt.index()],
                                Pointee::Token(TokenKind::Region)
                            ) {
                                KeptFrom::Region(j)
                            } else {
                                KeptFrom::Place(j)
                            },
                        }),
                        Held::Input(_) | Held::Result => false,
                    });
                    refuse(kept, Kind::BorrowEscape, || {
                        format!(
                            "v{}: a borrow of {} kept in a place the caller lent, without an anchor",
                            value.0,
                            if root < slots { "a local slot" } else { "a parameter" }
                        )
                    })
                    .map_err(|r| Error::Own(r.in_block(bi)))?;
                }
            }
        }
    }
    Ok(())
}
