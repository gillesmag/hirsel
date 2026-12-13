use super::*;
use std::collections::HashSet;

pub(super) struct JoinHolds {
    join_routed: Vec<bool>,
    ptr_base: Vec<u32>,
    counted_target: Vec<bool>,
    pairs: Vec<(u32, u32)>,
    seen: HashSet<(u32, u32)>,
    by_hold: HashMap<u32, Vec<u32>>,
}

fn may_reach_target(q: &Pl, t: &Pl) -> bool {
    if overlap(q, t) {
        return true;
    }
    // A subsequent `Step::Byte` on a cut byte-window place can step out of the
    // window back to the enclosing place before the window.
    if q.cut && q.root == t.root {
        let after = q
            .steps
            .iter()
            .rposition(|&(k, ..)| k == 6)
            .map_or(0, |d| d + 1);
        if let Some(w) = q.steps[after..]
            .iter()
            .rposition(|&(k, ..)| matches!(k, 3 | 4))
        {
            let trimmed = Pl {
                root: q.root,
                steps: q.steps[..after + w].to_vec(),
                cut: true,
            };
            return overlap(&trimmed, t);
        }
    }
    false
}

fn val_reaches(l: &Names, v: usize, ts: &[Pl]) -> bool {
    l.vals[v]
        .iter()
        .any(|q| ts.iter().any(|t| may_reach_target(q, t)))
}

