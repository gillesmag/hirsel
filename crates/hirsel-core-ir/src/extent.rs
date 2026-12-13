use crate::*;
use std::collections::{HashMap, HashSet};

mod budget;
pub(crate) use budget::use_after_end_with_budget;
mod input_slots;
mod list_projection;
mod moves;
pub use input_slots::forward_inputs;
pub use moves::{MOVE_BYTES, forward_moves};
mod operands;
pub(crate) mod projections;
mod taken_results;
mod view_results;
pub use view_results::{
    ViewContracts, ViewImports, ViewUses, result_contract_candidate,
    specialize as specialize_view_results, specialize_unit as specialize_view_unit,
};
pub(crate) use view_results::{check_view_returns, projected_summaries};
mod return_slots;
pub use operands::{operands, terminator_uses};
pub(crate) use operands::{visit_operands, visit_terminator_uses};
pub use return_slots::ReturnSlots;
mod needed;
pub use needed::place_slots;
pub(crate) use needed::slot_conflicts;
use needed::{anchored_views, needed_ranges, targets};

pub(crate) type Point = (u32, u32);

pub(crate) struct Slots {
    pub lives: Vec<Vec<Point>>,
    pub deads: Vec<Vec<Point>>,
    pub uses: Vec<Vec<Point>>,
}

fn provenance(b: &Body, signatures: &[Signature]) -> Vec<Vec<u32>> {
    provenance_with_result(b, signatures, None)
}

fn provenance_with_result(
    b: &Body,
    signatures: &[Signature],
    formal: Option<ValueId>,
) -> Vec<Vec<u32>> {
    provenance_with_formals(b, signatures, formal.as_slice())
}

fn provenance_with_formals(
    b: &Body,
    signatures: &[Signature],
    formals: &[ValueId],
) -> Vec<Vec<u32>> {
    budget::provenance(
        b,
        signatures,
        formals,
        &crate::decode::DecodeBudget::built().debit(),
    )
    .expect("a walk over a built module is never refused")
}

pub(crate) struct SlotFacts {
    pub uses: Vec<Vec<Point>>,
    pub from: Vec<Vec<u32>>,
    pub escapes: Vec<bool>,
}

pub(crate) fn slot_facts(b: &Body, signatures: &[Signature]) -> SlotFacts {
    let from = provenance(b, signatures);
    SlotFacts {
        uses: slots_with(b, &from).uses,
        escapes: escaping(b, signatures, &from, Loans::Direct, 0),
        from,
    }
}

pub(crate) fn slots(b: &Body, signatures: &[Signature]) -> Slots {
    slots_with(b, &provenance(b, signatures))
}

fn slots_with(b: &Body, from: &[Vec<u32>]) -> Slots {
    let k = b.slots.len();
    let mut out = Slots {
        lives: vec![vec![]; k],
        deads: vec![vec![]; k],
        uses: vec![vec![]; k],
    };
    let n = b.values.len();
    let mut seen: Vec<u32> = vec![];
    let mut note =
        |uses: &mut Vec<Vec<Point>>, names: &mut dyn Iterator<Item = usize>, at: Point| {
            seen.clear();
            for name in names {
                for &s in &from[name] {
                    if !seen.contains(&s) {
                        seen.push(s);
                        uses[s as usize].push(at);
                    }
                }
            }
        };
    for (bi, blk) in b.blocks.iter().enumerate() {
        let insts = blk.insts.get(&b.insts).unwrap_or_default();
        for (j, inst) in insts.iter().enumerate() {
            let at = (bi as u32, j as u32);
            match *inst {
                Inst::StorageLive { slot } => out.lives[slot.index()].push(at),
                Inst::StorageDead { slot } => out.deads[slot.index()].push(at),
                Inst::Address { address, .. } => {
                    note(&mut out.uses, &mut std::iter::once(n + address.index()), at)
                }
                _ => {
                    let (uses, _) = operands(b, inst);
                    note(&mut out.uses, &mut uses.into_iter(), at);
                }
            }
        }
        let at = (bi as u32, insts.len() as u32);
        note(&mut out.uses, &mut terminator_uses(b, bi).into_iter(), at);
    }
    out
}

