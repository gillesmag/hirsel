use super::own::{Act, D, F, Own, T, Z, begun, dropped, halves, prepare};
use super::own_names::{DEEP, Layouts, Pl, covers, overlap, ptr_args};
use super::*;
use crate::decode::Debit;

#[cfg(test)]
#[path = "own_proof.rs"]
pub(crate) mod proof;

pub(super) fn check(
    m: &Module,
    sig: &Signature,
    b: &Body,
    layouts: &mut Layouts<'_, '_>,
    budget: &Debit<'_>,
) -> Result<(), Error> {
    let scratch = budget.scratch();
    if let Some((own, width)) = prepare(m, sig, b, layouts, &scratch)? {
        own.solve(m, width, &scratch, &mut Vec::new())?;
    }
    Ok(())
}

/// Per address, whether its type needs cleanup: only computed when some `copy` or
/// `move` reads a `view` parameter's place, since only that starts a view-derived one.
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
                if facts.get(t.index()).is_some_and(|f| f.drops));
        }
    }
    Ok(cleans)
}

impl Own<'_> {
    /// Whether place `r` roots at a `view` parameter's place.
    pub(super) fn is_view(&self, r: &Pl) -> bool {
        r.root >= self.slots && r.root < self.roots && self.views[r.root - self.slots]
    }
    /// The tracked places address `a` reaches: through a join, and under it.
    pub(super) fn reach(&self, a: AddressId) -> impl Iterator<Item = usize> + '_ {
        let under = self.n.addrs[a.index()]
            .iter()
            .filter_map(|r| self.tracked.iter().position(|t| t == r));
        self.hits[a.index()].iter().copied().chain(under)
    }
    /// A copy into `to` of bytes that may be a view's, or view-derived, makes every
    /// tracked place it may write whole view-derived. A place that only holds the
    /// written one (a holder whose field took a view) is not: its drop recipe may
    /// not drop that field (a `View` field never is). Joins OR the bit; only places
    /// some drop reaches are tracked, so a chain through an untracked slot is lost.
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
    /// Run the analysis to its fixed point, leaving each block's start state in `start`
    /// (`None` where none reaches it), then check every reached block from its start.
    pub(super) fn solve(
        &self,
        m: &Module,
        width: usize,
        scratch: &Debit<'_>,
        start: &mut Vec<Option<Vec<u8>>>,
    ) -> Result<(), Error> {
        let b = self.b;
        let insts = |bi: usize| b.blocks[bi].insts.get(&b.insts).unwrap_or_default();
        let blocks = b.blocks.len();
        start.clear();
        scratch.reserve(start, blocks)?;
        start.resize_with(blocks, || None);
        if blocks > 0 {
            let mut init = Vec::new();
            scratch.reserve(&mut init, width)?;
            init.resize(width, Z);
            // Borrows are inactive until their call runs; flag reads are stale until read.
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
            start[0] = Some(init);
        }
        let mut queued = Vec::new();
        scratch.reserve(&mut queued, blocks)?;
        queued.resize(blocks, false);
        let mut work = Vec::new();
        scratch.reserve(&mut work, blocks)?;
        if blocks > 0 {
            work.push(0usize);
            queued[0] = true;
        }
        let mut seen = Vec::new();
        scratch.reserve(&mut seen, self.tracked.len())?;
        let mut acts = Vec::new();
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
            if changed && !queued[t] {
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
            for i in insts(bi) {
                scratch.check()?;
                self.acts(m, i, &mut acts);
                let fail = i.fail(b);
                if !check && let (Some(f), false) = (fail, matches!(i, Inst::Drop { .. })) {
                    send(start, queued, work, f.index(), &now)?;
                }
                for a in &acts {
                    self.apply(m, &mut now, a, check, &mut seen)
                        .map_err(|e| Error::Invalid(format!("b{bi}: {e}")))?;
                }
                if !check && let (Some(f), true) = (fail, matches!(i, Inst::Drop { .. })) {
                    send(start, queued, work, f.index(), &now)?;
                }
            }
            let edge = |e: &EdgeId| b.edges[e.index()].target.index();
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
                    send(start, queued, work, edge(yes), &edge_buf)?;
                    send(start, queued, work, edge(no), &now)?;
                }
            } else {
                if let Terminator::Raise { cause, .. } = b.terminators[bi] {
                    for a in cause.addresses() {
                        self.apply(m, &mut now, &Act::Use(a), check, &mut seen)
                            .map_err(|e| Error::Invalid(format!("b{bi}: {e}")))?;
                    }
                }
                if check && let Terminator::Return(r) = b.terminators[bi] {
                    for v in r.get(&b.pools.values).unwrap_or_default() {
                        for p in &self.n.vals[v.index()] {
                            need(p.root >= self.slots, || {
                                format!(
                                    "b{bi}: v{}: returns a pointer into local slot s{}",
                                    v.0, p.root
                                )
                            })
                            .map_err(Error::Invalid)?;
                        }
                    }
                    if self.has_dest && now[self.dest_escaped] != 0 {
                        return Err(Error::Invalid(format!(
                            "b{bi}: returns a view anchored on a local slot"
                        )));
                    }
                    if self.has_dest && self.dest_may_be_dropped(&now) {
                        return Err(Error::Invalid(format!(
                            "b{bi}: returns a dest view whose anchor may be dropped"
                        )));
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
                            send(start, queued, work, t, &now)?;
                        }
                    }
                    for e in edges {
                        edge_buf.copy_from_slice(&now);
                        self.transfer(&mut edge_buf, e);
                        send(start, queued, work, edge(&e), &edge_buf)?;
                    }
                }
            }
            Ok(())
        };
        while let Some(bi) = work.pop() {
            queued[bi] = false;
            step_block(start, &mut queued, &mut work, false, bi)?;
        }
        for bi in 0..blocks {
            if start[bi].is_some() {
                step_block(start, &mut queued, &mut work, true, bi)?;
            }
        }
        Ok(())
    }
    /// A direct drop of `q` reaches join place `t` only if every flag pairing
    /// allows that binding on the current path. Moving `q` into the join
    /// clears its drop flag, so its guarded cleanup cannot drop that result.
    pub(super) fn may_bind(&self, now: &[u8], q: usize, t: usize) -> bool {
        self.binds[q]
            .iter()
            .filter(|&&(join, _, _)| join == t)
            .all(|&(_, _, binding)| now[binding] & D != 0)
    }
    /// Drop place `q` through the joins `via`: in each of its pairings, only in the
    /// halves where one of them may be bound to it.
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
    /// What a drop through the joins `via` drops of place `q` in its pairing `p`: the
    /// halves where one of them may be bound to it. Applying it changes no half's
    /// presence, so it reads the same after [`Self::drop_bound`] as before.
    fn bound_drop(&self, now: &[u8], q: usize, p: usize, via: &[usize]) -> u8 {
        let bound = self.binds[q]
            .iter()
            .filter(|&&(t, pp, _)| pp == p && via.contains(&t))
            .fold(0, |m, &(_, _, bp)| m | now[bp]);
        dropped(now[p], true) & bound & D
    }
    /// Place `q` was just dropped, through the joins `via` when `bound`: mark the join
    /// places that may be it. A join place overlapping one dropped through the join is
    /// that drop's: `Two(..)` dropping `*v.case1.0` leaves `*v` and `*v.case1.1`
    /// undropped. A join place `t` that holds a finer marked place `u` of its own join
    /// leaves the mark to it when, from every place the join may point at where `t`
    /// reaches `q`, `u` lies whole over `q`: dropping `*w`, which `*v.1` passed on, marks
    /// `*v.1` and leaves `*v` and `*v.0` undropped. Any use or drop reaching `q` through
    /// `*v` overlaps `*v.1`, so it still sees the drop. One place the join may point at
    /// where `u` misses `q` keeps `t` marked: from there, `q` is reached through `t`
    /// alone.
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
    /// Join place `t` may be place `q`, which a drop through the joins `via` dropped
    /// ([`Self::drop_bound`]): under a flag that guards both, `t` may be dropped only
    /// in the halves where `q` was; under any other, wherever it is.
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
    /// Edge `e` binds each join parameter's places to what its argument names on
    /// this path: each tracked join place takes the state of the places it is now.
    pub(super) fn transfer(&self, now: &mut [u8], e: EdgeId) {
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
                // Bind the join to what its argument names here: a joined
                // argument's binding, or each place it names.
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
