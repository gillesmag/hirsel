use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Roots {
    hops: HashMap<ValueId, (AddressId, Hop)>,
}

#[derive(Clone, Copy)]
pub(super) enum Hop {
    Pointer,
    Loaded,
}

impl Roots {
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

impl Roots {
    pub(super) fn up(&self, b: &Body, a: AddressId) -> Option<(AddressId, Option<Hop>)> {
        match b.addresses.get(a.index())?.base {
            AddressBase::Address(x) => Some((x, None)),
            AddressBase::Value(v) => self.hops.get(&v).map(|&(x, h)| (x, Some(h))),
            AddressBase::Slot(_) => None,
        }
    }

    pub(super) fn resolve(&self, b: &Body, mut a: AddressId) -> Option<(AddressBase, Vec<Step>)> {
        let mut path = Vec::new();
        loop {
            let info = b.addresses.get(a.index())?;
            let steps = info.steps.get(&b.pools.steps).unwrap_or_default();
            path.extend(steps.iter().rev().copied());
            match self.up(b, a) {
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
}

impl Ctx<'_> {
    fn up(&self, a: AddressId) -> Option<(AddressId, Option<Hop>)> {
        self.roots.up(self.b, a)
    }
    pub(super) fn root(&self, a: AddressId) -> Option<(AddressBase, Vec<Step>)> {
        self.roots.resolve(self.b, a)
    }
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