fn predecessors(b: &Body) -> Vec<Vec<Point>> {
    let mut preds = vec![vec![]; b.blocks.len()];
    for (bi, blk) in b.blocks.iter().enumerate() {
        let insts = blk.insts.get(&b.insts).unwrap_or_default();
        for (j, inst) in insts.iter().enumerate() {
            if let Some(f) = inst.fail(b) {
                preds[f.index()].push((bi as u32, j as u32));
            }
        }
        for t in targets(b, bi) {
            preds[t].push((bi as u32, insts.len() as u32));
        }
    }
    preds
}

pub(crate) fn use_after_end(b: &Body, signatures: &[Signature]) -> Option<(Point, usize)> {
    use_after_end_with_budget(b, signatures, &crate::decode::DecodeBudget::built().debit())
        .expect("a walk over a built module is never refused")
}

pub fn share_slots(b: &mut Body, signatures: &[Signature]) {
    let k = b.slots.len();
    let mut types = HashSet::new();
    if !b.slots.iter().any(|t| !types.insert(*t)) {
        return;
    }
    let from = provenance(b, signatures);
    let mut escapes = escaping(b, signatures, &from, Loans::Escape, 0);
    needed::preserve_guards(b, &from, &mut escapes);
    needed::preserve_fills(b, signatures, &from, &mut escapes);
    for address in b.frame_obligations() {
        if let AddressBase::Slot(slot) = b.addresses[address.index()].base {
            escapes[slot.index()] = true;
        }
    }
    let mut count: HashMap<PlaceTy, u32> = HashMap::new();
    for s in (0..k).filter(|&s| !escapes[s]) {
        *count.entry(b.slots[s]).or_default() += 1;
    }
    let candidates: Vec<usize> = (0..k)
        .filter(|&s| !escapes[s] && count[&b.slots[s]] > 1)
        .collect();
    if candidates.is_empty() {
        return;
    }
    let n = candidates.len();
    let ranges = needed_ranges(b, &from, &candidates);
    let mut map: Vec<u32> = (0..k as u32).collect();
    let mut shared = vec![false; k];
    let mut occupied: Vec<Vec<(u32, u32, u32)>> = vec![vec![]; n];
    let mut classes: HashMap<PlaceTy, Vec<u32>> = HashMap::new();
    for (c, &s) in candidates.iter().enumerate() {
        if ranges[c].is_empty() {
            continue;
        }
        let class = classes.entry(b.slots[s]).or_default();
        let free = |h: u32| {
            let taken = &occupied[h as usize];
            ranges[c].iter().all(|&(rb, from, to)| {
                let i = taken.partition_point(|&(tb, tf, _)| (tb, tf) <= (rb, to));
                i == 0 || taken[i - 1].0 != rb || taken[i - 1].2 < from
            })
        };
        let into = class.iter().copied().find(|&h| free(h)).unwrap_or_else(|| {
            class.push(c as u32);
            c as u32
        });
        let home = candidates[into as usize];
        if home != s {
            map[s] = home as u32;
            shared[home] = true;
        }
        let taken = &mut occupied[into as usize];
        for &(rb, from, to) in &ranges[c] {
            let i = taken.partition_point(|&(tb, tf, _)| (tb, tf) < (rb, from));
            taken.insert(i, (rb, from, to));
        }
    }
    if !shared.iter().any(|&x| x) {
        return;
    }
    let mut index = vec![u32::MAX; k];
    let mut kept = vec![];
    for s in 0..k {
        if map[s] == s as u32 {
            index[s] = kept.len() as u32;
            kept.push(b.slots[s]);
        }
    }
    let home = |s: SlotId| map[s.index()] as usize;
    for info in &mut b.addresses {
        if let AddressBase::Slot(s) = &mut info.base {
            *s = SlotId(index[home(*s)]);
        }
    }
    let mut insts = Vec::with_capacity(b.insts.len());
    let mut anchors = Vec::with_capacity(b.insts.len());
    for bi in 0..b.blocks.len() {
        let r = b.blocks[bi].insts;
        let at = insts.len() as u32;
        for j in r.start as usize..(r.start + r.len) as usize {
            let mut inst = b.insts[j].clone();
            match &mut inst {
                Inst::StorageDead { slot } if shared[home(*slot)] => continue,
                Inst::StorageLive { slot } | Inst::StorageDead { slot } => {
                    *slot = SlotId(index[home(*slot)]);
                }
                _ => {}
            }
            insts.push(inst);
            anchors.push(b.inst_anchors[j]);
        }
        b.blocks[bi].insts = PoolRange::new(at, insts.len() as u32 - at);
    }
    b.insts = insts;
    b.inst_anchors = anchors;
    b.slots = kept;
}

