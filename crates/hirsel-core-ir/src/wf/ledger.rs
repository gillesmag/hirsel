use super::facts::{Ledger, Part};
use super::own_names::Pl;
use super::{Error, Refusal, RefusalKind as Kind, refuse};
use crate::decode::Debit;
use crate::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::wf) enum Event {
    Open(Pl),
    Close(Pl),
    Walk(Pl),
    Elem,
    Seal,
    Strand,
    Guard(bool),
    Dead(Pl, Pl),
    Fill(Pl, Pl),
    Reach(Pl, Pl),
    Touch(Pl, Pl),
    Retire(Pl),
    Vacant,
}

pub(in crate::wf) fn covers(w: &Pl, h: &Pl) -> bool {
    !w.cut && !h.cut && w.root == h.root && h.steps.starts_with(&w.steps)
}

fn addresses(inst: &Inst) -> impl Iterator<Item = AddressId> {
    let (a, b) = match *inst {
        Inst::Address { address, .. }
        | Inst::Pointer { address, .. }
        | Inst::Read { address, .. }
        | Inst::Store { address, .. }
        | Inst::Case { address, .. }
        | Inst::SetCase { address, .. }
        | Inst::Drop { address, .. } => (Some(address), None),
        Inst::PutLanes { to, .. } => (Some(to), None),
        Inst::Copy { to, from, .. } | Inst::Move { to, from, .. } => (Some(to), Some(from)),
        _ => (None, None),
    };
    a.into_iter().chain(b)
}

