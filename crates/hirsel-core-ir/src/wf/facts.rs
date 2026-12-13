//! Forward must-analysis for value bounds, carrier word equalities, and active
//! variant cases (COREIR-POINTER-PROVENANCE §4).
//!
//! Block entry states intersect predecessors; unvisited blocks start at Top.
//! All allocations and worklist steps are charged to the decode `Debit`.

use super::own_names::{DEEP, Pl, enter, overlap, step};
use super::places::{self, At, Walked};
use super::roots::Roots;
use super::{Error, need};
use crate::decode::Debit;
use crate::ir::BodyComponents;
use crate::*;
use hirsel_core_layout::{Body as RowBody, FieldTy, Layout, RecipeRow, Repr};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

mod analysis;
mod check;
mod closure;
mod helpers;
mod kill;
mod lemmas;
mod live;
mod preop;
mod readonly;
mod sizes;
mod sorted;
#[cfg(test)]
mod tests;
mod trans;

use analysis::Analysis;
pub(super) use helpers::Part;
use helpers::*;
use lemmas::*;
use live::EntryUse;
pub(crate) use preop::{Removal, try_removals, verified_removals};
use sizes::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CarrierWord {
    Len,
    Cap,
    /// On a `map_groups` view: the capacity of the map it was made from. A map's
    /// group region holds a byte count fixed by its capacity, so the view's length
    /// bounds a group access through any map whose capacity word is one of these.
    GroupCap,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MemFacts {
    /// Active variant case: `P` is known to hold case `k`.
    cases: BTreeMap<Pl, (TypeId, u32)>,
    /// `v = case P` where `P` is a variant of `ty`.
    case_vals: BTreeMap<u32, (Pl, TypeId)>,
    /// `Is(v, (C, word))`: value `v` (or constant) equals carrier `C`'s `len` or `cap` word.
    carrier_words: BTreeMap<(Pl, CarrierWord), BTreeSet<Term>>,
    /// Value(s) equal to the current contents of a private `u64` slot.
    slot_u64: BTreeMap<usize, BTreeSet<Term>>,
    /// Pending `grow` result `v` -> `(carrier_pl, new_capacity)`: applied as `Is(cap, C.cap)` on `v != null`.
    pending_grow: BTreeMap<u32, (Pl, Term)>,
    /// May-fact: carrier `P` may hold read-only static storage (`readonly`).
    static_carriers: BTreeMap<Pl, Taint>,
    /// Owning map entries known Live: their `meta` is non-zero (§3.5 M2).
    live: BTreeSet<Pl>,
    /// `v = read E.meta` for the owning map entry `E`.
    meta_vals: BTreeMap<u32, Pl>,
}

/// How a carrier in `MemFacts::static_carriers` may hold static storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Taint {
    /// The carrier is owned again once this `grow` result is proven non-null.
    grown: Option<u32>,
    /// Its capacity word may be nonzero (a view, or a stated capacity), so no
    /// capacity proof excludes static storage.
    strict: bool,
}

impl MemFacts {
    fn intersect(&mut self, other: &Self) -> bool {
        let mut changed = false;
        self.cases.retain(|k, v| {
            let keep = other.cases.get(k) == Some(v);
            changed |= !keep;
            keep
        });
        self.case_vals.retain(|k, v| {
            let keep = other.case_vals.get(k) == Some(v);
            changed |= !keep;
            keep
        });
        self.carrier_words.retain(|k, vs| {
            let Some(ov) = other.carrier_words.get(k) else {
                changed = true;
                return false;
            };
            let before = vs.len();
            vs.retain(|x| ov.contains(x));
            changed |= vs.len() != before;
            !vs.is_empty()
        });
        self.slot_u64.retain(|k, vs| {
            let Some(ov) = other.slot_u64.get(k) else {
                changed = true;
                return false;
            };
            let before = vs.len();
            vs.retain(|x| ov.contains(x));
            changed |= vs.len() != before;
            !vs.is_empty()
        });
        self.pending_grow.retain(|k, v| {
            let keep = other.pending_grow.get(k) == Some(v);
            changed |= !keep;
            keep
        });
        self.live.retain(|k| {
            let keep = other.live.contains(k);
            changed |= !keep;
            keep
        });
        self.meta_vals.retain(|k, v| {
            let keep = other.meta_vals.get(k) == Some(v);
            changed |= !keep;
            keep
        });
        for (k, o) in &other.static_carriers {
            let merged = match self.static_carriers.get(k) {
                None => *o,
                Some(s) => Taint {
                    grown: s.grown.filter(|g| o.grown == Some(*g)),
                    strict: s.strict || o.strict,
                },
            };
            if self.static_carriers.get(k) != Some(&merged) {
                self.static_carriers.insert(k.clone(), merged);
                changed = true;
            }
        }
        changed
    }

