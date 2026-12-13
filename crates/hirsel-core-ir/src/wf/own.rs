mod acts;
mod drops;
pub(super) mod modes;
mod stale;

pub(super) use acts::Act;

use super::own_flow::cleaning;
use super::own_names::{
    DEEP, Layouts, Names, Pl, check_call, check_moves, covers, fills_rows, loans,
    local_owned_slots, names, overlap, ptr_args,
};
pub(super) use super::own_names::{anchors, is_flag_slot};
use super::*;
use crate::decode::Debit;
use RefusalKind as Kind;

const ZT: u8 = 1;
const ZF: u8 = 2;
const DT: u8 = 4;
const DF: u8 = 8;
pub(super) const T: u8 = ZT | DT;
pub(super) const F: u8 = ZF | DF;
pub(super) const D: u8 = DT | DF;
pub(super) const Z: u8 = ZT | ZF;

pub(super) fn halves(s: u8) -> (bool, bool) {
    (s & T != 0, s & F != 0)
}
pub(super) fn dropped(s: u8, strong: bool) -> u8 {
    let (t, f) = halves(s);
    let d = (if t { DT } else { 0 }) | (if f { DF } else { 0 });
    if strong { d } else { s | d }
}
pub(super) fn begun(s: u8) -> u8 {
    let (t, f) = halves(s);
    (if t { ZT } else { 0 }) | (if f { ZF } else { 0 })
}
fn flag(s: u8, value: Option<bool>) -> u8 {
    let (z, d) = (s & Z != 0, s & D != 0);
    let (zs, ds) = match value {
        Some(true) => (ZT, DT),
        Some(false) => (ZF, DF),
        None => (Z, D),
    };
    (if z { zs } else { 0 }) | (if d { ds } else { 0 })
}

pub(super) struct Own<'a> {
    pub(super) b: &'a Body,
    pub(super) n: Names,
    pub(super) j: Names,
    pub(super) routed: Vec<bool>,
    pub(super) slots: usize,
    pub(super) roots: usize,
    pub(super) has_dest: bool,
    pub(super) joins: Vec<usize>,
    pub(super) views: Vec<bool>,
    pub(super) cleans: Vec<bool>,
    pub(super) derived: usize,
    pub(super) tracked: Vec<Pl>,
    pub(super) hits: Vec<Vec<usize>>,
    deref_hits: Vec<Vec<usize>>,
    pub(super) pairs: Vec<Vec<usize>>,
    pub(super) shadow: Vec<Vec<usize>>,
    pub(super) binds: Vec<Vec<(usize, usize, usize)>>,
    pub(super) borrows: Vec<Vec<usize>>,
    borrow_from_local: Vec<bool>,
    borrow_to_dest: Vec<bool>,
    anchor_slots: Vec<Vec<usize>>,
    rewrites: Vec<Vec<usize>>,
    pub(super) lends: std::collections::HashMap<usize, usize>,
    pub(super) lent: Vec<Vec<usize>>,
    held: Vec<Vec<usize>>,
    pub(super) base: usize,
    pub(super) stale_base: usize,
    pub(super) dest_escaped: usize,
    pub(super) guards: std::collections::HashMap<usize, Vec<usize>>,
    pub(super) flag_of: std::collections::HashMap<usize, usize>,
    pub(super) read_idx: std::collections::HashMap<usize, usize>,
    reads_of_flag: std::collections::HashMap<usize, Vec<usize>>,
    consts: std::collections::HashMap<usize, u64>,
    pub(super) modes: modes::Modes,
    pub(super) consumed: usize,
    pub(super) own_results: Vec<bool>,
    pub(super) stale: stale::Stale,
}

