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
}

#[derive(Clone, Copy)]
enum Edge {
    Alias,
    Address(AddressId),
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
        let mut target = target?;
        match self {
            Self::Alias => {}
            Self::Address(id) => {
                let info = &b.addresses[id.index()];
                if matches!(target.root, Root::Image(_))
                    && info.steps.get(&b.pools.steps)?.contains(&Step::Deref)
                {
                    return None;
                }
                target.indirect |= info.steps.get(&b.pools.steps)?.contains(&Step::Deref);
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
                target.indirect |= indirect;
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
        for (i, a) in b.addresses.iter().enumerate() {
            let id = AddressId(i as u32);
            if let Some(&(header, carrier)) = elements.get(&id) {
                connect(
                    header.index(),
                    nv + i,
                    Edge::ListElement {
                        carrier,
                        element: a.ty,
                    },
                );
                continue;
            }
            match a.base {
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
                    let sig = &m.signatures[c.signature.index()];
                    if sig.dest.is_some() || sig.results != [Ty::Ptr] || sig.anchors.is_empty() {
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
                                unreachable!()
                            };
                            let Arg::Address(actual) = args[i] else {
                                unreachable!()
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
