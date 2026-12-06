use super::*;

impl Ctx<'_> {
    /// Whether `a` and `b` provably share bytes: one is the other or lies
    /// inside it (same root, one path a prefix of the other).
    pub(super) fn overlaps(&self, a: AddressId, b: AddressId) -> bool {
        match (self.root(a), self.root(b)) {
            (Some((x, p)), Some((y, q))) => x == y && (p.starts_with(&q) || q.starts_with(&p)),
            _ => false,
        }
    }
    /// The address `a`'s base resolves through: its base address, or the address
    /// a `pointer` result was taken from. `None` at a root (a slot, a `view` or
    /// `take` parameter, or a pointer of unknown origin). [`Self::chains`]
    /// refuses a cycle of these and charges every hop before any check follows
    /// them.
    fn up(&self, a: AddressId) -> Option<AddressId> {
        match self.b.addresses.get(a.index())?.base {
            AddressBase::Address(x) => Some(x),
            AddressBase::Value(v) if !self.views.iter().any(|&(w, _)| w == v) => {
                self.pointers.get(&v).copied()
            }
            _ => None,
        }
    }
    /// The place `a` names: the root (a slot or an incoming pointer) and every
    /// step from it, following [`Self::up`], `deref` steps included. A place
    /// behind a pointer the root holds is still the root's: a write through a
    /// `view` parameter's box writes the viewed value, and two places share
    /// bytes when one path is a prefix of the other. `None` at an address out
    /// of range.
    pub(super) fn root(&self, mut a: AddressId) -> Option<(AddressBase, Vec<Step>)> {
        let mut path = Vec::new();
        loop {
            let info = self.b.addresses.get(a.index())?;
            let steps = info.steps.get(&self.b.pools.steps).unwrap_or_default();
            path.extend(steps.iter().rev().copied());
            match self.up(a) {
                Some(x) => a = x,
                None => {
                    path.reverse();
                    return Some((info.base, path));
                }
            }
        }
    }
    /// Every address reaches its root in finitely many hops. A base address comes
    /// first, but a `pointer` result may name an address based on itself, so walk
    /// each chain once, charging every hop to the depth budget, and refuse a cycle
    /// as ill-formed.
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
                    Some(x) => at = x.index(),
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
