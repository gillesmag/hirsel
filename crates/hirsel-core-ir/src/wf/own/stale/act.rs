use super::*;

impl Own<'_> {
    pub(in crate::wf) fn stale_act(
        &self,
        now: &mut [u8],
        act: &Act,
        check: bool,
    ) -> Result<(), Refusal> {
        let s = &self.stale;
        let at = s.at;
        let set = |now: &mut [u8], bits: &[u32], to: u8| {
            for &b in bits {
                now[at + b as usize] = to;
            }
        };
        let kill_bit = |now: &mut [u8], b: u32| {
            now[at + b as usize] = 1;
            if let Some(listeners) = s.on_kill.get(&b) {
                for &(armed_via, hold_via) in listeners {
                    now[at + hold_via as usize] |= now[at + armed_via as usize];
                }
            }
        };
        let kill = |now: &mut [u8], bits: &[u32]| {
            for &b in bits {
                kill_bit(now, b);
            }
        };
        let clear = |now: &[u8], bits: &[u32]| bits.iter().all(|&b| now[at + b as usize] == 0);
        let walked = |now: &[u8], a: AddressId, x: &At<u32>| {
            refuse(clear(now, &x.walk), Kind::UseDroppedThrough, || {
                format!(
                    "a{}: reaches through a borrow a place that may be dropped",
                    a.0
                )
            })
        };
        let fresh = |now: &[u8], holds: &[(u32, u32)]| {
            holds.iter().all(|&(h, a)| {
                now[at + h as usize] == 0 || (a != NONE && now[at + a as usize] == 0)
            })
        };
        let behind = |now: &[u8], a: AddressId, x: &At<u32>| {
            refuse(fresh(now, &x.through), Kind::StaleBorrow, || {
                format!(
                    "a{}: writes through a word that may hold a stale borrow",
                    a.0
                )
            })
        };
        let unique = |now: &[u8], nodes: Option<&[u32]>, what: &dyn Fn() -> String| {
            let one = nodes.is_none_or(|n| n.iter().any(|&b| now[at + b as usize] == 0));
            refuse(one, Kind::SharedPayloadWrite, || {
                format!(
                    "{}: a counted payload whose node may have another holder",
                    what()
                )
            })
        };
        let writable = |now: &[u8], a: AddressId, x: &At<u32>, edits_carrier: bool| {
            refuse(
                !x.shared
                    && (!x.view_carrier || matches!(act, Act::Refill(_)))
                    && clear(now, &x.through_shared)
                    && (!edits_carrier
                        || clear(
                            now,
                            if matches!(act, Act::Mutate(_) | Act::Drop(_)) {
                                &x.mutates_shared
                            } else {
                                &x.contains_shared
                            },
                        )),
                Kind::WriteThroughShared,
                || format!("a{}: writes through shared storage", a.0),
            )
        };
        match *act {
            Act::Use(a) => {
                if check && let Some(x) = s.addrs.get(&a.index()) {
                    refuse(fresh(now, &x.hold), Kind::StaleBorrow, || {
                        format!("a{}: reads a word that may hold a stale borrow", a.0)
                    })?;
                    walked(now, a, x)?;
                }
            }
            Act::Drop(a) => {
                if let Some(x) = s.addrs.get(&a.index()) {
                    if check {
                        writable(now, a, x, true)?;
                        walked(now, a, x)?;
                        behind(now, a, x)?;
                        unique(now, x.payload.as_deref(), &|| format!("a{}", a.0))?;
                    }
                    kill(now, &x.full);
                }
            }
            Act::Refill(a)
            | Act::Write(a)
            | Act::Mutate(a)
            | Act::Retag(a, _)
            | Act::ResultWrite(a)
            | Act::Invalidate(a) => {
                if let Some(x) = s.addrs.get(&a.index()) {
                    if check {
                        writable(
                            now,
                            a,
                            x,
                            matches!(act, Act::Mutate(_) | Act::Invalidate(_)),
                        )?;
                        behind(now, a, x)?;
                        unique(now, x.payload.as_deref(), &|| format!("a{}", a.0))?;
                    }
                    match act {
                        Act::Retag(_, tag) => {
                            for &(case, bit) in &x.case_holds {
                                if case != *tag {
                                    now[at + bit as usize] = 0;
                                }
                            }
                        }
                        Act::Mutate(_) | Act::Invalidate(_) => {}
                        _ => set(now, &x.clear, 0),
                    }
                    if let Some(i) = x.write {
                        let write = &s.writes[i];
                        kill(now, &write.deep);
                        let kept = match *act {
                            Act::Retag(_, case) => Some(case),
                            _ => None,
                        };
                        for &(c, b) in &write.cased {
                            if kept != Some(c) {
                                kill_bit(now, b);
                            }
                        }
                    }
                }
            }
            Act::Consume(v) => kill(now, s.consumes.get(&v.index()).map_or(&[], |x| x)),
            Act::Dead(slot) => kill(now, s.deads.get(&slot).map_or(&[], |x| x)),
            Act::Begin(slot) => set(now, s.begins.get(&slot).map_or(&[], |x| x), 0),
            Act::Live(v) => {
                if check && s.tracks(v) {
                    refuse(
                        now[at + s.bit[v.index()] as usize] == 0,
                        Kind::StaleBorrow,
                        || format!("v{}: a borrow used where its place may have died", v.0),
                    )?;
                }
            }
            Act::Define(v) => {
                if s.tracks(v) {
                    now[at + s.bit[v.index()] as usize] = 0;
                }
                for &(t, w) in s.defs.get(&v.index()).into_iter().flatten() {
                    now[at + t as usize] = now[at + w as usize];
                }
                if let Some(&n) = s.node.get(v.index()).filter(|&&n| n != NONE) {
                    now[at + n as usize] = u8::from(!s.fresh[v.index()]);
                }
            }
            Act::Escape(arg) => set(now, s.escapes.get(&arg).map_or(&[], |x| x), 1),
            Act::MutArg(v) => {
                if check {
                    unique(now, s.muts.get(&v.index()).map(|x| &x[..]), &|| {
                        format!("v{}", v.0)
                    })?;
                }
            }
            Act::ViewCall(arg) => kill(now, s.view_calls.get(&arg).map_or(&[], |x| x)),
            _ => {}
        }
        Ok(())
    }

    pub(in crate::wf) fn stale_exit(&self, now: &[u8], returns: bool) -> Result<(), Refusal> {
        let s = &self.stale;
        for &q in &s.mut_buffers {
            refuse(!self.may_drop(now, q), Kind::UseDropped, || {
                format!(
                    "leaves the caller's region buffer {} unfilled",
                    self.show(&self.tracked[q])
                )
            })?;
        }
        for &(h, a, dest, permits) in &s.exits {
            if (!returns && dest) || (a != NONE && now[s.at + a as usize] == 0) {
                continue;
            }
            refuse(
                h == NONE || now[s.at + h as usize] == 0,
                Kind::StaleBorrow,
                || "leaves a view of a block given up in a place the caller keeps".into(),
            )?;
            refuse(permits, Kind::BorrowEscape, || {
                "leaves a borrow in a caller's place without a permitted origin".into()
            })?;
        }
        Ok(())
    }
}

