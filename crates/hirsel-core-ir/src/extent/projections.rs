//! Follow projected pointers through every incoming edge. The owner of an
//! image object is the activation that evaluates its local static reference.
//! A callee can forward this ownership requirement through a borrowed formal.

use super::view_results::{place_field, typed_projection};
use super::*;
use hirsel_core_layout::FieldTy;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Root {
    Slot(SlotId),
    Formal(usize),
    Image(StaticId),
}

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct Target {
    pub root: Root,
    pub field: FieldTy,
    pub indirect: bool,
    /// The place is still inside this slot's borrowed copy of a holder of
    /// `root`. Only what the copy points to belongs to `root`.
    pub held: Option<SlotId>,
}

#[derive(Clone, Copy)]
enum Edge {
    Alias,
    Address(AddressId),
    /// The whole-slot address of a borrowed holder, read from its source.
    Held(SlotId, AddressId),
    ListElement {
        carrier: PlaceTy,
        element: PlaceTy,
    },
    Result {
        parameter: PlaceTy,
        result: PlaceTy,
        indirect: bool,
    },
}

impl Edge {
    fn apply(self, m: &Module, b: &Body, target: Option<Target>) -> Option<Target> {
        if let Self::Held(slot, id) = self {
            let field = place_field(b.slots[slot.index()]);
            return match target {
                Some(t)
                    if matches!(t.root, Root::Formal(_)) && Some(&t.field) == field.as_ref() =>
                {
                    Some(Target {
                        held: Some(slot),
                        ..t
                    })
                }
                // Any other source keeps the copy's own storage as the root.
                _ => Self::Address(id).apply(
                    m,
                    b,
                    Some(Target {
                        root: Root::Slot(slot),
                        field: field?,
                        indirect: false,
                        held: None,
                    }),
                ),
            };
        }
        let mut target = target?;
        match self {
            Self::Alias | Self::Held(..) => {}
            Self::Address(id) => {
                let info = &b.addresses[id.index()];
                if matches!(target.root, Root::Image(_))
                    && info.steps.get(&b.pools.steps)?.contains(&Step::Deref)
                {
                    return None;
                }
                if info.steps.get(&b.pools.steps)?.contains(&Step::Deref) {
                    target.indirect = true;
                    target.held = None;
                }
                target.field = typed_projection(m, target.field, info, b)?;
            }
            Self::ListElement { carrier, element } => {
                if matches!(target.root, Root::Image(_)) || place_field(carrier)? != target.field {
                    return None;
                }
                let FieldTy::Seq(item) = sequence_edge(&m.types, carrier)? else {
                    return None;
                };
                if place_field(element).as_ref() != Some(item.as_ref())
                    && !matches!(element, PlaceTy::Declared(t) if m.types[t.index()].held.as_ref() == Some(item.as_ref()))
                {
                    return None;
                }
                target.field = place_field(element)?;
                target.indirect = true;
                target.held = None;
            }
            Self::Result {
                parameter,
                result,
                indirect,
            } => {
                if matches!(target.root, Root::Image(_)) && indirect {
                    return None;
                }
                if place_field(parameter)? != target.field
                    && !matches!(parameter, PlaceTy::Declared(t) if m.types[t.index()].held.as_ref() == Some(&target.field))
                {
                    return None;
                }
                if indirect {
                    target.indirect = true;
                    target.held = None;
                }
                target.field = place_field(result)?;
            }
        }
        Some(target)
    }
}

#[derive(Default)]
pub(crate) struct Origins {
    targets: Vec<Vec<Option<Target>>>,
    pub projected: Vec<bool>,
}