pub(in crate::wf) fn events(b: &Body, l: &Ledger, gi: usize, inst: &Inst, out: &mut Vec<Event>) {
    out.clear();
    let elem = |a: AddressId| l.elem.get(a.index()).and_then(Option::as_ref);
    let entry = |a: AddressId| {
        l.entry
            .get(a.index())
            .and_then(Option::as_ref)
            .map(|(e, _)| e.clone())
    };
    let group =
        |a: AddressId| entry(a).or_else(|| l.row.get(a.index()).and_then(Option::as_ref).cloned());
    let word = |a: AddressId| l.word.get(a.index()).copied().unwrap_or(false);
    let dead = |a: AddressId, k: &Pl| match group(a) {
        Some(g) => Event::Dead(g, k.clone()),
        None => Event::Open(k.clone()),
    };
    let fill = |a: AddressId, k: &Pl| match group(a) {
        Some(g) => Event::Fill(g, k.clone()),
        None => Event::Close(k.clone()),
    };
    let walk = |a: AddressId, k: &Pl| match group(a) {
        Some(g) => Event::Reach(g, k.clone()),
        None => Event::Walk(k.clone()),
    };
    let touch = |a: AddressId, k: &Pl| match group(a) {
        Some(g) => Event::Touch(g, k.clone()),
        None => Event::Elem,
    };
    let access = |a: AddressId, out: &mut Vec<Event>| {
        if let Some(k) = elem(a) {
            out.push(touch(a, k));
        }
    };
    if l.vacant.contains(&gi) {
        out.push(Event::Vacant);
    }
    for a in addresses(inst) {
        if let Some(k) = l.under.get(a.index()).and_then(Option::as_ref) {
            out.push(Event::Walk(k.clone()));
        }
    }
    match *inst {
        Inst::Address { address, .. } => match l.entry.get(address.index()) {
            Some(Some((e, Part::Meta))) => out.push(Event::Reach(e.clone(), e.clone())),
            _ => {
                if let Some(k) = elem(address) {
                    out.push(walk(address, k));
                }
            }
        },
        Inst::Pointer { address, .. } => {
            if let Some(k) = elem(address) {
                out.push(match group(address) {
                    Some(g) => Event::Touch(g, k.clone()),
                    None => Event::Walk(k.clone()),
                });
            }
        }
        Inst::Read { address, mode, .. } => match (elem(address), mode) {
            (Some(k), ReadMode::Take) => out.push(dead(address, k)),
            (Some(k), _) => out.push(touch(address, k)),
            (None, _) => {}
        },
        Inst::Case { address, .. } | Inst::SetCase { address, .. } => access(address, out),
        Inst::PutLanes { to, .. } => access(to, out),
        Inst::Store { address, .. } => {
            match (elem(address), entry(address)) {
                (Some(_), Some(e)) if l.retire.contains(&gi) => out.push(Event::Retire(e)),
                (Some(k), _) => out.push(fill(address, k)),
                (None, _) => {}
            }
            if word(address) {
                out.extend([Event::Seal, Event::Guard(false)]);
            }
        }
        Inst::Copy {
            to,
            from,
            len,
            transfer,
        } => {
            let whole = len == CopyLen::Whole;
            match (elem(from), transfer, whole) {
                (Some(k), Transfer::Move, true) => out.push(dead(from, k)),
                (Some(_), Transfer::Move, false) if !l.unproven.contains(&gi) => {}
                (Some(_), Transfer::Move, false) => out.push(Event::Strand),
                (Some(k), _, _) => out.push(touch(from, k)),
                (None, ..) => {}
            }
            match elem(to) {
                Some(k) if whole => out.push(fill(to, k)),
                Some(k) => out.push(touch(to, k)),
                None => {}
            }
            if word(to) {
                out.extend([Event::Seal, Event::Guard(false)]);
            }
        }
        Inst::Move { to, from, .. } => {
            access(from, out);
            access(to, out);
            if word(to) {
                out.extend([Event::Seal, Event::Guard(false)]);
            }
        }
        Inst::Drop { address, .. } => match elem(address) {
            Some(k) => out.push(dead(address, k)),
            None => out.push(Event::Seal),
        },
        Inst::Const { .. }
        | Inst::ReadStatic { .. }
        | Inst::FunctionRef { .. }
        | Inst::DescriptorRef { .. }
        | Inst::Unary { .. }
        | Inst::Binary { .. }
        | Inst::Compare { .. }
        | Inst::Convert { .. }
        | Inst::IntArith { .. }
        | Inst::MulAdd { .. }
        | Inst::ScalarUnary { .. }
        | Inst::StorageLive { .. }
        | Inst::StorageDead { .. }
        | Inst::LayoutConst { .. }
        | Inst::CompactWidth { .. }
        | Inst::Simd { .. }
        | Inst::SimdTernary { .. }
        | Inst::SimdShuffle { .. }
        | Inst::SimdExtract { .. }
        | Inst::BuiltinUse { .. }
        | Inst::Prefetch { .. } => {}
        Inst::SeqPush { .. }
        | Inst::SeqPop { .. }
        | Inst::SeqTruncate { .. }
        | Inst::Exchange { .. }
        | Inst::Carrier { .. } => {
            out.push(Event::Seal);
            if l.length_checked(inst) {
                out.push(Event::Guard(!l.unproven.contains(&gi)));
            }
            match *inst {
                Inst::SeqPush { from, .. } => out.extend(elem(from).map(|k| dead(from, k))),
                Inst::SeqPop { to, .. } => out.extend(elem(to).map(|k| fill(to, k))),
                _ => {}
            }
        }
        _ => out.push(Event::Seal),
    }
    if inst.fail(b).is_some() {
        if matches!(inst, Inst::Drop { .. }) {
            out.push(Event::Seal);
        } else if out.first() != Some(&Event::Seal) {
            out.insert(0, Event::Seal);
        }
    }
}

#[derive(Default)]
pub(in crate::wf) struct Hole {
    dead: Vec<Pl>,
    entry: Option<Pl>,
}

impl Hole {
    fn open(&self) -> String {
        match self.dead.as_slice() {
            [one] => format!("{one:?}"),
            many => format!("{many:?}"),
        }
    }

    fn within(&self, e: &Pl) -> bool {
        self.dead.is_empty() || self.entry.as_ref() == Some(e)
    }

    fn under_dead(&self, k: &Pl) -> bool {
        self.dead.iter().any(|h| covers(h, k) && !covers(k, h))
    }