#[derive(Clone, Copy, PartialEq)]
enum Loans {
    Escape,
    Direct,
    Scoped,
    Typed,
}

fn escaping(
    b: &Body,
    signatures: &[Signature],
    from: &[Vec<u32>],
    loans: Loans,
    extra: usize,
) -> Vec<bool> {
    let n = b.values.len();
    let mut out = vec![false; b.slots.len() + extra];
    let mut mark = |name: usize| {
        for &s in &from[name] {
            out[s as usize] = true;
        }
    };
    for inst in &b.insts {
        match *inst {
            Inst::Address { .. } | Inst::Pointer { .. } => {}
            Inst::Call { call } => {
                let site = &b.calls[call.index()];
                match site.callee {
                    Callee::Indirect(x) | Callee::PackExport(x) => mark(x.index()),
                    Callee::Closure(a) => mark(n + a.index()),
                    Callee::Direct(_) | Callee::Runtime(_) => {}
                }
                let sig = signatures.get(site.signature.index());
                let dest = sig.is_some_and(|g| g.dest.is_some());
                let received = matches!(loans, Loans::Scoped | Loans::Typed)
                    && matches!(
                        site.callee,
                        Callee::Runtime(
                            RtOp::Receive { .. }
                                | RtOp::ReceiveUntil { .. }
                                | RtOp::TryReceive { .. }
                        )
                    );
                let sent = loans != Loans::Escape
                    && matches!(
                        site.callee,
                        Callee::Runtime(RtOp::Send { .. } | RtOp::TrySend { .. })
                    );
                let lent = received
                    || sent
                    || loans != Loans::Escape && matches!(site.callee, Callee::Direct(_))
                    || loans == Loans::Typed
                        && matches!(site.callee, Callee::Indirect(_) | Callee::Closure(_));
                let anchored =
                    !received && sig.is_some_and(|g| g.dest.is_some() || !g.results.is_empty());
                let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
                for (i, arg) in site
                    .args
                    .get(&b.pools.args)
                    .unwrap_or_default()
                    .iter()
                    .enumerate()
                {
                    if dest && i == 0 && (lent || loans == Loans::Escape) {
                        continue;
                    }
                    if lent && matches!(arg, Arg::Address(_)) {
                        let param = sig.and_then(|g| g.params.get(i - usize::from(dest) + skip));
                        let held = matches!(
                            param,
                            Some(Param::Address {
                                loan: Loan::Mut,
                                ..
                            })
                        ) && if loans == Loans::Typed {
                            sig.is_some_and(|g| {
                                g.returns_pointer() || g.result_keeps(i - usize::from(dest) + skip)
                            })
                        } else {
                            anchored
                        };
                        if !held {
                            continue;
                        }
                    }
                    mark(match *arg {
                        Arg::Value(x) => x.index(),
                        Arg::Address(x) => n + x.index(),
                    });
                }
            }
            Inst::Alloc {
                place: AllocPlace::LentFrame(storage),
                ..
            } => {
                mark(n + storage.index());
                for name in operands(b, inst).0 {
                    if name < n {
                        mark(name);
                    }
                }
            }
            Inst::Carrier { kind, .. } => {
                match kind {
                    CarrierKind::Frame { storage, .. } => mark(n + storage.index()),
                    CarrierKind::Slice { from, .. }
                    | CarrierKind::Column { from, .. }
                    | CarrierKind::MapGroups { from }
                    | CarrierKind::LocatorWindow { from }
                    | CarrierKind::FrozenView { from } => mark(n + from.index()),
                    CarrierKind::Empty
                    | CarrierKind::MapStrongEmpty
                    | CarrierKind::Static { .. }
                    | CarrierKind::StaticLocator { .. }
                    | CarrierKind::StaticComputed { .. }
                    | CarrierKind::Block { .. }
                    | CarrierKind::DescriptorIdentity { .. }
                    | CarrierKind::DescriptorRevision { .. } => {}
                }
                for name in operands(b, inst).0 {
                    if name < n {
                        mark(name);
                    }
                }
            }
            _ => {
                for name in operands(b, inst).0 {
                    if name < n {
                        mark(name);
                    }
                }
            }
        }
    }
    for (bi, t) in b.terminators.iter().enumerate() {
        match t {
            Terminator::Branch { condition, .. } => mark(condition.index()),
            Terminator::Switch { value, .. } => mark(value.index()),
            Terminator::Return(r) => {
                for v in r.get(&b.pools.values).unwrap_or_default() {
                    mark(v.index());
                }
            }
            Terminator::Raise { .. } => {
                for name in terminator_uses(b, bi) {
                    mark(name);
                }
            }
            Terminator::Jump(_) | Terminator::Propagate | Terminator::Unreachable => {}
        }
    }
    out
}

