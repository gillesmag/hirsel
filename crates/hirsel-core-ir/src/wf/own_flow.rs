use super::own::{Act, D, F, Own, T, Z, begun, dropped, halves, prepare};
use super::own_names::{DEEP, Layouts, Pl, covers, overlap, ptr_args};
use super::*;
use super::{Refusal, RefusalKind as Kind, refuse};
use crate::decode::Debit;
use crate::ir::BodyComponents;

#[cfg(test)]
#[path = "own_proof.rs"]
pub(crate) mod proof;

pub(super) fn check(
    m: &Module,
    sig: &Signature,
    b: &Body,
    ats: &[super::places::Walked],
    layouts: &mut Layouts<'_, '_>,
    budget: &Debit<'_>,
) -> Result<(), Error> {
    let scratch = budget.scratch();
    if let Some((own, width)) = prepare(m, sig, b, ats, layouts, &scratch)? {
        own.solve(m, width, &scratch, None)?;
    }
    Ok(())
}

pub(super) fn cleaning(
    b: &Body,
    n: &super::own_names::Names,
    views: &[bool],
    dropping: bool,
    layouts: &mut super::own_names::Layouts<'_, '_>,
    scratch: &Debit<'_>,
) -> Result<Vec<bool>, Error> {
    let mut cleans = Vec::new();
    scratch.reserve(&mut cleans, b.addresses.len())?;
    cleans.resize(b.addresses.len(), false);
    let slots = b.slots.len();
    let viewed = |a: AddressId| {
        n.addrs[a.index()]
            .iter()
            .any(|r| r.root >= slots && views.get(r.root - slots) == Some(&true))
    };
    let starts = b.insts.iter().any(|i| match *i {
        Inst::Copy { from, .. } | Inst::Move { from, .. } => viewed(from),
        _ => false,
    });
    if dropping && starts {
        let facts = layouts.rows()?;
        for (a, info) in b.addresses.iter().enumerate() {
            cleans[a] = matches!(info.ty, PlaceTy::Declared(t)
                if facts.get(t.index()).is_some_and(|f| !f.plain));
        }
    }
    Ok(cleans)
}