    fn forget_val(&mut self, slots_len: usize, v: u32) {
        self.cases
            .retain(|pl, _| !pl_mentions_val(pl, slots_len, v));
        self.case_vals
            .retain(|&cv, (pl, _)| cv != v && !pl_mentions_val(pl, slots_len, v));
        self.live.retain(|pl| !pl_mentions_val(pl, slots_len, v));
        self.meta_vals
            .retain(|&mv, pl| mv != v && !pl_mentions_val(pl, slots_len, v));
        let tv = Term::Val(v);
        self.pending_grow
            .retain(|&gv, (pl, cap)| gv != v && *cap != tv && !pl_mentions_val(pl, slots_len, v));
        for o in self.static_carriers.values_mut() {
            if o.grown == Some(v) {
                o.grown = None;
            }
        }
        self.carrier_words.retain(|(pl, _), vs| {
            if pl_mentions_val(pl, slots_len, v) {
                return false;
            }
            vs.remove(&tv);
            !vs.is_empty()
        });
        self.slot_u64.retain(|_, vs| {
            vs.remove(&tv);
            !vs.is_empty()
        });
    }

    fn project_params(&mut self, slots_len: usize, vals_len: usize, pairs: &[(u32, u32)]) {
        if pairs.is_empty() {
            return;
        }
        let old_p: BTreeSet<u32> = pairs
            .iter()
            .filter(|&&(a, p)| a != p)
            .map(|&(_, p)| p)
            .collect();
        let snap = self.clone();
        for &p in &old_p {
            self.forget_val(slots_len, p);
        }
        for (k, &val) in &snap.cases {
            if let Some((k2, true)) = pl_map_params(k, slots_len, vals_len, pairs, &old_p) {
                self.cases.insert(k2, val);
            }
        }
        for k in &snap.live {
            if let Some((k2, true)) = pl_map_params(k, slots_len, vals_len, pairs, &old_p) {
                self.live.insert(k2);
            }
        }
        for (&v, k) in &snap.meta_vals {
            let mapped_k = pl_map_params(k, slots_len, vals_len, pairs, &old_p);
            if !old_p.contains(&v)
                && !self.meta_vals.contains_key(&v)
                && let Some((k2, _)) = &mapped_k
            {
                self.meta_vals.insert(v, k2.clone());
            }
            for &(a, p) in pairs {
                if a == v
                    && a != p
                    && let Some((k2, _)) = &mapped_k
                {
                    self.meta_vals.insert(p, k2.clone());
                }
            }
        }
        for (&v, (k, ty)) in &snap.case_vals {
            let mapped_k = pl_map_params(k, slots_len, vals_len, pairs, &old_p);
            if !old_p.contains(&v)
                && !self.case_vals.contains_key(&v)
                && let Some((k2, _)) = &mapped_k
            {
                self.case_vals.insert(v, (k2.clone(), *ty));
            }
            for &(a, p) in pairs {
                if a == v
                    && a != p
                    && let Some((k2, _)) = &mapped_k
                {
                    self.case_vals.insert(p, (k2.clone(), *ty));
                }
            }
        }
        for ((k, cw), vs) in &snap.carrier_words {
            let mut mapped_terms = BTreeSet::new();
            for &t in vs {
                match t {
                    Term::Const(_) => {
                        mapped_terms.insert(t);
                    }
                    Term::Val(x) => {
                        if !old_p.contains(&x) {
                            mapped_terms.insert(t);
                        }
                        for &(a, p) in pairs {
                            if a == x && a != p {
                                mapped_terms.insert(Term::Val(p));
                            }
                        }
                    }
                }
            }
            if !pl_mentions_any(k, slots_len, &old_p) {
                for &(a, p) in pairs {
                    if a != p && vs.contains(&Term::Val(a)) {
                        self.carrier_words
                            .entry((k.clone(), *cw))
                            .or_default()
                            .insert(Term::Val(p));
                    }
                }
            }
            if !mapped_terms.is_empty()
                && let Some((k2, true)) = pl_map_params(k, slots_len, vals_len, pairs, &old_p)
            {
                self.carrier_words
                    .entry((k2, *cw))
                    .or_default()
                    .extend(mapped_terms);
            }
        }
        for &(a, p) in pairs {
            if a == p {
                continue;
            }
            for (&s, vs) in &snap.slot_u64 {
                if vs.contains(&Term::Val(a)) {
                    self.slot_u64.entry(s).or_default().insert(Term::Val(p));
                }
            }
        }
    }
}