impl Origins {
    pub(crate) fn new(
        b: &Body,
        m: &Module,
        signatures: &[Signature],
        signature: &Signature,
        summaries: &[Option<Vec<Arm>>],
    ) -> Self {
        let nv = b.values.len();
        let names = nv + b.addresses.len();
        let mut targets = vec![Vec::new(); names];
        let mut projected = vec![false; names];
        let mut edges = vec![Vec::new(); names];
        let mut defined = vec![false; names];
        let mut connect = |src: usize, dst: usize, op| {
            edges[src].push((dst, op));
            defined[dst] = true;
        };
        let target = |root, place| {
            place_field(place).map(|field| Target {
                root,
                field,
                indirect: false,
                held: None,
            })
        };
        for (i, (&v, param)) in b.blocks[0]
            .params
            .get(&b.pools.values)
            .unwrap()
            .iter()
            .skip(usize::from(signature.dest.is_some()))
            .zip(&signature.params)
            .enumerate()
        {
            if let Param::Address {
                place,
                loan: Loan::View | Loan::Mut,
            } = *param
            {
                targets[v.index()].push(target(Root::Formal(i), place));
            }
        }
        let elements = super::list_projection::elements(b);
        let holders = borrowed_holders(b, signatures);
        for (i, a) in b.addresses.iter().enumerate() {
            let id = AddressId(i as u32);
            if let Some(&header) = elements.get(&id) {
                connect(
                    nv + header.index(),
                    nv + i,
                    Edge::ListElement {
                        carrier: b.addresses[header.index()].ty,
                        element: a.ty,
                    },
                );
                continue;
            }
            match a.base {
                AddressBase::Slot(s) if !holders[s.index()].is_empty() => {
                    for &from in &holders[s.index()] {
                        connect(nv + from.index(), nv + i, Edge::Held(s, id));
                    }
                }
                AddressBase::Slot(s) => {
                    targets[nv + i].push(Edge::Address(id).apply(
                        m,
                        b,
                        target(Root::Slot(s), b.slots[s.index()]),
                    ));
                }
                AddressBase::Address(base) => connect(nv + base.index(), nv + i, Edge::Address(id)),
                AddressBase::Value(base) => connect(base.index(), nv + i, Edge::Address(id)),
            }
        }

        for inst in &b.insts {
            match *inst {
                Inst::ReadStatic { result, data } => {
                    if let Static::Aggregate { ty, .. } = m.statics[data.index()] {
                        targets[result.index()]
                            .push(target(Root::Image(data), PlaceTy::Declared(ty)));
                    }
                }
                Inst::Pointer { result, address } => {
                    connect(nv + address.index(), result.index(), Edge::Alias)
                }
                Inst::Call { call } => {
                    let c = &b.calls[call.index()];
                    let sig = &signatures[c.signature.index()];
                    if sig.dest.is_some()
                        || !matches!(sig.results.as_slice(), [Ty::Ptr(_)])
                        || sig.anchors.is_empty()
                    {
                        continue;
                    }
                    let out = c.results.get(&b.pools.values).unwrap()[0].index();
                    projected[out] = true;

                    let args = c.args.get(&b.pools.args).unwrap();
                    let arms = match c.callee {
                        Callee::Direct(f) => summaries[f.index()].as_ref(),
                        _ => None,
                    };
                    if let Some(arms) = arms {
                        for &(i, result, indirect) in arms.iter() {
                            let Param::Address { place, .. } = sig.params[i] else {
                                unreachable!("view-result arms only reference address parameters")
                            };
                            let Arg::Address(actual) = args[i] else {
                                unreachable!(
                                    "the calling convention supplies an address argument for an address parameter"
                                )
                            };
                            connect(
                                nv + actual.index(),
                                out,
                                Edge::Result {
                                    parameter: place,
                                    result,
                                    indirect,
                                },
                            );
                        }
                    } else {
                        targets[out].push(None);
                    }
                }
                _ => {}
            }
        }
        for e in &b.edges {
            for (&a, &p) in e.args.get(&b.pools.values).unwrap().iter().zip(
                b.blocks[e.target.index()]
                    .params
                    .get(&b.pools.values)
                    .unwrap(),
            ) {
                connect(a.index(), p.index(), Edge::Alias);
            }
        }
        let mut work = Vec::new();
        for i in 0..names {
            if !defined[i] && !projected[i] && targets[i].is_empty() {
                targets[i].push(None);
            }
            if !targets[i].is_empty() || projected[i] {
                work.push(i)
            }
        }
        while let Some(i) = work.pop() {
            for &(j, op) in &edges[i] {
                let mut changed = projected[i] && !projected[j];
                projected[j] |= projected[i];
                for k in 0..targets[i].len() {
                    let next = op.apply(m, b, targets[i][k].clone());
                    if !targets[j].contains(&next) {
                        targets[j].push(next);
                        changed = true;
                    }
                }
                if changed {
                    work.push(j)
                }
            }
        }
        Self { targets, projected }
    }

    pub fn targets(&self, name: usize) -> &[Option<Target>] {
        &self.targets[name]
    }
}

pub type Arm = (usize, PlaceTy, bool);

/// The sources of each slot that only ever holds a bitwise copy of another
/// place and is never written, dropped or moved through any name derived from
/// it. Such a slot lends its holder: following the copy reaches what the
/// source reaches. A slot with any other use has no sources.
fn borrowed_holders(b: &Body, signatures: &[Signature]) -> Vec<Vec<AddressId>> {
    let mut sources = vec![Vec::new(); b.slots.len()];
    let whole = |a: AddressId| match b.addresses[a.index()] {
        AddressInfo {
            base: AddressBase::Slot(s),
            ty,
            steps,
        } if steps.len == 0 && ty == b.slots[s.index()] => Some(s),
        _ => None,
    };
    for inst in &b.insts {
        if let Inst::Copy { to, from, .. } = *inst
            && let Some(s) = whole(to)
            && b.addresses[from.index()].ty == b.slots[s.index()]
            && !sources[s.index()].contains(&from)
        {
            sources[s.index()].push(from);
        }
    }
    for (i, a) in b.addresses.iter().enumerate() {
        if let AddressBase::Slot(s) = a.base
            && whole(AddressId(i as u32)).is_none()
        {
            sources[s.index()].clear();
        }
    }
    if sources.iter().all(Vec::is_empty) {
        return sources;
    }
    let from = super::provenance(b, signatures);
    let nv = b.values.len();
    let mut written = |name: usize| {
        for &s in &from[name] {
            sources[s as usize].clear();
        }
    };
    for inst in &b.insts {
        match *inst {
            Inst::Address { .. }
            | Inst::Pointer { .. }
            | Inst::Read { .. }
            | Inst::Case { .. }
            | Inst::StorageLive { .. }
            | Inst::StorageDead { .. } => {}
            Inst::Copy { to, .. } => {
                if whole(to).is_none() {
                    written(nv + to.index());
                }
            }
            Inst::Call { call } => {
                let c = &b.calls[call.index()];
                let sig = &signatures[c.signature.index()];
                let skip = usize::from(sig.dest.is_some());
                if let Callee::Indirect(v) = c.callee {
                    written(v.index());
                }
                for (k, arg) in c.args.get(&b.pools.args).unwrap().iter().enumerate() {
                    match *arg {
                        Arg::Address(_)
                            if k >= skip
                                && matches!(
                                    sig.params.get(k - skip),
                                    Some(Param::Address {
                                        loan: Loan::View,
                                        ..
                                    })
                                ) => {}
                        Arg::Address(a) => written(nv + a.index()),
                        Arg::Value(v) => written(v.index()),
                    }
                }
            }
            _ => operands(b, inst).0.into_iter().for_each(&mut written),
        }
    }
    sources
}