pub(crate) fn result_provenance(
    b: &Body,
    signatures: &[Signature],
    dest: ValueId,
) -> (Vec<Vec<u32>>, Vec<bool>) {
    let from = provenance_with_result(b, signatures, Some(dest));
    let escapes = escaping(b, signatures, &from, Loans::Direct, 1);
    (from, escapes)
}

pub fn scoped_slots(b: &Body, signatures: &[Signature]) -> ScopedSlots {
    let k = b.slots.len();
    let words = k.div_ceil(64);
    if !b
        .insts
        .iter()
        .any(|i| matches!(i, Inst::StorageLive { .. }))
    {
        return ScopedSlots::none(k);
    }
    let from = provenance(b, signatures);
    let mut out: Vec<bool> = escaping(b, signatures, &from, Loans::Scoped, 0)
        .into_iter()
        .map(|e| !e)
        .collect();
    let slots = slots_with(b, &from);
    let register = register_slots(b);
    for s in 0..k {
        if slots.lives[s].is_empty() || register[s] {
            out[s] = false;
        }
    }
    let bit = |s: usize| (s / 64, 1u64 << (s % 64));
    let mut used: HashMap<Point, Vec<usize>> = HashMap::new();
    for s in (0..k).filter(|&s| out[s]) {
        for &p in &slots.uses[s] {
            used.entry(p).or_default().push(s);
        }
    }
    let anchored = anchored_views(b, signatures, &from);
    let early: Vec<bool> = out.iter().zip(&anchored).map(|(&o, &a)| o && !a).collect();
    let mut ends = storage_ends(b, &early, &used, words);
    let (must, may) = live_at_entry(b, words, &ends);
    for (e, m) in ends.entry.iter_mut().zip(&may) {
        *e &= m;
    }
    for (bi, blk) in b.blocks.iter().enumerate() {
        let mut sure = must[bi * words..(bi + 1) * words].to_vec();
        let mut maybe = may[bi * words..(bi + 1) * words].to_vec();
        for w in 0..words {
            sure[w] &= !ends.entry[bi * words + w];
            maybe[w] &= !ends.entry[bi * words + w];
        }
        let insts = blk.insts.get(&b.insts).unwrap_or_default();
        for j in 0..=insts.len() {
            for &s in used.get(&(bi as u32, j as u32)).into_iter().flatten() {
                let (w, m) = bit(s);
                if sure[w] & m == 0 {
                    out[s] = false;
                }
            }
            match insts.get(j) {
                Some(&Inst::StorageLive { slot }) => {
                    let (w, m) = bit(slot.index());
                    if maybe[w] & m != 0 {
                        out[slot.index()] = false;
                    }
                    sure[w] |= m;
                    maybe[w] |= m;
                }
                Some(&Inst::StorageDead { slot }) => {
                    let (w, m) = bit(slot.index());
                    sure[w] &= !m;
                    maybe[w] &= !m;
                }
                _ => {}
            }
            if j < insts.len() {
                for s in ends.after(blk.insts.start as usize + j) {
                    let (w, m) = bit(s);
                    sure[w] &= !m;
                    maybe[w] &= !m;
                }
            }
        }
    }
    ScopedSlots {
        slots: out,
        words,
        may,
        ends,
    }
}