impl Own<'_> {
    fn show(&self, p: &Pl) -> String {
        let mut s = if p.root < self.slots {
            format!("s{}", p.root)
        } else if p.root < self.roots {
            format!("parameter {}", p.root - self.slots)
        } else {
            format!("*v{}", self.joins[p.root - self.roots])
        };
        for &(k, x, y) in &p.steps {
            match k {
                0 => s += &format!(".{x}"),
                1 => s += &format!(".case{x}.{y}"),
                2 => s += &format!(".seq{x}"),
                5 => s += &format!(":t{x}"),
                _ => s += &format!("[{x}..{y}]"),
            }
        }
        if p.cut {
            s += "[..]";
        }
        s
    }
    fn whole_flag(&self, a: AddressId) -> Option<usize> {
        match self.n.addrs[a.index()].as_slice() {
            [p] if p.root < self.slots && p.steps.is_empty() && !p.cut => {
                is_flag_slot(self.b, p.root).then_some(p.root)
            }
            _ => None,
        }
    }
    pub(super) fn may_drop(&self, now: &[u8], q: usize) -> bool {
        self.pairs[q].iter().all(|&p| now[p] & D != 0)
    }
    pub(super) fn dest_may_be_dropped(&self, now: &[u8]) -> bool {
        self.tracked
            .iter()
            .enumerate()
            .any(|(q, t)| t.root == self.slots && self.may_drop(now, q))
    }
    pub(super) fn apply(
        &self,
        m: &Module,
        now: &mut [u8],
        act: &Act,
        check: bool,
        seen: &mut Vec<usize>,
    ) -> Result<(), Refusal> {
        match *act {
            Act::Use(a) | Act::Reach(a) => {
                if check {
                    for &q in self.hits[a.index()]
                        .iter()
                        .chain(&self.deref_hits[a.index()])
                    {
                        refuse(!self.may_drop(now, q), Kind::UseDropped, || {
                            format!(
                                "a{}: {} is used where it may be dropped",
                                a.0,
                                self.show(&self.tracked[q])
                            )
                        })?;
                    }
                }
            }
            Act::ReadPacket(v) if check => {
                let joined = &self.j.vals[v.index()];
                let places = if joined.is_empty() {
                    &self.n.vals[v.index()]
                } else {
                    joined
                };
                for (q, place) in self.tracked.iter().enumerate() {
                    if places.iter().any(|p| overlap(p, place)) {
                        refuse(!self.may_drop(now, q), Kind::PacketReadDropped, || {
                            format!(
                                "v{}: packet reads {} where it may be dropped",
                                v.0,
                                self.show(place)
                            )
                        })?;
                    }
                }
            }
            Act::ReadPacket(_) => {}
            Act::Drop(a) => {
                let roots = &self.n.addrs[a.index()];
                if check {
                    for r in roots {
                        refuse(!self.is_view(r), Kind::DropViewParam, || {
                            format!("a{}: drops a view parameter's place", a.0)
                        })?;
                    }
                    for &q in &self.hits[a.index()] {
                        refuse(now[self.derived + q] == 0, Kind::DropDerived, || {
                            format!(
                                "a{}: drops a view-derived place {}",
                                a.0,
                                self.show(&self.tracked[q])
                            )
                        })?;
                    }
                    for &q in &self.hits[a.index()] {
                        refuse(!self.may_drop(now, q), Kind::DoubleDrop, || {
                            format!(
                                "a{}: drops {} where it may be dropped already",
                                a.0,
                                self.show(&self.tracked[q])
                            )
                        })?;
                    }
                }
                let routed = self.routed[a.index()];
                let mut own = vec![];
                if routed {
                    let joined = &self.j.addrs[a.index()];
                    for r in joined.iter().filter(|r| !r.cut) {
                        own.extend(self.tracked.iter().position(|t| t == r));
                    }
                    for &q in &own {
                        self.drop(now, q, joined.len() == 1, seen);
                    }
                }
                let strong = !routed && roots.len() == 1;
                for r in roots.iter().filter(|r| !r.cut) {
                    if let Some(q) = self.tracked.iter().position(|t| t == r) {
                        let bound = routed && self.binds[q].iter().any(|(t, _, _)| own.contains(t));
                        if bound {
                            self.drop_bound(now, q, &own, seen);
                        } else {
                            self.drop(now, q, strong, seen);
                        }
                        self.drop_shadows(now, q, bound, &own, seen);
                    }
                }
            }
            Act::Invalidate(a) => self.invalidate(now, &self.rewrites[a.index()], seen),
            Act::Refill(a)
            | Act::Write(a)
            | Act::Mutate(a)
            | Act::Retag(a, _)
            | Act::ResultWrite(a) => {
                self.invalidate(now, &self.rewrites[a.index()], seen);
                for r in &self.n.addrs[a.index()] {
                    if r.root < self.slots {
                        if let Some(ps) = self.guards.get(&r.root) {
                            for &p in ps {
                                now[p] = flag(now[p], None);
                            }
                        }
                        if let Some(ris) = self.reads_of_flag.get(&r.root) {
                            for &ri in ris {
                                now[self.stale_base + ri] = 1;
                            }
                        }
                    }
                }
                let places = if self.routed[a.index()] {
                    &self.j.addrs[a.index()]
                } else {
                    &self.n.addrs[a.index()]
                };
                if let [r] = places.as_slice() {
                    if !r.cut && self.has_dest && r.root == self.slots && r.steps.is_empty() {
                        now[self.dest_escaped] = 0;
                    }
                    for &q in &self.hits[a.index()] {
                        let target = &self.tracked[q];
                        let same_home = matches!(act, Act::ResultWrite(_))
                            && matches!(r.steps.as_slice(), [.., (3, _, _), (5, _, _)])
                            && r == target;
                        if same_home || covers(m, self.b, r, target) {
                            now[self.derived + q] = 0;
                            self.end(now, q);
                            self.mark(now, q, begun, true);
                            for &t in &self.shadow[q] {
                                self.mark(now, t, begun, false);
                            }
                        }
                    }
                }
            }
            Act::CopyToDest(from) => {
                for &q in &self.hits[from.index()] {
                    if self.held[q]
                        .iter()
                        .any(|&k| self.borrow_from_local[k] && now[self.base + k] != 0)
                    {
                        now[self.dest_escaped] = 1;
                        break;
                    }
                }
            }
            Act::Begin(s) | Act::Dead(s) => {
                let f: fn(u8) -> u8 = if matches!(act, Act::Begin(_)) {
                    begun
                } else {
                    |v| dropped(v, true)
                };
                self.invalidate(now, &self.anchor_slots[s], seen);
                for (q, t) in self.tracked.iter().enumerate() {
                    if t.root == s {
                        now[self.derived + q] = 0;
                        self.end(now, q);
                        self.mark(now, q, f, true);
                        for &t in &self.shadow[q] {
                            self.mark(now, t, f, false);
                        }
                    }
                }
            }
            Act::Lend(k, pointer) => {
                if pointer {
                    for &q in &self.borrows[k] {
                        self.mark(now, q, begun, true);
                    }
                }
                now[self.base + k] = 1;
                if self.borrow_to_dest[k] && self.borrow_from_local[k] {
                    now[self.dest_escaped] = 1;
                }
            }
            Act::Flag(f, value) => {
                for &p in self.guards.get(&f).map_or(&[][..], |v| v) {
                    now[p] = flag(now[p], value);
                }
                if let Some(ris) = self.reads_of_flag.get(&f) {
                    for &ri in ris {
                        now[self.stale_base + ri] = 1;
                    }
                }
            }
            Act::Fresh(ri) => {
                now[self.stale_base + ri] = 0;
            }
            Act::Derive(to, from) => self.derive(m, now, to, from),
            Act::Consume(v) => match self.modes.mode[v.index()] {
                modes::Mode::Owned => {
                    let at = self.consumed + self.modes.bit[v.index()] as usize;
                    if check {
                        refuse(now[at] == 0, Kind::DoubleConsume, || {
                            format!("v{}: consumed where it may be consumed already", v.0)
                        })?;
                    }
                    now[at] = 1;
                }
                modes::Mode::Null | modes::Mode::Plain => {}
                modes::Mode::Other => {
                    if check {
                        refuse(false, Kind::ForgedOwner, || {
                            format!("v{}: owns nothing, but is given up as an owner", v.0)
                        })?;
                    }
                }
            },
            Act::Live(v) => {
                if check && self.modes.owned(v) {
                    let at = self.consumed + self.modes.bit[v.index()] as usize;
                    refuse(now[at] == 0, Kind::UseAfterConsume, || {
                        format!("v{}: used where it may be consumed", v.0)
                    })?;
                }
            }
            Act::Define(v) => {
                if self.modes.owned(v) {
                    now[self.consumed + self.modes.bit[v.index()] as usize] = 0;
                }
            }
            Act::Escape(_) | Act::MutArg(_) | Act::ViewCall(_) => {}
        }
        self.stale_act(now, act, check)
    }
    pub(super) fn invalidate(&self, now: &mut [u8], loans: &[usize], seen: &mut Vec<usize>) {
        seen.clear();
        self.enqueue(now, loans, seen);
        let mut next = 0;
        while let Some(&q) = seen.get(next) {
            self.mark(now, q, |s| dropped(s, true), false);
            for &t in &self.shadow[q] {
                if self.may_bind(now, q, t) {
                    self.mark(now, t, |s| dropped(s, true), false);
                }
            }
            self.enqueue(now, &self.lent[q], seen);
            next += 1;
        }
    }
    fn enqueue(&self, now: &[u8], loans: &[usize], seen: &mut Vec<usize>) {
        for &k in loans {
            if now[self.base + k] != 0 {
                for &d in &self.borrows[k] {
                    if !seen.contains(&d) {
                        seen.push(d);
                    }
                }
            }
        }
    }
    pub(super) fn drop(&self, now: &mut [u8], q: usize, strong: bool, seen: &mut Vec<usize>) {
        self.mark(now, q, |s| dropped(s, true), strong);
        self.invalidate(now, &self.lent[q], seen);
    }
    fn end(&self, now: &mut [u8], q: usize) {
        for &k in &self.held[q] {
            if self.borrows[k].len() == 1 {
                now[self.base + k] = 0;
            }
        }
    }
    fn mark(&self, now: &mut [u8], q: usize, f: impl Fn(u8) -> u8, strong: bool) {
        for &p in &self.pairs[q] {
            now[p] = if strong {
                f(now[p])
            } else {
                now[p] | f(now[p])
            };
        }
    }
}

