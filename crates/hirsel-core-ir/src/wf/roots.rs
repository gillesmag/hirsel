use super::*;
use std::collections::{HashMap, HashSet};

/// Where each address's place starts (crate docs, "Loans"), for [`Ctx::root`].
#[derive(Default)]
pub(super) struct Roots {
    /// A pointer value whose place is another address's: a `pointer` result,
    /// at the address it was taken from, or a pointer read out of a holder
    /// word, behind that word (with the node type when the word is counted).
    hops: HashMap<ValueId, (AddressId, Hop)>,
    /// By address: the counted node types its walk from its base address
    /// dereferences.
    nodes: Vec<Vec<TypeId>>,
    /// The constant values, whose `byte` steps name a window `own_flow`
    /// compares exactly.
    constants: HashSet<ValueId>,
}

#[derive(Clone, Copy)]
enum Hop {
    Pointer,
    Loaded(Option<TypeId>),
}

impl Roots {
    /// The hops, node types and constants of `b`; [`Ctx::chains`] then checks
    /// every hop.
    pub(super) fn new(
        b: &Body,
        ats: &[places::Walked],
        scratch: &Debit<'_>,
    ) -> Result<Self, Error> {
        let mut hops = HashMap::new();
        let mut constants = HashSet::new();
        for i in &b.insts {
            let hop = match *i {
                Inst::Pointer { result, address } => (result, address, Hop::Pointer),
                Inst::Read {
                    result,
                    address,
                    mode: ReadMode::Bits | ReadMode::Take,
                } => match ats.get(address.index()).map(|w| &w.at) {
                    Some(places::At::Pointer(_)) => (result, address, Hop::Loaded(None)),
                    Some(places::At::Counted(t)) => (result, address, Hop::Loaded(Some(*t))),
                    _ => continue,
                },
                Inst::Const { result, .. } => {
                    scratch.allocation::<ValueId>(2)?;
                    constants.insert(result);
                    continue;
                }
                _ => continue,
            };
            scratch.allocation::<(ValueId, (AddressId, Hop))>(2)?;
            hops.insert(hop.0, (hop.1, hop.2));
        }
        let mut nodes = Vec::new();
        scratch.reserve(&mut nodes, ats.len())?;
        nodes.extend(ats.iter().map(|w| w.counted.clone()));
        Ok(Self {
            hops,
            nodes,
            constants,
        })
    }
}

impl Ctx<'_> {
    /// Whether `a` and `b` may share bytes, in this order:
    /// 1. one root: one path is a prefix of the other, a run-time step
    ///    matching any run-time step (two constant `byte` windows reached
    ///    through no `deref` are `own_flow`'s to compare), or both part before
    ///    a `deref` of a counted node of one type;
    /// 2. both behind a counted node of one type: yes, whatever their roots,
    ///    since two slots can hold one node;
    /// 3. otherwise no: distinct slots and address parameters are kept apart
    ///    by the caller's loans, and `own_flow` follows block parameters.
    pub(super) fn overlaps(&self, a: AddressId, b: AddressId) -> bool {
        let (Some((x, p)), Some((y, q))) = (self.root(a, true), self.root(b, true)) else {
            return true;
        };
        let (m, n) = (self.nodes(a), self.nodes(b));
        let shared = m.iter().any(|t| n.contains(t));
        if x != y {
            return shared;
        }
        // `own_flow` compares constant windows only up to the first `deref`.
        let window = |s: &Step| matches!(s, Step::Byte(v) if self.roots.constants.contains(v));
        let runtime = |s: &Step| matches!(s, Step::Index(_) | Step::Element(_) | Step::Byte(_));
        let split = p.iter().zip(&q).enumerate().position(|(i, (s, t))| {
            let windows = window(s) && window(t) && !p[..i].contains(&Step::Deref);
            s != t && !(runtime(s) && runtime(t) && !windows)
        });
        // Paths that part before a `deref` in each go through two holder
        // words, which may hold one counted node.
        let derefs = |r: &[Step], d: usize| r[d..].contains(&Step::Deref);
        split.is_none_or(|d| shared && derefs(&p, d) && derefs(&q, d))
    }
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
    /// step from it, following [`Self::up`], `deref` steps included. With
    /// `loads`, a place behind a holder is the holder's: a pointer read out of
    /// a holder word adds the `deref` of that word, so `a deref field k` and a
    /// walk from a pointer read out of `a` are one place for two loans. A
    /// write behind a loaded pointer is not a write of the holder (crate docs,
    /// "Logs"), so [`Self::writes`] stops there. `None` at an address out of
    /// range.
    pub(super) fn root(&self, mut a: AddressId, loads: bool) -> Option<(AddressBase, Vec<Step>)> {
        let mut path = Vec::new();
        loop {
            let info = self.b.addresses.get(a.index())?;
            let steps = info.steps.get(&self.b.pools.steps).unwrap_or_default();
            path.extend(steps.iter().rev().copied());
            match self.up(a) {
                Some((_, Some(Hop::Loaded(_)))) if !loads => {}
                Some((x, hop)) => {
                    if let Some(Hop::Loaded(_)) = hop {
                        path.push(Step::Deref);
                    }
                    a = x;
                    continue;
                }
                None => {}
            }
            path.reverse();
            return Some((info.base, path));
        }
    }
    /// The counted node types the place `a` names lies behind.
    fn nodes(&self, mut a: AddressId) -> Vec<TypeId> {
        let mut nodes = Vec::new();
        loop {
            nodes.extend(self.roots.nodes.get(a.index()).into_iter().flatten());
            match self.up(a) {
                Some((x, hop)) => {
                    if let Some(Hop::Loaded(Some(t))) = hop {
                        nodes.push(t);
                    }
                    a = x;
                }
                None => return nodes,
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