fn storage_ends(
    b: &Body,
    candidates: &[bool],
    used: &HashMap<Point, Vec<usize>>,
    words: usize,
) -> Ends {
    let nb = b.blocks.len();
    let mut ends = Ends {
        entry: vec![0; nb * words],
        after: Vec::new(),
    };
    if !candidates.iter().any(|&c| c) {
        return ends;
    }
    let bit = |s: usize| (s / 64, 1u64 << (s % 64));
    let mut mask = vec![0u64; words];
    for s in (0..candidates.len()).filter(|&s| candidates[s]) {
        let (w, m) = bit(s);
        mask[w] |= m;
    }
    let add_used = |state: &mut [u64], at: Point| {
        for &s in used.get(&at).into_iter().flatten() {
            let (w, m) = bit(s);
            state[w] |= m;
        }
    };
    let walk = |bi: usize, need: &[u64], at: &mut Vec<Vec<u64>>| {
        let insts = b.blocks[bi].insts.get(&b.insts).unwrap_or_default();
        let mut state = vec![0u64; words];
        for t in targets(b, bi) {
            for w in 0..words {
                state[w] |= need[t * words + w];
            }
        }
        add_used(&mut state, (bi as u32, insts.len() as u32));
        at.resize(insts.len() + 1, Vec::new());
        at[insts.len()] = state.clone();
        for (j, inst) in insts.iter().enumerate().rev() {
            if let Inst::StorageLive { slot } | Inst::StorageDead { slot } = *inst {
                let (w, m) = bit(slot.index());
                state[w] &= !m;
            }
            add_used(&mut state, (bi as u32, j as u32));
            if let Some(f) = inst.fail(b) {
                for w in 0..words {
                    state[w] |= need[f.index() * words + w];
                }
            }
            for w in 0..words {
                state[w] &= mask[w];
            }
            at[j] = state.clone();
        }
    };
    let mut need = vec![0u64; nb * words];
    let mut at = Vec::new();
    let mut changed = true;
    while changed {
        changed = false;
        for bi in (0..nb).rev() {
            walk(bi, &need, &mut at);
            if need[bi * words..(bi + 1) * words] != at[0][..] {
                need[bi * words..(bi + 1) * words].copy_from_slice(&at[0]);
                changed = true;
            }
        }
    }
    let (_, may) = live_at_entry(b, words, &ends);
    for bi in 0..nb {
        walk(bi, &need, &mut at);
        let mut maybe: Vec<u64> = (0..words).map(|w| may[bi * words + w] & mask[w]).collect();
        for w in 0..words {
            ends.entry[bi * words + w] = maybe[w] & !at[0][w];
            maybe[w] &= at[0][w];
        }
        let blk = &b.blocks[bi];
        for (j, inst) in blk
            .insts
            .get(&b.insts)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            match *inst {
                Inst::StorageLive { slot } if candidates[slot.index()] => {
                    let (w, m) = bit(slot.index());
                    maybe[w] |= m;
                }
                Inst::StorageDead { slot } => {
                    let (w, m) = bit(slot.index());
                    maybe[w] &= !m;
                }
                _ => {}
            }
            for w in 0..words {
                let mut gone = maybe[w] & !at[j + 1][w];
                maybe[w] &= at[j + 1][w];
                while gone != 0 {
                    let s = w * 64 + gone.trailing_zeros() as usize;
                    gone &= gone - 1;
                    ends.after.push((blk.insts.start + j as u32, s as u32));
                }
            }
        }
    }
    ends.after.sort_unstable();
    let begins = |i: &Inst| matches!(i, Inst::StorageLive { slot } if candidates[slot.index()]);
    let mut ahead = vec![false; nb];
    let mut changed = true;
    while changed {
        changed = false;
        for bi in (0..nb).rev() {
            let insts = b.blocks[bi].insts.get(&b.insts).unwrap_or_default();
            let reach = targets(b, bi).into_iter().any(|t| ahead[t])
                || insts
                    .iter()
                    .any(|i| begins(i) || i.fail(b).is_some_and(|f| ahead[f.index()]));
            if reach && !ahead[bi] {
                ahead[bi] = true;
                changed = true;
            }
        }
    }
    for bi in (0..nb).filter(|&bi| !ahead[bi]) {
        ends.entry[bi * words..(bi + 1) * words].fill(0);
    }
    let mut kept = Vec::with_capacity(ends.after.len());
    for bi in 0..nb {
        let blk = &b.blocks[bi];
        let insts = blk.insts.get(&b.insts).unwrap_or_default();
        let mut follows = targets(b, bi).into_iter().any(|t| ahead[t]);
        let first = blk.insts.start as usize;
        let mut here: Vec<(u32, u32)> = vec![];
        for j in (0..insts.len()).rev() {
            let at = (first + j) as u32;
            if follows {
                let i = ends.after.partition_point(|&(x, _)| x < at);
                here.extend(ends.after[i..].iter().take_while(|&&(x, _)| x == at));
            }
            follows |= begins(&insts[j]) || insts[j].fail(b).is_some_and(|f| ahead[f.index()]);
        }
        kept.extend(here);
    }
    kept.sort_unstable();
    ends.after = kept;
    ends
}

