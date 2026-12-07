use super::*;
use std::collections::HashMap;

/// Where each address's place starts (crate docs, "Loans"), for [`Ctx::root`].
#[derive(Default)]
pub(super) struct Roots {
    /// A pointer value whose place is another address's: a `pointer` result,
    /// at the address it was taken from, or a pointer read out of a holder
    /// word, behind that word.
    hops: HashMap<ValueId, (AddressId, Hop)>,
}

#[derive(Clone, Copy)]
enum Hop {
    Pointer,
    Loaded,
}

impl Roots {
    /// The hops of `b`; [`Ctx::chains`] then checks every hop.
    pub(super) fn new(
        b: &Body,
        ats: &[places::Walked],
        scratch: &Debit<'_>,
    ) -> Result<Self, Error> {
        let mut hops = HashMap::new();
        for i in &b.insts {
            let hop = match *i {
                Inst::Pointer { result, address } => (result, address, Hop::Pointer),
                Inst::Read {
                    result,
                    address,
                    mode: ReadMode::Bits | ReadMode::Take,
                } => match ats.get(address.index()).map(|w| &w.at) {
                    Some(places::At::Pointer(_) | places::At::Counted(_)) => {
                        (result, address, Hop::Loaded)
                    }
                    _ => continue,
                },
                _ => continue,
            };
            scratch.allocation::<(ValueId, (AddressId, Hop))>(2)?;
            hops.insert(hop.0, (hop.1, hop.2));
        }
        Ok(Self { hops })
    }
}

impl Ctx<'_> {
    /// The address `a`'s base resolves through, and whether the hop reads a
    /// holder word: its base address, the address a `pointer` result was
    /// taken from, or the holder word a pointer was read out of. `None` at a
    /// root (a slot, an address parameter, or a pointer of unknown origin).
    /// [`Self::chains`] refuses a cycle of these and charges every hop before
    /// any check follows them.
    fn up(&self, a: AddressId) -> Option<(AddressId, Option<Hop>)> {
        match self.b.addresses.get(a.index())?.base {
            AddressBase::Address(x) => Some((x, None)),
            AddressBase::Value(v) => self.roots.hops.get(&v).map(|&(x, h)| (x, Some(h))),
            AddressBase::Slot(_) => None,
        }
    }
    /// The place `a` names: the root (a slot or an incoming pointer) and every
    /// step from it, following [`Self::up`]. A pointer read out of a holder
    /// word adds the `deref` of that word, so `a deref field k` and a walk from
    /// a pointer read out of `a` are one place, with one path. `None` at an
    /// address out of range.
    pub(super) fn root(&self, mut a: AddressId) -> Option<(AddressBase, Vec<Step>)> {
        let mut path = Vec::new();
        loop {
            let info = self.b.addresses.get(a.index())?;
            let steps = info.steps.get(&self.b.pools.steps).unwrap_or_default();
            path.extend(steps.iter().rev().copied());
            match self.up(a) {
                Some((x, hop)) => {
                    if let Some(Hop::Loaded) = hop {
                        path.push(Step::Deref);
                    }
                    a = x;
                }
                None => {
                    path.reverse();
                    return Some((info.base, path));
                }
            }
        }
    }
    /// Every address reaches its root in finitely many hops. A base address comes
    /// first, but a `pointer` or loaded result may name an address based on
    /// itself, so walk each chain once, charging every hop to the depth budget,
    /// and refuse a cycle as ill-formed.
    pub(super) fn chains(&self, scratch: &Debit<'_>) -> Result<(), Error> {
        const ON_WALK: usize = usize::MAX;
        let mut hops: Vec<usize> = Vec::new();
        scratch.reserve(&mut hops, self.b.addresses.len())?;
        hops.resize(self.b.addresses.len(), 0);
        let mut walk = Vec::new();
        for start in 0..self.b.addresses.len() {
            let mut at = start;
            let below = loop {
                match hops.get(at) {
                    None => break 0,
                    Some(&ON_WALK) => {
                        return Err(Error::Invalid(format!("a{at}: cyclic pointer base")));
                    }
                    Some(&0) => {}
                    Some(&n) => break n,
                }
                scratch.reserve(&mut walk, 1)?;
                walk.push(at);
                hops[at] = ON_WALK;
                match self.up(AddressId(at as u32)) {
                    Some((x, _)) => at = x.index(),
                    None => break 0,
                }
            };
            for (k, a) in walk.drain(..).rev().enumerate() {
                let n = below + k + 1;
                scratch.check_depth(n)?;
                hops[a] = n;
            }
        }
        Ok(())
    }
}