impl Stale {
    pub(in crate::wf) fn tracks(&self, v: ValueId) -> bool {
        self.bit.get(v.index()).is_some_and(|&b| b != NONE)
    }
    pub(in crate::wf) fn defines(&self, v: ValueId) -> bool {
        self.tracks(v)
            || self.node.get(v.index()).is_some_and(|&b| b != NONE)
            || self.defs.contains_key(&v.index())
    }
    pub(in crate::wf) fn escapes(&self, arg: Arg) -> bool {
        self.escapes.contains_key(&arg)
    }
    pub(in crate::wf) fn lends_payload(&self, v: ValueId) -> bool {
        self.muts.contains_key(&v.index())
    }
    pub(in crate::wf) fn init(&self, init: &mut [u8]) {
        for &bit in &self.initial_regions {
            init[self.at + bit as usize] = 1;
        }
        for s in &mut init[self.at + self.nodes..self.at + self.width] {
            *s = 1;
        }
    }
    pub(in crate::wf) fn transfer(&self, now: &mut [u8], e: EdgeId) {
        let Some((clears, moves)) = self.edges.get(&e.index()) else {
            return;
        };
        for &b in clears {
            now[self.at + b as usize] = 0;
        }
        let read = |&(from, and_from, _, other): &Move| {
            if from == NONE {
                other
            } else if and_from == NONE {
                now[self.at + from as usize]
            } else {
                now[self.at + from as usize] & now[self.at + and_from as usize]
            }
        };
        let mut small = [0u8; 8];
        let mut large = Vec::new();
        let got: &[u8] = if moves.len() <= small.len() {
            for (g, m) in small.iter_mut().zip(moves) {
                *g = read(m);
            }
            &small[..moves.len()]
        } else {
            large.extend(moves.iter().map(read));
            &large
        };
        for (&g, &(_, _, to, _)) in got.iter().zip(moves) {
            now[self.at + to as usize] = g;
        }
    }
}