struct Ends {
    entry: Vec<u64>,
    after: Vec<(u32, u32)>,
}

impl Ends {
    fn after(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        let i = self.after.partition_point(|&(at, _)| (at as usize) < index);
        self.after[i..]
            .iter()
            .take_while(move |&&(at, _)| at as usize == index)
            .map(|&(_, s)| s as usize)
    }
}

fn register_slots(b: &Body) -> Vec<bool> {
    let n = b.values.len();
    let mut out: Vec<bool> = b
        .slots
        .iter()
        .map(|t| matches!(t, PlaceTy::Value(_)))
        .collect();
    let home: Vec<Option<usize>> = b
        .addresses
        .iter()
        .map(|info| match info.base {
            AddressBase::Slot(s) => Some(s.index()),
            _ => None,
        })
        .collect();
    for info in &b.addresses {
        match info.base {
            AddressBase::Slot(s) if info.steps.len != 0 => out[s.index()] = false,
            AddressBase::Address(x) => {
                if let Some(s) = home[x.index()] {
                    out[s] = false;
                }
            }
            _ => {}
        }
    }
    let mut other = |name: usize| {
        if let Some(s) = name.checked_sub(n).and_then(|a| home[a]) {
            out[s] = false;
        }
    };
    for inst in &b.insts {
        match *inst {
            Inst::Read { .. } | Inst::Store { .. } | Inst::Address { .. } => {}
            _ => operands(b, inst).0.into_iter().for_each(&mut other),
        }
    }
    for bi in 0..b.terminators.len() {
        terminator_uses(b, bi).into_iter().for_each(&mut other);
    }
    out
}