impl Own<'_> {
    pub(super) fn is_view(&self, r: &Pl) -> bool {
        r.root >= self.slots && r.root < self.roots && self.views[r.root - self.slots]
    }
    pub(super) fn reach(&self, a: AddressId) -> impl Iterator<Item = usize> + '_ {
        let under = self.n.addrs[a.index()]
            .iter()
            .filter_map(|r| self.tracked.iter().position(|t| t == r));
        self.hits[a.index()].iter().copied().chain(under)
    }
    pub(super) fn derive(&self, m: &Module, now: &mut [u8], to: AddressId, from: AddressId) {
        let viewed = self.n.addrs[from.index()].iter().any(|r| self.is_view(r))
            || self.hits[from.index()]
                .iter()
                .any(|&q| now[self.derived + q] != 0);
        if viewed {
            let written = if self.routed[to.index()] {
                &self.j.addrs[to.index()]
            } else {
                &self.n.addrs[to.index()]
            };
            let covered = |q: &usize| {
                written
                    .iter()
                    .chain(&self.n.addrs[to.index()])
                    .any(|r| !r.cut && covers(m, self.b, r, &self.tracked[*q]))
            };
            for q in self.reach(to).filter(covered).collect::<Vec<_>>() {
                now[self.derived + q] = 1;
                for &t in &self.shadow[q] {
                    now[self.derived + t] = 1;
                }
            }
        }
    }
    pub(super) fn solve(
        &self,
        m: &Module,
        width: usize,
        scratch: &Debit<'_>,
        proof_states: Option<&mut Vec<Option<Vec<u8>>>>,
    ) -> Result<(), Error> {
        let b = self.b;
        let insts = |bi: usize| b.blocks[bi].insts.get(&b.insts).unwrap_or_default();
        let blocks = b.blocks.len();
        let BodyComponents { groups, group_of } = BodyComponents::new(b, scratch)?;
        let keep_states = proof_states.is_some();
        let mut states = Vec::new();
        let start = proof_states.unwrap_or(&mut states);
        start.clear();
        scratch.reserve(start, blocks)?;
        start.resize_with(blocks, || None);
        if blocks > 0 {
            let mut init = Vec::new();
            scratch.reserve(&mut init, width)?;
            init.resize(width, Z);
            for slot in &mut init[self.base..self.stale_base] {
                *slot = 0;
            }
            for slot in &mut init[self.stale_base..self.dest_escaped] {
                *slot = 1;
            }
            if self.has_dest {
                init[self.dest_escaped] = 0;
            }
            for slot in &mut init[self.derived..] {
                *slot = 0;
            }
            self.stale.init(&mut init);
            start[0] = Some(init);
        }
        let mut queued = Vec::new();
        scratch.reserve(&mut queued, blocks)?;
        queued.resize(blocks, false);
        let mut work = Vec::new();
        scratch.reserve(&mut work, blocks)?;
        let mut seen = Vec::new();
        scratch.reserve(&mut seen, self.tracked.len())?;
        let mut acts = Vec::new();
        let mut pending = Vec::new();
        let max_args = b
            .calls
            .iter()
            .map(|site| site.args.len as usize)
            .max()
            .unwrap_or(0);
        scratch.reserve(&mut acts, (max_args + 1).max(4))?;
        let mut now = Vec::new();
        scratch.reserve(&mut now, width)?;
        now.resize(width, 0);
        let mut edge_buf = Vec::new();
        scratch.reserve(&mut edge_buf, width)?;
        edge_buf.resize(width, 0);
        let send = |start: &mut Vec<Option<Vec<u8>>>,
                    queued: &mut [bool],
                    work: &mut Vec<usize>,
                    bi: usize,
                    t: usize,
                    s: &[u8]|
         -> Result<(), Error> {
            scratch.check()?;
            let changed = if let Some(old) = &mut start[t] {
                let mut changed = false;
                for (x, y) in old.iter_mut().zip(s) {
                    let next = *x | *y;
                    changed |= *x != next;
                    *x = next;
                }
                changed
            } else {
                let mut next = Vec::new();
                scratch.reserve(&mut next, s.len())?;
                next.extend_from_slice(s);
                start[t] = Some(next);
                true
            };
            if changed && group_of[bi] == group_of[t] && !queued[t] {
                queued[t] = true;
                work.push(t);
            }
            Ok(())
        };
        let mut step_block = |start: &mut Vec<Option<Vec<u8>>>,
                              queued: &mut [bool],
                              work: &mut Vec<usize>,
                              check: bool,
                              bi: usize|
         -> Result<(), Error> {
            scratch.check()?;
            now.copy_from_slice(start[bi].as_ref().unwrap());
            for (offset, i) in insts(bi).iter().enumerate() {
                let index = b.blocks[bi].insts.start as usize + offset;
                if check {
                    self.stale
                        .bind_regions(index, &now)
                        .map_err(|e| Error::Own(e.in_block(bi)))?;
                }
                self.stale.activated(index, &now, &mut pending);
                scratch.check()?;
                self.acts(m, i, &mut acts);
                let fail = i.fail(b);
                if !check && let (Some(f), false) = (fail, matches!(i, Inst::Drop { .. })) {
                    edge_buf.copy_from_slice(&now);
                    for a in acts
                        .iter()
                        .filter(|a| matches!(a, Act::Consume(_) | Act::ViewCall(_)))
                    {
                        self.apply(m, &mut edge_buf, a, false, &mut seen)
                            .map_err(|e| Error::Own(e.in_block(bi)))?;
                    }
                    self.stale.arm(&pending, &mut edge_buf, true);
                    send(start, queued, work, bi, f.index(), &edge_buf)?;
                }
                for a in &acts {
                    self.apply(m, &mut now, a, check, &mut seen)
                        .map_err(|e| Error::Own(e.in_block(bi)))?;
                }
                self.stale.arm(&pending, &mut now, false);
                if !check && let (Some(f), true) = (fail, matches!(i, Inst::Drop { .. })) {
                    send(start, queued, work, bi, f.index(), &now)?;
                }
            }
            let edge = |e: &EdgeId| b.edges[e.index()].target.index();
            if check {
                self.check_edges(&now, bi)
                    .map_err(|e| Error::Own(e.in_block(bi)))?;
            }
            if let Terminator::Branch { condition, yes, no } = &b.terminators[bi]
                && let Some(f) = self.flag_of.get(&condition.index())
                && now[self.stale_base + self.read_idx[&condition.index()]] == 0
            {
                if !check {
                    edge_buf.copy_from_slice(&now);
                    for &p in self.guards.get(f).map_or(&[][..], |v| v) {
                        edge_buf[p] &= T;
                        now[p] &= F;
                    }
                    self.transfer(&mut edge_buf, *yes);
                    self.transfer(&mut now, *no);
                    send(start, queued, work, bi, edge(yes), &edge_buf)?;
                    send(start, queued, work, bi, edge(no), &now)?;
                }
            } else {
                if let Terminator::Raise { cause, .. } = b.terminators[bi] {
                    for a in cause.addresses() {
                        self.apply(m, &mut now, &Act::Use(a), check, &mut seen)
                            .map_err(|e| Error::Own(e.in_block(bi)))?;
                    }
                }
                if check {
                    let exit = match b.terminators[bi] {
                        Terminator::Return(_) => Some(true),
                        Terminator::Propagate | Terminator::Raise { cleanup: None, .. } => {
                            Some(false)
                        }
                        _ => None,
                    };
                    if let Some(returns) = exit {
                        self.stale_exit(&now, returns)
                            .map_err(|e| Error::Own(e.in_block(bi)))?;
                    }
                }
                if check && let Terminator::Return(r) = b.terminators[bi] {
                    let values = r.get(&b.pools.values).unwrap_or_default();
                    for (v, _) in values.iter().zip(&self.own_results).filter(|(_, o)| **o) {
                        self.apply(m, &mut now, &Act::Consume(*v), true, &mut seen)
                            .map_err(|e| Error::Own(e.in_block(bi)))?;
                    }
                    for v in values {
                        for p in &self.n.vals[v.index()] {
                            refuse(p.root >= self.slots, Kind::ReturnsSlotPointer, || {
                                format!("v{}: returns a pointer into local slot s{}", v.0, p.root)
                            })
                            .map_err(|e| Error::Own(e.in_block(bi)))?;
                        }
                    }
                    let anchor = if !self.has_dest {
                        None
                    } else if now[self.dest_escaped] != 0 {
                        Some((Kind::ReturnsLocalAnchor, "a view anchored on a local slot"))
                    } else if self.dest_may_be_dropped(&now) {
                        Some((
                            Kind::ReturnsDroppedAnchor,
                            "a dest view whose anchor may be dropped",
                        ))
                    } else {
                        None
                    };
                    if let Some((kind, what)) = anchor {
                        let refusal = Refusal::new(kind, format!("returns {what}"));
                        return Err(Error::Own(refusal.in_block(bi)));
                    }
                }
                if !check {
                    let edges: Vec<EdgeId> = match &b.terminators[bi] {
                        Terminator::Jump(e) => vec![*e],
                        Terminator::Branch { yes, no, .. } => vec![*yes, *no],
                        Terminator::Switch {
                            arms, otherwise, ..
                        } => arms
                            .get(&b.pools.arms)
                            .unwrap_or_default()
                            .iter()
                            .map(|a| a.edge)
                            .chain([*otherwise])
                            .collect(),
                        _ => vec![],
                    };
                    if edges.is_empty() {
                        for t in successors_of_terminator(b, bi) {
                            send(start, queued, work, bi, t, &now)?;
                        }
                    }
                    for e in edges {
                        edge_buf.copy_from_slice(&now);
                        self.transfer(&mut edge_buf, e);
                        send(start, queued, work, bi, edge(&e), &edge_buf)?;
                    }
                }
            }
            Ok(())
        };
        let mut first_refusal: Option<(usize, Error)> = None;
        for component in groups.into_iter().rev() {
            scratch.check()?;
            for &bi in &component {
                if start[bi].is_some() {
                    queued[bi] = true;
                    work.push(bi);
                }
            }
            while let Some(bi) = work.pop() {
                queued[bi] = false;
                step_block(start, &mut queued, &mut work, false, bi)?;
            }
            for bi in component {
                if start[bi].is_none() {
                    continue;
                }
                if first_refusal
                    .as_ref()
                    .is_none_or(|(earlier, _)| bi < *earlier)
                {
                    match step_block(start, &mut queued, &mut work, true, bi) {
                        Ok(()) => {}
                        Err(error @ Error::Own(_)) => first_refusal = Some((bi, error)),
                        Err(error) => return Err(error),
                    }
                }
                if !keep_states {
                    drop(start[bi].take());
                    scratch.refund(width);
                }
            }
        }
        first_refusal.map_or(Ok(()), |(_, error)| Err(error))
    }
    pub(super) fn may_bind(&self, now: &[u8], q: usize, t: usize) -> bool {
        self.binds[q]
            .iter()
            .filter(|&&(join, _, _)| join == t)
            .all(|&(_, _, binding)| now[binding] & D != 0)
    }
    pub(super) fn drop_bound(
        &self,
        now: &mut [u8],
        q: usize,
        via: &[usize],
        seen: &mut Vec<usize>,
    ) {
        let mut any = false;
        for &p in &self.pairs[q] {
            let d = self.bound_drop(now, q, p, via);
            any |= d != 0;
            now[p] |= d;
        }
        if any {
            self.invalidate(now, &self.lent[q], seen);
        }
    }
    fn bound_drop(&self, now: &[u8], q: usize, p: usize, via: &[usize]) -> u8 {
        let bound = self.binds[q]
            .iter()
            .filter(|&&(t, pp, _)| pp == p && via.contains(&t))
            .fold(0, |m, &(_, _, bp)| m | now[bp]);
        dropped(now[p], true) & bound & D
    }
    pub(super) fn drop_shadows(
        &self,
        now: &mut [u8],
        q: usize,
        bound: bool,
        via: &[usize],
        seen: &mut Vec<usize>,
    ) {
        let tracked = &self.tracked;
        let held = |t: usize| via.iter().any(|&o| overlap(&tracked[o], &tracked[t]));
        let marks: Vec<usize> = self.shadow[q]
            .iter()
            .copied()
            .filter(|&t| !held(t) && (bound || self.may_bind(now, q, t)))
            .collect();
        let dropped_q = &tracked[q];
        let over = |t: &Pl, u: &Pl| {
            self.n.vals[self.joins[t.root - self.roots]]
                .iter()
                .filter(|src| !src.cut)
                .all(|src| {
                    let at = |p: &Pl| {
                        let mut x = src.clone();
                        x.steps.extend(p.steps.iter().copied());
                        x
                    };
                    let x = at(u);
                    !overlap(&at(t), dropped_q)
                        || (x.root == dropped_q.root && dropped_q.steps.starts_with(&x.steps))
                })
        };
        let finer = |t: &Pl| {
            !t.cut
                && marks.iter().map(|&u| &tracked[u]).any(|u| {
                    !u.cut
                        && u.root == t.root
                        && u.steps.len() > t.steps.len()
                        && u.steps.starts_with(&t.steps)
                        && over(t, u)
                })
        };
        for &t in marks.iter().filter(|&&t| !finer(&tracked[t])) {
            if bound {
                self.drop_shadow(now, q, t, via);
            } else {
                self.drop(now, t, false, seen);
            }
        }
    }
    pub(super) fn drop_shadow(&self, now: &mut [u8], q: usize, t: usize, via: &[usize]) {
        for &pt in &self.pairs[t] {
            let same = self
                .guards
                .values()
                .find(|g| g.contains(&pt))
                .and_then(|g| self.pairs[q].iter().find(|p| g.contains(p)));
            let d = dropped(now[pt], true);
            now[pt] |= match same {
                Some(&p) => {
                    let (yes, no) = halves(self.bound_drop(now, q, p, via));
                    d & ((if yes { T } else { 0 }) | (if no { F } else { 0 }))
                }
                None => d,
            };
        }
    }
    fn check_edges(&self, now: &[u8], bi: usize) -> Result<(), Refusal> {
        let b = self.b;
        let mut edges = vec![];
        match &b.terminators[bi] {
            Terminator::Jump(e) => edges.push(*e),
            Terminator::Branch { yes, no, .. } => edges.extend([*yes, *no]),
            Terminator::Switch {
                arms, otherwise, ..
            } => {
                edges.extend(
                    arms.get(&b.pools.arms)
                        .unwrap_or_default()
                        .iter()
                        .map(|a| a.edge),
                );
                edges.push(*otherwise);
            }
            _ => {}
        }
        for e in edges {
            let args = ptr_args(b, &b.edges[e.index()]);
            for (k, &(a, _)) in args.iter().enumerate() {
                if !self.modes.owned(a) {
                    continue;
                }
                let at = self.consumed + self.modes.bit[a.index()] as usize;
                refuse(now[at] == 0, Kind::DoubleConsume, || {
                    format!("v{}: an edge gives it up where it may be consumed", a.0)
                })?;
                refuse(
                    args[..k].iter().all(|&(x, _)| x != a),
                    Kind::DoubleConsume,
                    || format!("v{}: an edge gives it up twice", a.0),
                )?;
            }
        }
        Ok(())
    }
    pub(super) fn transfer(&self, now: &mut [u8], e: EdgeId) {
        self.stale.transfer(now, e);
        let mut owners = vec![];
        for (a, p) in ptr_args(self.b, &self.b.edges[e.index()]) {
            if self.modes.owned(p) {
                let bit = |v: ValueId| self.consumed + self.modes.bit[v.index()] as usize;
                let was = if self.modes.owned(a) { now[bit(a)] } else { 0 };
                if self.modes.owned(a) {
                    now[bit(a)] = 1;
                }
                owners.push((bit(p), was));
            }
        }
        for (at, was) in owners {
            now[at] = was;
        }
        self.transfer_places(now, e);
    }
    fn transfer_places(&self, now: &mut [u8], e: EdgeId) {
        let mut set = vec![];
        let mut derive = vec![];
        let mut bind = vec![];
        for (a, p) in ptr_args(self.b, &self.b.edges[e.index()]) {
            let Some(k) = self.joins.iter().position(|&j| j == p.index()) else {
                continue;
            };
            let srcs = if !self.j.vals[a.index()].is_empty() {
                &self.j.vals[a.index()]
            } else {
                &self.n.vals[a.index()]
            };
            let append = |src: &Pl, tp: &Pl| {
                let mut x = src.clone();
                if !x.cut {
                    for &step in &tp.steps {
                        if x.steps.len() >= DEEP {
                            x.cut = true;
                            break;
                        }
                        x.steps.push(step);
                    }
                }
                x.cut |= tp.cut;
                x
            };
            for (t, tp) in self.tracked.iter().enumerate() {
                if tp.root != self.roots + k {
                    continue;
                }
                let mut v = 0;
                let mut vd = 0;
                for src in srcs {
                    let x = append(src, tp);
                    for q in (0..self.tracked.len()).filter(|&q| overlap(&x, &self.tracked[q])) {
                        let z = self.pairs[q].iter().any(|&p| now[p] & Z != 0);
                        v |= if self.may_drop(now, q) { D } else { 0 } | if z { Z } else { 0 };
                        vd |= now[self.derived + q];
                    }
                }
                set.push((t, if v & D == 0 { Z } else { v | D }));
                derive.push((t, vd));
                for q in 0..self.tracked.len() {
                    for &(_, p, bp) in self.binds[q].iter().filter(|b| b.0 == t) {
                        let mut v = 0;
                        for src in srcs {
                            let x = append(src, tp);
                            let joined = (x.root >= self.roots).then(|| {
                                let at = self.tracked.iter().position(|y| *y == x);
                                (at, &self.n.vals[self.joins[x.root - self.roots]])
                            });
                            let under = match joined {
                                None => overlap(&x, &self.tracked[q]),
                                Some((at, under)) => {
                                    if let Some(&(_, _, fp)) = at.and_then(|f| {
                                        self.binds[q].iter().find(|b| b.0 == f && b.1 == p)
                                    }) {
                                        v |= now[fp];
                                        continue;
                                    }
                                    under.iter().any(|u| {
                                        let mut y = u.clone();
                                        if !y.cut {
                                            y.steps.extend(x.steps.iter().copied());
                                        }
                                        overlap(&y, &self.tracked[q])
                                    })
                                }
                            };
                            v |= if under {
                                dropped(now[bp], true)
                            } else {
                                begun(now[bp])
                            };
                        }
                        bind.push((bp, if v == 0 { begun(now[bp]) } else { v }));
                    }
                }
            }
        }
        for (t, v) in set {
            for &p in &self.pairs[t] {
                now[p] = v;
            }
        }
        for (bp, v) in bind {
            now[bp] = v;
        }
        for (t, vd) in derive {
            now[self.derived + t] = vd;
        }
    }
}

pub(super) fn ended(b: &Body, signatures: &[Signature], budget: &Debit<'_>) -> Result<(), Error> {
    match crate::extent::use_after_end_with_budget(b, signatures, budget)? {
        Some(((bi, _), s)) => {
            let text = format!("s{s} is used after its storage ends");
            Err(Error::Own(
                Refusal::new(Kind::SlotAfterEnd, text).in_block(bi as usize),
            ))
        }
        None => Ok(()),
    }
}
