use super::places::{At, Walked};
use super::*;

#[derive(Clone, Copy, Default)]
pub(super) struct Access {
    pub(super) shared: bool,
    pub(super) barrier: bool,
    pub(super) storage: usize,
}

impl Access {
    pub(super) fn carrier(&mut self, shared: bool) {
        self.shared |= shared;
        self.storage += 1;
    }

    pub(super) fn holder(&mut self) {
        *self = Self {
            barrier: true,
            ..Self::default()
        };
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(super) enum Permission {
    #[default]
    Writable,
    ViewCarrier,
    Frozen,
}

pub(super) fn shared_places(
    m: &Module,
    b: &Body,
    ats: &[Walked],
    modes: &own::modes::Modes,
    entry: &[ValueId],
    views: &[bool],
    scratch: &Debit<'_>,
) -> Result<Vec<Permission>, Error> {
    use Permission::{Frozen, ViewCarrier, Writable};
    let mut pointers = Vec::new();
    scratch.reserve(&mut pointers, b.values.len())?;
    pointers.resize(b.values.len(), Writable);
    for (&v, &view) in entry.iter().zip(views) {
        if view {
            pointers[v.index()] = Frozen;
        }
    }
    let mut places = Vec::new();
    scratch.reserve(&mut places, ats.len())?;
    places.resize(ats.len(), Writable);
    loop {
        scratch.check()?;
        let mut grew = false;
        for (i, w) in ats.iter().enumerate() {
            let base = modes.base[i].map_or(Writable, |v| pointers[v.index()]);
            places[i] = if w.access.shared {
                Frozen
            } else if w.access.barrier {
                Writable
            } else if base == ViewCarrier && (w.access.storage != 0 || w.carrier(m).is_none()) {
                Frozen
            } else {
                base
            };
        }
        let mut mark = |v: ValueId, permission| {
            let at = &mut pointers[v.index()];
            grew |= *at < permission;
            *at = (*at).max(permission);
        };
        for inst in &b.insts {
            match *inst {
                Inst::Pointer { result, address } => {
                    let i = address.index();
                    let permission =
                        if ats[i].carrier(m) == Some(super::places::CarrierAccess::View) {
                            places[i].max(ViewCarrier)
                        } else {
                            places[i]
                        };
                    mark(result, permission);
                }
                Inst::Read {
                    result, address, ..
                } if matches!(b.values[result.index()], Ty::Ptr(_)) => {
                    let info = &b.addresses[address.index()];
                    let data = info.steps.get(&b.pools.steps).and_then(|s| s.last())
                        == Some(&Step::Seq(SeqWord::Data));
                    if (data && places[address.index()] != Writable)
                        || ats[address.index()].view
                            && matches!(ats[address.index()].at, At::Value(Ty::Ptr(_)))
                    {
                        mark(result, Frozen);
                    }
                }
                _ => {}
            }
        }
        for e in &b.edges {
            for (a, p) in own_names::ptr_args(b, e) {
                if pointers[a.index()] > pointers[p.index()] {
                    pointers[p.index()] = pointers[a.index()];
                    grew = true;
                }
            }
        }
        if !grew {
            break;
        }
    }
    Ok(places)
}