pub struct ScopedSlots {
    pub slots: Vec<bool>,
    words: usize,
    may: Vec<u64>,
    ends: Ends,
}

impl ScopedSlots {
    pub fn none(k: usize) -> Self {
        ScopedSlots {
            slots: vec![false; k],
            words: k.div_ceil(64),
            may: Vec::new(),
            ends: Ends {
                entry: Vec::new(),
                after: Vec::new(),
            },
        }
    }
    pub fn ends_at_entry(&self, block: usize) -> Vec<u64> {
        if self.ends.entry.is_empty() {
            return vec![0; self.words];
        }
        (0..self.words)
            .map(|w| {
                let mut x = self.ends.entry[block * self.words + w];
                for b in 0..64 {
                    if x & (1 << b) != 0 && !self.slots[w * 64 + b] {
                        x &= !(1 << b);
                    }
                }
                x
            })
            .collect()
    }
    pub fn ends_after(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        self.ends.after(index).filter(|&s| self.slots[s])
    }
    pub fn may_live_at(&self, block: usize) -> Vec<u64> {
        if self.may.is_empty() {
            return vec![0; self.words];
        }
        self.may[block * self.words..(block + 1) * self.words].to_vec()
    }
}

fn live_at_entry(b: &Body, words: usize, ends: &Ends) -> (Vec<u64>, Vec<u64>) {
    let nb = b.blocks.len();
    let mut marks: Vec<u64> = Vec::new();
    let mut exits: Vec<Vec<(usize, usize)>> = Vec::with_capacity(nb);
    for bi in 0..nb {
        let mut out = Vec::new();
        let mut current = marks.len() / (2 * words);
        marks.resize(marks.len() + 2 * words, 0);
        let mut fresh = true;
        let first = b.blocks[bi].insts.start as usize;
        if let Some(entry) = ends.entry.get(bi * words..(bi + 1) * words) {
            let base = current * 2 * words;
            for w in 0..words {
                marks[base + words + w] |= entry[w];
            }
        }
        for (j, inst) in b.blocks[bi]
            .insts
            .get(&b.insts)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            if let Some(f) = inst.fail(b) {
                out.push((f.index(), current));
                fresh = false;
            }
            let mark = match *inst {
                Inst::StorageLive { slot } => Some((slot.index(), true)),
                Inst::StorageDead { slot } => Some((slot.index(), false)),
                _ => None,
            };
            for (slot, begins) in mark
                .into_iter()
                .chain(ends.after(first + j).map(|s| (s, false)))
            {
                if !fresh {
                    let base = current * 2 * words;
                    marks.extend_from_within(base..base + 2 * words);
                    current += 1;
                    fresh = true;
                }
                let (w, m) = (slot / 64, 1u64 << (slot % 64));
                let base = current * 2 * words;
                if begins {
                    marks[base + w] |= m;
                } else {
                    marks[base + w] &= !m;
                    marks[base + words + w] |= m;
                }
            }
        }
        for t in targets(b, bi) {
            out.push((t, current));
        }
        exits.push(out);
    }
    let solve = |every: bool| {
        let mut at = vec![if every { !0u64 } else { 0 }; nb * words];
        at[..words].fill(0);
        let mut queued = vec![true; nb];
        let mut work: std::collections::VecDeque<usize> = (0..nb).collect();
        while let Some(bi) = work.pop_front() {
            queued[bi] = false;
            for &(to, mark) in &exits[bi] {
                let (begun, ended) =
                    marks[mark * 2 * words..(mark + 1) * 2 * words].split_at(words);
                let mut changed = false;
                for w in 0..words {
                    let state = (at[bi * words + w] & !ended[w]) | begun[w];
                    let old = at[to * words + w];
                    let next = if every { old & state } else { old | state };
                    if next != old {
                        at[to * words + w] = next;
                        changed = true;
                    }
                }
                if changed && !queued[to] {
                    queued[to] = true;
                    work.push_back(to);
                }
            }
        }
        at
    };
    (solve(true), solve(false))
}