fn pl_mentions_val(pl: &Pl, slots_len: usize, v: u32) -> bool {
    pl.root == slots_len + v as usize || pl.steps.iter().any(|&(k, x, _)| k == 8 && x == v)
}

fn pl_mentions_any(pl: &Pl, slots_len: usize, vals: &BTreeSet<u32>) -> bool {
    (pl.root >= slots_len && vals.contains(&((pl.root - slots_len) as u32)))
        || pl
            .steps
            .iter()
            .any(|&(k, x, _)| k == 8 && vals.contains(&x))
}

fn pl_map_params(
    pl: &Pl,
    slots_len: usize,
    vals_len: usize,
    pairs: &[(u32, u32)],
    old_p: &BTreeSet<u32>,
) -> Option<(Pl, bool)> {
    let map_val = |v: u32| -> Option<(u32, bool)> {
        if let Some(&(_, p)) = pairs.iter().find(|&&(a, _)| a == v) {
            Some((p, p != v))
        } else if old_p.contains(&v) {
            None
        } else {
            Some((v, false))
        }
    };
    let mut changed = false;
    let root = if pl.root >= slots_len && pl.root < slots_len + vals_len {
        let v = (pl.root - slots_len) as u32;
        let (nv, ch) = map_val(v)?;
        changed |= ch;
        slots_len + nv as usize
    } else {
        pl.root
    };
    let mut steps = Vec::with_capacity(pl.steps.len());
    for &(k, a, b) in &pl.steps {
        if k == 8 {
            let (nv, ch) = map_val(a)?;
            changed |= ch;
            steps.push((8, nv, b));
        } else {
            steps.push((k, a, b));
        }
    }
    Some((
        Pl {
            root,
            steps,
            cut: pl.cut,
        },
        changed,
    ))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct State {
    val: ValueFacts,
    mem: MemFacts,
}

impl State {
    fn intersect(&mut self, other: &Self) -> bool {
        let a = self.val.intersect(&other.val);
        let b = self.mem.intersect(&other.mem);
        a || b
    }
}

/// Visit each reachable block after the incoming facts for its component have converged.
/// Once a component is done, no later component can send facts back to its blocks.
fn visit_entry_states(
    analysis: &Analysis<'_>,
    b: &Body,
    scratch: &Debit<'_>,
    mut charge: impl FnMut(usize, &State) -> Result<(), Error>,
    mut visit: impl FnMut(usize, State) -> Result<(), Error>,
) -> Result<(), Error> {
    let blocks = b.blocks.len();
    let BodyComponents { groups, group_of } = BodyComponents::new(b, scratch)?;

    let mut entry: Vec<Option<State>> = Vec::new();
    scratch.reserve(&mut entry, blocks)?;
    entry.resize(blocks, None);
    entry[0] = Some(State::default());

    let mut in_queue = Vec::new();
    scratch.reserve(&mut in_queue, blocks)?;
    in_queue.resize(blocks, false);
    scratch.allocation::<usize>(blocks)?;
    let mut queue = VecDeque::with_capacity(blocks);
    let mut first_invalid: Option<(usize, Error)> = None;
    for (index, component) in groups.into_iter().enumerate().rev() {
        for &block in &component {
            if entry[block].is_some() {
                queue.push_back(block);
                in_queue[block] = true;
            }
        }
        while let Some(block) = queue.pop_front() {
            scratch.check()?;
            in_queue[block] = false;
            let state = entry[block].as_ref().expect("queued block has entry facts");
            charge(block, state)?;
            let state = state.clone();
            propagate_block(analysis, b, block, state, scratch, |target, state| {
                let changed = match &mut entry[target] {
                    None => {
                        entry[target] = Some(state);
                        true
                    }
                    Some(current) => current.intersect(&state),
                };
                if changed && group_of[target] == index && !in_queue[target] {
                    in_queue[target] = true;
                    queue.push_back(target);
                }
            })?;
        }
        for block in component {
            scratch.check()?;
            if let Some(state) = entry[block].take()
                && first_invalid
                    .as_ref()
                    .is_none_or(|(earlier, _)| block < *earlier)
            {
                match visit(block, state) {
                    Ok(()) => {}
                    Err(error @ Error::Invalid(_)) => first_invalid = Some((block, error)),
                    Err(error) => return Err(error),
                }
            }
        }
    }
    first_invalid.map_or(Ok(()), |(_, error)| Err(error))
}

fn propagate_block(
    analysis: &Analysis<'_>,
    body: &Body,
    bi: usize,
    mut st: State,
    scratch: &Debit<'_>,
    mut propagate: impl FnMut(usize, State),
) -> Result<(), Error> {
    let insts = body.blocks[bi].insts.get(&body.insts).unwrap_or_default();
    for inst in insts {
        scratch.check()?;
        if let Some(fail) = inst.fail(body) {
            let mut fail_st = st.clone();
            if matches!(inst, Inst::Call { .. } | Inst::Drop { .. }) {
                analysis.step_inst(&mut fail_st, inst);
            }
            propagate(fail.index(), fail_st);
        }
        analysis.step_inst(&mut st, inst);
    }
    match &body.terminators[bi] {
        Terminator::Jump(e) => {
            let edge = &body.edges[e.index()];
            let mut next = st;
            if edge.args.len != 0 {
                close_lemmas(&mut next.val, &analysis.adds, &analysis.subs);
            }
            apply_edge_params(body, edge, &mut next);
            propagate(edge.target.index(), next);
        }
        Terminator::Branch { condition, yes, no } => {
            for (edge_id, truth) in [(*yes, true), (*no, false)] {
                let edge = &body.edges[edge_id.index()];
                let mut next = st.clone();
                analysis.apply_bool(&mut next, *condition, truth, 8);
                if next.val.is_contradictory() {
                    continue;
                }
                close_lemmas(&mut next.val, &analysis.adds, &analysis.subs);
                if next.val.is_contradictory() {
                    continue;
                }
                analysis.deduce_cases(&mut next);
                if edge.args.len != 0 {
                    apply_edge_params(body, edge, &mut next);
                    close_lemmas(&mut next.val, &analysis.adds, &analysis.subs);
                }
                propagate(edge.target.index(), next);
            }
        }
        Terminator::Switch {
            value,
            arms,
            otherwise,
        } => {
            let arms = arms.get(&body.pools.arms).unwrap_or_default();
            for arm in arms {
                let edge = &body.edges[arm.edge.index()];
                let mut next = st.clone();
                next.val.add_const(value.0, arm.value);
                if next.val.is_contradictory() {
                    continue;
                }
                close_lemmas(&mut next.val, &analysis.adds, &analysis.subs);
                if next.val.is_contradictory() {
                    continue;
                }
                analysis.deduce_cases(&mut next);
                apply_edge_params(body, edge, &mut next);
                propagate(edge.target.index(), next);
            }
            let edge = &body.edges[otherwise.index()];
            let mut next = st;
            for arm in arms {
                next.val.add_ne(Term::Val(value.0), Term::Const(arm.value));
            }
            if !next.val.is_contradictory() {
                close_lemmas(&mut next.val, &analysis.adds, &analysis.subs);
                if !next.val.is_contradictory() {
                    analysis.deduce_cases(&mut next);
                    apply_edge_params(body, edge, &mut next);
                    propagate(edge.target.index(), next);
                }
            }
        }
        Terminator::Raise {
            cleanup: Some(c), ..
        } => {
            propagate(c.index(), st);
        }
        Terminator::Return(_)
        | Terminator::Raise { cleanup: None, .. }
        | Terminator::Propagate
        | Terminator::Unreachable => {}
    }
    Ok(())
}

/// Whether installing `kind` into an owning carrier has a length precondition. An
/// owning carrier's elements `[0, len)` are live and `len ≤ cap`, and only a closed
/// instruction raises `len`: an install starts it at 0, except a view of a carrier
/// that already holds both (`slice`, `column`) and the empty carrier.
pub(super) fn checked_install(kind: CarrierKind) -> bool {
    !matches!(
        kind,
        CarrierKind::Empty
            | CarrierKind::MapStrongEmpty
            | CarrierKind::Slice { .. }
            | CarrierKind::Column { .. }
    )
}

/// What `facts` hands `own` for the element ledger of owning carriers (§2.7, §3.5).
#[derive(Debug, Default)]
pub(super) struct Ledger {
    /// Per address: its exact place when it lies in an owning carrier's element.
    pub(super) elem: Vec<Option<Pl>>,
    /// Per address: its place when it lies under a `deref` past an owning carrier's
    /// element (a cut place covers no hole, so reaching it meets any).
    pub(super) under: Vec<Option<Pl>>,
    /// Per address: it is a `seq` word of an owning carrier.
    pub(super) word: Vec<bool>,
    /// Per address: it is an owning carrier a carrier install, `grow` or closed
    /// instruction writes.
    pub(super) owner: Vec<bool>,
    /// Per address: the owning map entry it lies in, and which part of it it is.
    pub(super) entry: Vec<Option<(Pl, Part)>>,
    /// Per address: the owning `columns` row it lies in (carrier, `deref`, row index).
    pub(super) row: Vec<Option<Pl>>,
    /// Instructions that reach a map entry's key or value, write its `meta` non-zero,
    /// or use it whole, where no fact proves it Live (§3.5 M2, M3).
    pub(super) vacant: BTreeSet<usize>,
    /// Instructions that store 0 to a map entry's `meta`: the entry is Vacant after.
    pub(super) retire: BTreeSet<usize>,
    /// Instructions (indices into `Body::insts`) whose length precondition no fact
    /// proves: `len < cap` for `seq.push`, `len > 0` for `seq.pop`, `to ≤ len` for
    /// `seq.truncate`, `len = 0` for an install into an owning carrier, and a
    /// count of 0 for a ranged move out of an owning carrier's elements.
    pub(super) unproven: BTreeSet<usize>,
}

impl Ledger {
    /// Whether `inst` has a length precondition `facts` checks: a closed length
    /// instruction, or an install into an owning carrier ([`checked_install`]).
    pub(super) fn length_checked(&self, inst: &Inst) -> bool {
        match *inst {
            Inst::SeqPush { .. } | Inst::SeqPop { .. } | Inst::SeqTruncate { .. } => true,
            Inst::Carrier { to, kind } => {
                self.owner.get(to.index()).copied().unwrap_or(false) && checked_install(kind)
            }
            _ => false,
        }
    }

    /// Whether the body touches an owning carrier's words or elements at all.
    pub(super) fn any(&self) -> bool {
        self.elem.iter().any(Option::is_some)
            || self.word.iter().any(|&w| w)
            || self.owner.iter().any(|&o| o)
            || !self.vacant.is_empty()
    }
}

/// Run the forward must-analysis on `b` and check Slice 4 clients (`case_field`,
/// inline-array `index`, fixed-place plain `byte`, and `copy`/`move` bounds). Returns
/// the element ledger's facts for `own`.
pub(super) fn check(
    m: &Module,
    sig: &Signature,
    b: &Body,
    ats: &[Walked],
    roots: &Roots,
    recipes: &[RecipeRow],
    budget: &Debit<'_>,
) -> Result<Ledger, Error> {
    let scratch = budget.scratch();
    scratch.check()?;
    let analysis = Analysis::new(m, sig, b, ats, roots, recipes, &scratch)?;
    let mut ledger = Ledger::default();
    for (a, acc) in analysis.addr_storage.iter().enumerate() {
        let pl = &analysis.exact_pl[a];
        ledger.elem.push((acc.elem && !pl.cut).then(|| pl.clone()));
        ledger.under.push(acc.under.then(|| pl.clone()));
        ledger.word.push(acc.word);
        ledger.owner.push(acc.owner);
        ledger
            .entry
            .push(acc.entry.clone().filter(|(e, _)| !e.cut && !pl.cut));
        ledger
            .row
            .push(acc.row.clone().filter(|r| !r.cut && !pl.cut));
    }

    let mut pending = Vec::new();
    let verify_block = |bi: usize, mut st: State| {
        let insts = b.blocks[bi].insts.get(&b.insts).unwrap_or_default();
        let first = b.blocks[bi].insts.start as usize;
        let needs_verify = insts
            .iter()
            .any(|i| needs_fact_verify(i) || analysis.length_bound(i) || analysis.touches_entry(i));
        if !needs_verify {
            return Ok(());
        }
        close_lemmas(&mut st.val, &analysis.adds, &analysis.subs);
        analysis.deduce_cases(&mut st);
        for (k, inst) in insts.iter().enumerate() {
            scratch.check()?;
            if analysis.length_bound(inst) && !analysis.proves_length(&st, inst) {
                close_lemmas(&mut st.val, &analysis.adds, &analysis.subs);
                if !analysis.proves_length(&st, inst) {
                    ledger.unproven.insert(first + k);
                }
            }
            match analysis.entry_use(&st, inst) {
                EntryUse::Unproven => {
                    ledger.vacant.insert(first + k);
                }
                EntryUse::Retire => {
                    ledger.retire.insert(first + k);
                }
                EntryUse::Proven => {}
            }
            if needs_fact_verify(inst) {
                if analysis.verify_inst(bi, &st, inst).is_err() {
                    // Ensure derived facts from recent instructions inside this block are closed.
                    close_lemmas(&mut st.val, &analysis.adds, &analysis.subs);
                    analysis.deduce_cases(&mut st);
                    if let Err(err) = analysis.verify_inst(bi, &st, inst) {
                        if !matches!(
                            inst,
                            Inst::Read { .. } | Inst::Store { .. } | Inst::Call { .. }
                        ) || b.insts.len() > 4096
                            || b.blocks.len() > 4096
                        {
                            return Err(err);
                        }
                        scratch.reserve(&mut pending, 1)?;
                        pending.push((bi, k));
                    }
                }
            }
            analysis.step_inst(&mut st, inst);
        }
        Ok(())
    };
    visit_entry_states(&analysis, b, &scratch, |_, _| Ok(()), verify_block)?;
    if !pending.is_empty() {
        preop::verify_accesses(analysis, pending, &scratch)?;
    }
    Ok(ledger)
}

/// Standalone `wf::facts` check for one body (used by `residue::planner` so
/// specialization never drops a proof or lowers `Element` beyond `wf::facts`).
pub(crate) fn check_body_facts(
    m: &Module,
    sig: &Signature,
    b: &Body,
    recipes: &[RecipeRow],
) -> Result<(), String> {
    let mut ats = Vec::with_capacity(b.addresses.len());
    for (i, a) in b.addresses.iter().enumerate() {
        places::address(m, b, &mut ats, i, a, |_, _, _| {})?;
    }
    let budget = crate::decode::DecodeBudget::built();
    let debit = budget.debit();
    let roots = Roots::new(b, &ats, &debit).map_err(|e| format!("{e:?}"))?;
    check(m, sig, b, &ats, &roots, recipes, &debit)
        .map(drop)
        .map_err(|e| format!("{e:?}"))
}

fn apply_edge_params(b: &Body, edge: &Edge, st: &mut State) {
    let params = b.blocks[edge.target.index()]
        .params
        .get(&b.pools.values)
        .unwrap_or_default();
    if params.is_empty() {
        return;
    }
    let args = edge.args.get(&b.pools.values).unwrap_or_default();
    let pairs: Vec<(u32, u32)> = args.iter().zip(params).map(|(a, p)| (a.0, p.0)).collect();
    st.val.project_params(&pairs);
    st.mem.project_params(b.slots.len(), b.values.len(), &pairs);
}

fn needs_fact_verify(inst: &Inst) -> bool {
    matches!(
        inst,
        Inst::Address { .. }
            | Inst::Read { .. }
            | Inst::Store { .. }
            | Inst::Copy { .. }
            | Inst::Move { .. }
            | Inst::Carrier { .. }
            | Inst::PutLanes { .. }
            | Inst::Simd {
                op: SimdOp::From | SimdOp::Lanes,
                ..
            }
            | Inst::Drop { .. }
            | Inst::Call { .. }
            | Inst::Pointer { .. }
            | Inst::Case { .. }
            | Inst::SetCase { .. }
            | Inst::Closure { .. }
            | Inst::Grow { .. }
            | Inst::PromoteFrame { .. }
            | Inst::SeqPush { .. }
            | Inst::SeqPop { .. }
            | Inst::SeqTruncate { .. }
            | Inst::Exchange { .. }
            | Inst::Alloc {
                place: AllocPlace::LentFrame(_),
                ..
            }
    )
}