pub(super) fn prepare<'a>(
    m: &Module,
    sig: &Signature,
    b: &'a Body,
    ats: &[super::places::Walked],
    layouts: &mut Layouts<'_, '_>,
    scratch: &Debit<'_>,
) -> Result<Option<(Own<'a>, usize)>, Error> {
    scratch.check()?;
    let entry = b
        .blocks
        .first()
        .and_then(|k| k.params.get(&b.pools.values))
        .unwrap_or_default();
    let has_dest = sig.dest.is_some();
    let skip = usize::from(has_dest);
    let mut views = Vec::new();
    scratch.reserve(&mut views, entry.len())?;
    views.resize(entry.len(), false);
    for (k, p) in sig.params.iter().enumerate() {
        if let (
            Param::Address {
                loan: Loan::View, ..
            },
            Some(v),
        ) = (p, views.get_mut(k + skip))
        {
            *v = true;
        }
    }
    check_moves(b, layouts)?;
    let modes = modes::modes(m, sig, b, ats, layouts, scratch)?;
    let mut projected = Vec::new();
    for inst in &b.insts {
        if let Inst::Call { call } = *inst {
            let site = &b.calls[call.index()];
            let signature = &m.signatures[site.signature.index()];
            if signature.dest.is_none() && signature.result_anchors().next().is_some() {
                scratch.reserve(&mut projected, 1)?;
                projected.push(site.results.get(&b.pools.values).unwrap()[0]);
            }
        }
    }
    scratch.reserve(&mut views, projected.len())?;
    views.resize(entry.len() + projected.len(), true);
    let (n, j, joins) = names(m, b, entry, &projected, layouts, scratch)?;
    modes::keeps(m, sig, b, &n, &modes, entry.len(), scratch)?;
    let stale = stale::wanted(m, sig, b, &views, &modes, ats);
    let l = if b.calls.is_empty() && !stale && !fills_rows(b) {
        None
    } else {
        Some(loans(m, b, ats, layouts, scratch)?)
    };
    for i in &b.insts {
        if let (Inst::Call { call }, Some(l)) = (i, &l) {
            check_call(m, b, &b.calls[call.index()], l, scratch)?;
        }
    }
    let mut routed = Vec::new();
    scratch.reserve(&mut routed, b.addresses.len())?;
    for a in 0..b.addresses.len() {
        routed.push(!j.addrs[a].is_empty() || !j.derefs[a].is_empty());
    }
    let (mut tracked, any_view_drop) = drops::tracked(b, &n, &j, &views, layouts, scratch)?;
    let dropping = !tracked.is_empty();
    let borrows = drops::borrows(m, b, &n, &j, &mut tracked, scratch)?;
    let roots = b.slots.len() + views.len();
    let expand = |tp: &Pl| -> Vec<Pl> {
        n.vals[joins[tp.root - roots]]
            .iter()
            .map(|src| {
                let mut x = src.clone();
                if !x.cut {
                    x.steps.extend(tp.steps.iter().copied());
                }
                x
            })
            .collect()
    };
    let address_joins = (0..b.addresses.len())
        .filter(|&a| routed[a])
        .flat_map(|a| j.addrs[a].iter().chain(&j.derefs[a]));
    let packet_joins = b
        .insts
        .iter()
        .filter_map(|inst| match inst {
            Inst::Simd {
                op: SimdOp::From | SimdOp::Lanes,
                first,
                ..
            } => Some(&j.vals[first.index()]),
            _ => None,
        })
        .flatten();
    for r in address_joins.chain(packet_joins) {
        scratch.check()?;
        let r = Pl {
            cut: false,
            ..r.clone()
        };
        let under = |x: &Pl| tracked.iter().any(|t| t.root < roots && overlap(x, t));
        if !tracked.contains(&r) && expand(&r).iter().any(under) {
            scratch.reserve(&mut tracked, 1)?;
            tracked.push(r);
        }
    }
    loop {
        scratch.check()?;
        let mut grew = false;
        for e in &b.edges {
            for (a, p) in ptr_args(b, e) {
                let Some(k) = joins.iter().position(|&x| x == p.index()) else {
                    continue;
                };
                if j.vals[a.index()].is_empty() {
                    continue;
                }
                for src in &j.vals[a.index()] {
                    for t in 0..tracked.len() {
                        if tracked[t].root != roots + k {
                            continue;
                        }
                        let mut from = Pl {
                            root: src.root,
                            steps: src.steps.clone(),
                            cut: false,
                        };
                        if !src.cut {
                            for &step in &tracked[t].steps {
                                if from.steps.len() >= DEEP {
                                    break;
                                }
                                from.steps.push(step);
                            }
                        }
                        if !tracked.contains(&from) {
                            scratch.reserve(&mut tracked, 1)?;
                            scratch.allocation::<(u8, u32, u32)>(from.steps.len())?;
                            tracked.push(from);
                            grew = true;
                        }
                    }
                }
            }
        }
        if !grew {
            break;
        }
    }
    let has_slot_return = b.terminators.iter().any(|t| {
        matches!(t, Terminator::Return(r) if r.get(&b.pools.values).unwrap_or_default().iter().any(|v| {
            n.vals[v.index()].iter().any(|p| p.root < b.slots.len())
        }))
    });
    if !dropping
        && !any_view_drop
        && borrows.is_empty()
        && !has_slot_return
        && modes.owned == 0
        && !modes.gives_up
        && !stale
    {
        return Ok(None);
    }
    let mut hits: Vec<Vec<usize>> = Vec::new();
    scratch.reserve(&mut hits, b.addresses.len())?;
    let mut deref_hits: Vec<Vec<usize>> = Vec::new();
    scratch.reserve(&mut deref_hits, b.addresses.len())?;
    for a in 0..b.addresses.len() {
        scratch.check()?;
        let ps = if routed[a] { &j.addrs[a] } else { &n.addrs[a] };
        let mut h: Vec<usize> = (0..tracked.len())
            .filter(|&q| ps.iter().any(|p| overlap(p, &tracked[q])))
            .collect();
        h.dedup();
        scratch.allocation::<usize>(h.len())?;
        hits.push(h);
        let dps = if routed[a] {
            &j.derefs[a]
        } else {
            &n.derefs[a]
        };
        let mut dh: Vec<usize> = (0..tracked.len())
            .filter(|&q| dps.iter().any(|p| overlap(p, &tracked[q])))
            .collect();
        dh.dedup();
        scratch.allocation::<usize>(dh.len())?;
        deref_hits.push(dh);
    }
    let mut shadow: Vec<Vec<usize>> = Vec::new();
    scratch.reserve(&mut shadow, tracked.len())?;
    shadow.resize_with(tracked.len(), Vec::new);
    for (t, tp) in tracked
        .iter()
        .enumerate()
        .filter(|(_, tp)| tp.root >= roots)
    {
        for x in expand(tp) {
            for (q, tq) in tracked.iter().enumerate() {
                if overlap(&x, tq) && !shadow[q].contains(&t) {
                    scratch.reserve(&mut shadow[q], 1)?;
                    shadow[q].push(t);
                }
            }
        }
    }
    let local_owned = local_owned_slots(m, sig, b, &n, scratch)?;
    let cleans = cleaning(b, &n, &views, dropping, layouts, scratch)?;
    let mut lent: Vec<Vec<usize>> = Vec::new();
    scratch.reserve(&mut lent, tracked.len())?;
    lent.resize_with(tracked.len(), Vec::new);
    let mut held: Vec<Vec<usize>> = Vec::new();
    scratch.reserve(&mut held, tracked.len())?;
    held.resize_with(tracked.len(), Vec::new);
    let mut anchor_slots: Vec<Vec<usize>> = Vec::new();
    scratch.reserve(&mut anchor_slots, b.slots.len())?;
    anchor_slots.resize_with(b.slots.len(), Vec::new);
    let mut borrow_from_local = Vec::new();
    scratch.reserve(&mut borrow_from_local, borrows.len())?;
    let mut borrow_to_dest = Vec::new();
    scratch.reserve(&mut borrow_to_dest, borrows.len())?;
    let mut lends = std::collections::HashMap::new();
    let mut dests = Vec::new();
    scratch.reserve(&mut dests, borrows.len())?;
    let mut rewrites = Vec::new();
    scratch.reserve(&mut rewrites, b.addresses.len())?;
    rewrites.resize_with(b.addresses.len(), Vec::new);
    for (k, &(call, dest)) in borrows.iter().enumerate() {
        let mut to_ids = Vec::new();
        for d in n.places(dest).iter().chain(j.places(dest)) {
            if let Some(q) = tracked.iter().position(|t| t == d)
                && !to_ids.contains(&q)
            {
                scratch.reserve(&mut to_ids, 1)?;
                to_ids.push(q);
            }
        }
        let site = &b.calls[call];
        let sig = &m.signatures[site.signature.index()];
        let args = site.args.get(&b.pools.args).unwrap_or_default();
        let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
        let n_ref = &n;
        let from = || {
            sig.result_anchors().flat_map(move |k| {
                let idx = usize::from(sig.dest.is_some()) + (k as usize - skip);
                let Arg::Address(a) = args[idx] else {
                    unreachable!("checked view anchor")
                };
                n_ref.addrs[a.index()]
                    .iter()
                    .chain(&n_ref.derefs[a.index()])
            })
        };
        let mut from_local = false;
        for f in from().filter(|f| f.root < b.slots.len()) {
            from_local |= local_owned[f.root];
            if !anchor_slots[f.root].contains(&k) {
                scratch.reserve(&mut anchor_slots[f.root], 1)?;
                anchor_slots[f.root].push(k);
            }
        }
        borrow_from_local.push(from_local);
        borrow_to_dest.push(has_dest && n.places(dest).iter().any(|p| p.root == b.slots.len()));
        for (a, places) in n.addrs.iter().enumerate() {
            scratch.check()?;
            if places.iter().any(|p| from().any(|f| overlap(f, p))) {
                scratch.reserve(&mut rewrites[a], 1)?;
                rewrites[a].push(k);
            }
        }
        for (q, tq) in tracked.iter().enumerate() {
            scratch.check()?;
            if tq.root < roots && from().any(|f| overlap(f, tq)) {
                scratch.reserve(&mut lent[q], 1)?;
                lent[q].push(k);
            }
        }
        for &d in &to_ids {
            scratch.reserve(&mut held[d], 1)?;
            held[d].push(k);
        }
        scratch.allocation::<(usize, usize)>(2)?;
        lends.insert(call, k);
        dests.push(to_ids);
    }
    let mut escaped_flag = Vec::new();
    scratch.reserve(&mut escaped_flag, b.slots.len())?;
    escaped_flag.resize(b.slots.len(), false);
    for i in &b.insts {
        match *i {
            Inst::Store { value, .. } => {
                for p in &n.vals[value.index()] {
                    if p.root < b.slots.len() {
                        escaped_flag[p.root] = true;
                    }
                }
            }
            Inst::Call { call } => {
                let args = b.calls[call.index()]
                    .args
                    .get(&b.pools.args)
                    .unwrap_or_default();
                for arg in args {
                    if let Arg::Value(v) = *arg {
                        for p in &n.vals[v.index()] {
                            if p.root < b.slots.len() {
                                escaped_flag[p.root] = true;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let mut pairs = Vec::new();
    scratch.reserve(&mut pairs, tracked.len())?;
    for q in 0..tracked.len() {
        pairs.push(vec![q]);
    }
    let mut binds = Vec::new();
    scratch.reserve(&mut binds, shadow.len())?;
    binds.resize_with(shadow.len(), Vec::new);
    let mut own = Own {
        b,
        j,
        borrows: dests,
        borrow_from_local,
        borrow_to_dest,
        anchor_slots,
        rewrites,
        lends,
        lent,
        held,
        base: 0,
        stale_base: 0,
        dest_escaped: 0,
        routed,
        roots,
        has_dest,
        joins,
        binds,
        shadow,
        slots: b.slots.len(),
        views,
        cleans,
        derived: 0,
        hits,
        deref_hits,
        pairs,
        tracked,
        n,
        guards: Default::default(),
        flag_of: Default::default(),
        read_idx: Default::default(),
        reads_of_flag: Default::default(),
        consts: Default::default(),
        modes,
        consumed: 0,
        own_results: sig
            .results
            .iter()
            .map(|r| matches!(r, Result_::Own(_)))
            .collect(),
        stale: Default::default(),
    };
    let mut candidate_reads: std::collections::HashMap<usize, usize> = Default::default();
    for i in &b.insts {
        match *i {
            Inst::Read {
                result, address, ..
            } => {
                if let Some(f) = own.whole_flag(address)
                    && !escaped_flag[f]
                {
                    scratch.allocation::<(usize, usize)>(2)?;
                    candidate_reads.insert(result.index(), f);
                }
            }
            Inst::Const { result, bits } => {
                scratch.allocation::<(usize, u64)>(2)?;
                own.consts.insert(result.index(), bits);
            }
            _ => {}
        }
    }
    let mut flag_reads_count = 0usize;
    for t in &b.terminators {
        if let Terminator::Branch { condition, .. } = *t
            && let Some(&f) = candidate_reads.get(&condition.index())
        {
            if !own.read_idx.contains_key(&condition.index()) {
                scratch.allocation::<(usize, usize)>(2)?;
                let ri = flag_reads_count;
                flag_reads_count += 1;
                own.read_idx.insert(condition.index(), ri);
                own.flag_of.insert(condition.index(), f);
                let list = own.reads_of_flag.entry(f).or_default();
                scratch.reserve(list, 1)?;
                list.push(ri);
            }
        }
    }
    let mut width = own.tracked.len();
    let insts = |bi: usize| b.blocks[bi].insts.get(&b.insts).unwrap_or_default();
    for bi in 0..b.blocks.len() {
        scratch.check()?;
        let Terminator::Branch { condition, yes, .. } = b.terminators[bi] else {
            continue;
        };
        let Some(&f) = own.flag_of.get(&condition.index()) else {
            continue;
        };
        let mut at = b.edges[yes.index()].target.index();
        for _ in 0..4 {
            for i in insts(at) {
                let Inst::Drop { address, .. } = *i else {
                    continue;
                };
                let mut reach = own.hits[address.index()].clone();
                if own.routed[address.index()] {
                    for r in &own.n.addrs[address.index()] {
                        if let Some(q) = own.tracked.iter().position(|t| t == r)
                            && !reach.contains(&q)
                        {
                            reach.push(q);
                        }
                    }
                }
                scratch.allocation::<usize>(reach.len())?;
                for &q in &reach {
                    let paired = own
                        .guards
                        .get(&f)
                        .is_some_and(|g| g.iter().any(|p| own.pairs[q].contains(p)));
                    if !paired {
                        scratch.reserve(&mut own.pairs[q], 1)?;
                        own.pairs[q].push(width);
                        let g = own.guards.entry(f).or_default();
                        scratch.reserve(g, 1)?;
                        g.push(width);
                        width += 1;
                    }
                }
            }
            match b.terminators[at] {
                Terminator::Jump(e) => at = b.edges[e.index()].target.index(),
                _ => break,
            }
        }
    }
    for q in 0..own.tracked.len() {
        scratch.check()?;
        for t in own.shadow[q].clone() {
            for p in own.pairs[q].clone() {
                if let Some(g) = own.guards.values_mut().find(|g| g.contains(&p)) {
                    scratch.reserve(g, 1)?;
                    g.push(width);
                }
                scratch.reserve(&mut own.binds[q], 1)?;
                own.binds[q].push((t, p, width));
                width += 1;
            }
        }
    }
    own.base = width;
    width += own.borrows.len();
    own.stale_base = width;
    width += flag_reads_count;
    own.dest_escaped = width;
    width += usize::from(has_dest);
    own.derived = width;
    width += own.tracked.len();
    own.consumed = width;
    width += own.modes.owned;
    if let Some(l) = l.filter(|_| stale) {
        own.stale = stale::Stale::new(m, sig, &own, &l, ats, scratch)?;
        own.stale.at = width;
        width += own.stale.width;
    }
    Ok(Some((own, width)))
}