impl JoinHolds {
    pub(super) fn new(
        b: &Body,
        modes: &Modes,
        borrow: &[bool],
        holds: &[&[Pl]],
        scratch: &Debit<'_>,
    ) -> Result<Self, Error> {
        let nv = b.values.len();
        let mut join_routed = Vec::new();
        scratch.reserve(&mut join_routed, nv)?;
        join_routed.resize(nv, false);
        for k in b.blocks.iter().skip(1) {
            for p in k.params.get(&b.pools.values).unwrap_or_default() {
                if borrow[p.index()] {
                    join_routed[p.index()] = true;
                }
            }
        }
        let mut ptr_base = Vec::new();
        scratch.reserve(&mut ptr_base, nv)?;
        ptr_base.resize(nv, NONE);
        for inst in &b.insts {
            if let Inst::Pointer { result, address } = *inst
                && borrow[result.index()]
                && let Some(base) = modes.base[address.index()]
            {
                ptr_base[result.index()] = base.0;
            }
        }
        loop {
            scratch.check()?;
            let mut grew = false;
            for v in 0..nv {
                if !join_routed[v] && ptr_base[v] != NONE && join_routed[ptr_base[v] as usize] {
                    join_routed[v] = true;
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let mut counted_target = Vec::new();
        scratch.reserve(&mut counted_target, holds.len())?;
        counted_target.extend(holds.iter().map(|ts| {
            ts.iter().any(|t| {
                t.steps
                    .iter()
                    .any(|&(k, n, _)| matches!(k, 6 | 7) && n != 0)
            })
        }));
        Ok(Self {
            join_routed,
            ptr_base,
            counted_target,
            pairs: Vec::new(),
            seen: HashSet::new(),
            by_hold: HashMap::new(),
        })
    }

    pub(super) fn selective(&self, l: &Names, v: usize, e: u32, holds: &[&[Pl]]) -> bool {
        let ts = holds[e as usize];
        self.join_routed[v]
            && !self.counted_target[e as usize]
            && !ts.is_empty()
            && l.vals[v]
                .iter()
                .any(|q| !ts.iter().any(|t| may_reach_target(q, t)))
    }

    pub(super) fn record(&mut self, v: u32, e: u32, scratch: &Debit<'_>) -> Result<(), Error> {
        if self.seen.insert((v, e)) {
            scratch.reserve(&mut self.pairs, 1)?;
            scratch.allocation::<(u32, u32)>(1)?;
            self.pairs.push((v, e));
        }
        Ok(())
    }

    pub(super) fn close(
        &mut self,
        b: &Body,
        l: &Names,
        holds: &[&[Pl]],
        scratch: &Debit<'_>,
    ) -> Result<(), Error> {
        if self.pairs.is_empty() {
            return Ok(());
        }
        let mut incoming: HashMap<u32, Vec<u32>> = HashMap::new();
        for edge in &b.edges {
            for (arg, param) in ptr_args(b, edge) {
                if self.join_routed[param.index()] {
                    scratch.allocation::<u32>(1)?;
                    push(incoming.entry(param.0).or_default(), arg.0);
                }
            }
        }
        let mut i = 0;
        while i < self.pairs.len() {
            scratch.check()?;
            let (v, e) = self.pairs[i];
            i += 1;
            let base = self.ptr_base[v as usize];
            if base != NONE {
                if self.join_routed[base as usize] {
                    self.record(base, e, scratch)?;
                }
            } else if let Some(args) = incoming.get(&v).cloned() {
                for arg in args {
                    if self.selective(l, arg as usize, e, holds) {
                        self.record(arg, e, scratch)?;
                    }
                }
            }
        }
        for &(v, e) in &self.pairs {
            scratch.allocation::<u32>(1)?;
            self.by_hold.entry(e).or_default().push(v);
        }
        Ok(())
    }

    pub(super) fn by_hold(&self, e: u32) -> &[u32] {
        self.by_hold.get(&e).map_or(&[], |vs| vs.as_slice())
    }

    pub(super) fn check_target(
        &mut self,
        l: &Names,
        base: Option<ValueId>,
        e: u32,
        holds: &[&[Pl]],
        scratch: &Debit<'_>,
    ) -> Result<(Id, Id), Error> {
        if let Some(v) = base.filter(|v| self.selective(l, v.index(), e, holds)) {
            self.record(v.0, e, scratch)?;
            let id = Id::HoldVia(v.0, e);
            Ok((id, id))
        } else {
            Ok((Id::Hold(e), Id::Armed(e)))
        }
    }

    pub(super) fn extend_clears(
        &self,
        e: u32,
        out: &mut Vec<Id>,
        scratch: &Debit<'_>,
    ) -> Result<(), Error> {
        let vs = self.by_hold(e);
        scratch.allocation::<Id>(2 + vs.len() * 2)?;
        push(out, Id::Hold(e));
        push(out, Id::Armed(e));
        for &v in vs {
            push(out, Id::HoldVia(v, e));
            push(out, Id::ArmedVia(v, e));
        }
        Ok(())
    }

    pub(super) fn extend_case_holds(
        &self,
        e: u32,
        case: u32,
        out: &mut Vec<(u32, Id)>,
        scratch: &Debit<'_>,
    ) -> Result<(), Error> {
        let vs = self.by_hold(e);
        scratch.allocation::<(u32, Id)>(1 + vs.len() * 2)?;
        out.push((case, Id::Armed(e)));
        for &v in vs {
            out.push((case, Id::ArmedVia(v, e)));
            out.push((case, Id::HoldVia(v, e)));
        }
        Ok(())
    }

    pub(super) fn activate_bits(&self, set: &mut HashSet<Id>, checked: &mut HashSet<Id>) {
        for &(v, e) in &self.pairs {
            if set.contains(&Id::Hold(e)) && set.contains(&Id::Armed(e)) {
                checked.insert(Id::Hold(e));
                checked.insert(Id::Armed(e));
                for id in [Id::HoldVia(v, e), Id::ArmedVia(v, e), Id::ReachVia(v, e)] {
                    set.insert(id);
                    checked.insert(id);
                }
            }
        }
    }

    pub(super) fn finish(
        &self,
        b: &Body,
        l: &Names,
        holds: &[&[Pl]],
        bits: &HashMap<Id, u32>,
        st: &mut Stale,
        scratch: &Debit<'_>,
    ) -> Result<(), Error> {
        let mut by_param: HashMap<u32, Vec<u32>> = HashMap::new();
        for &(v, e) in &self.pairs {
            let (
                Some(&hold_e),
                Some(&armed_e),
                Some(&hold_via),
                Some(&armed_via),
                Some(&reach_via),
            ) = (
                bits.get(&Id::Hold(e)),
                bits.get(&Id::Armed(e)),
                bits.get(&Id::HoldVia(v, e)),
                bits.get(&Id::ArmedVia(v, e)),
                bits.get(&Id::ReachVia(v, e)),
            )
            else {
                continue;
            };
            scratch.allocation::<(u32, u32)>(1)?;
            st.on_kill
                .entry(hold_e)
                .or_default()
                .push((armed_via, hold_via));
            scratch.allocation::<(u32, u32, u32, u32)>(1)?;
            st.on_arm
                .entry(armed_e)
                .or_default()
                .push((reach_via, armed_via, hold_via, hold_e));
            let base = self.ptr_base[v as usize];
            if base != NONE {
                if let (Some(&u_reach), Some(&u_armed), Some(&u_hold)) = (
                    bits.get(&Id::ReachVia(base, e)),
                    bits.get(&Id::ArmedVia(base, e)),
                    bits.get(&Id::HoldVia(base, e)),
                ) {
                    scratch.allocation::<(u32, u32)>(3)?;
                    let defs = st.defs.entry(v as usize).or_default();
                    defs.push((reach_via, u_reach));
                    defs.push((armed_via, u_armed));
                    defs.push((hold_via, u_hold));
                }
            } else {
                scratch.allocation::<u32>(1)?;
                by_param.entry(v).or_default().push(e);
            }
        }
        if by_param.is_empty() {
            return Ok(());
        }
        for (edge_idx, edge) in b.edges.iter().enumerate() {
            let mut extra = Vec::new();
            for (arg, param) in ptr_args(b, edge) {
                let Some(es) = by_param.get(&param.0) else {
                    continue;
                };
                for &e in es {
                    let reach_to = bits[&Id::ReachVia(param.0, e)];
                    let armed_to = bits[&Id::ArmedVia(param.0, e)];
                    let hold_to = bits[&Id::HoldVia(param.0, e)];
                    if let (Some(&r_from), Some(&a_from), Some(&h_from)) = (
                        bits.get(&Id::ReachVia(arg.0, e)),
                        bits.get(&Id::ArmedVia(arg.0, e)),
                        bits.get(&Id::HoldVia(arg.0, e)),
                    ) {
                        extra.push((r_from, NONE, reach_to, 0));
                        extra.push((a_from, NONE, armed_to, 0));
                        extra.push((h_from, NONE, hold_to, 0));
                    } else if val_reaches(l, arg.index(), holds[e as usize]) {
                        let hold_e = bits[&Id::Hold(e)];
                        let armed_e = bits[&Id::Armed(e)];
                        extra.push((NONE, NONE, reach_to, 1));
                        extra.push((armed_e, NONE, armed_to, 1));
                        extra.push((hold_e, armed_e, hold_to, 0));
                    } else {
                        extra.push((NONE, NONE, reach_to, 0));
                        extra.push((NONE, NONE, armed_to, 0));
                        extra.push((NONE, NONE, hold_to, 0));
                    }
                }
            }
            if !extra.is_empty() {
                scratch.allocation::<Move>(extra.len())?;
                st.edges.entry(edge_idx).or_default().1.extend(extra);
            }
        }
        Ok(())
    }
}