    fn meets_dead(&self, k: &Pl) -> bool {
        self.dead.iter().any(|h| covers(h, k) || covers(k, h))
    }

    pub(in crate::wf) fn apply(&mut self, e: &Event) -> Result<(), Refusal> {
        let none = |what: &str, h: &Self| {
            refuse(h.dead.is_empty(), Kind::ElementHole, || {
                format!("{what} while {} is dead", h.open())
            })
        };
        let entry = |en: &Pl, bad: bool, what: &str, h: &Self| {
            refuse(h.within(en) && !bad, Kind::ElementHole, || {
                format!("{what} in {en:?} while {} is dead", h.open())
            })
        };
        match e {
            Event::Open(k) => {
                none("an element place dies", self)?;
                self.dead = vec![k.clone()];
                self.entry = None;
            }
            Event::Close(k) => {
                let all = self.dead.iter().all(|h| covers(k, h));
                refuse(all, Kind::ElementHole, || {
                    format!("an element is written while {} is dead", self.open())
                })?;
                self.dead.clear();
                self.entry = None;
            }
            Event::Walk(k) => {
                let through = self.dead.iter().any(|h| !covers(k, h));
                refuse(!through, Kind::ElementHole, || {
                    format!("an element is reached while {} is dead", self.open())
                })?;
            }
            Event::Elem | Event::Seal => {
                refuse(self.dead.is_empty(), Kind::ElementHole, || {
                    format!("element place {} is dead here", self.open())
                })?;
            }
            Event::Strand => refuse(false, Kind::ElementHole, || {
                "a ranged move out of an owning carrier's elements leaves them dead".into()
            })?,
            Event::Guard(ok) => refuse(*ok, Kind::LenWord, || {
                "an owning carrier's length or storage changes outside a proven closed \
                 length instruction"
                    .into()
            })?,
            Event::Dead(en, k) => {
                entry(en, self.meets_dead(k), "a place dies", self)?;
                self.dead.push(k.clone());
                self.entry = Some(en.clone());
            }
            Event::Fill(en, k) => {
                entry(en, self.under_dead(k), "a place is written", self)?;
                self.dead.retain(|h| !covers(k, h));
                if self.dead.is_empty() {
                    self.entry = None;
                }
            }
            Event::Reach(en, k) => entry(en, self.under_dead(k), "a place is reached", self)?,
            Event::Touch(en, k) => entry(en, self.meets_dead(k), "a place is used", self)?,
            Event::Retire(en) => {
                entry(en, false, "an entry is retired", self)?;
                self.dead.clear();
                self.entry = None;
            }
            Event::Vacant => refuse(false, Kind::ElementHole, || {
                "a map entry's key or value is reached, the entry used whole, or its meta \
                 written non-zero, where it is not proven Live"
                    .into()
            })?,
        }
        Ok(())
    }

    pub(in crate::wf) fn end(&self) -> Result<(), Refusal> {
        refuse(self.dead.is_empty(), Kind::ElementHole, || {
            format!("element place {} is dead at the block's end", self.open())
        })
    }
}

pub(super) fn check(b: &Body, l: &Ledger, budget: &Debit<'_>) -> Result<(), Error> {
    if !l.any() {
        return Ok(());
    }
    let scratch = budget.scratch();
    let mut out = Vec::new();
    for (bi, block) in b.blocks.iter().enumerate() {
        scratch.check()?;
        let insts = block.insts.get(&b.insts).unwrap_or_default();
        let first = block.insts.start as usize;
        let mut hole = Hole::default();
        for (k, inst) in insts.iter().enumerate() {
            events(b, l, first + k, inst, &mut out);
            for e in &out {
                hole.apply(e)
                    .map_err(|r| Error::Own(r.within(format_args!("i{k}")).in_block(bi)))?;
            }
        }
        hole.end().map_err(|r| Error::Own(r.in_block(bi)))?;
    }
    Ok(())
}
