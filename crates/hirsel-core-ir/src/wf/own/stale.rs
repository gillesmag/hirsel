mod act;
mod capture_words;
mod carried;
mod input_regions;
mod joins;
mod places;
mod plain;
mod projection;
mod region_tokens;

use super::modes::Modes;
use super::*;
use carried::view_install;
use places::*;
use std::collections::HashMap;

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Id {
    Val(u32),
    Hold(u32),
    Armed(u32),
    HoldVia(u32, u32),
    ArmedVia(u32, u32),
    ReachVia(u32, u32),
    Walk(u32),
    Through(u32, u32),
    Node(u32),
}

struct At<I> {
    full: Vec<I>,
    write: Option<usize>,
    clear: Vec<I>,
    case_holds: Vec<(u32, I)>,
    hold: Vec<(I, I)>,
    walk: Vec<I>,
    through: Vec<(I, I)>,
    payload: Option<Vec<I>>,
    shared: bool,
    view_carrier: bool,
    through_shared: Vec<I>,
    contains_shared: Vec<I>,
    mutates_shared: Vec<I>,
}

type Move = (u32, u32, u32, u8);

#[derive(Default)]
pub(in crate::wf) struct Stale {
    pub(in crate::wf) at: usize,
    pub(in crate::wf) width: usize,
    nodes: usize,
    mut_buffers: Vec<usize>,
    initial_regions: Vec<u32>,
    invalid_bindings: HashMap<usize, Vec<u32>>,
    bit: Vec<u32>,
    node: Vec<u32>,
    fresh: Vec<bool>,
    addrs: HashMap<usize, At<u32>>,
    writes: Vec<WriteOver<u32>>,
    activations: HashMap<usize, Vec<carried::Activation<u32>>>,
    consumes: HashMap<usize, Vec<u32>>,
    deads: HashMap<usize, Vec<u32>>,
    begins: HashMap<usize, Vec<u32>>,
    escapes: HashMap<Arg, Vec<u32>>,
    view_calls: HashMap<Arg, Vec<u32>>,
    muts: HashMap<usize, Vec<u32>>,
    edges: HashMap<usize, (Vec<u32>, Vec<Move>)>,
    on_kill: HashMap<u32, Vec<(u32, u32)>>,
    on_arm: HashMap<u32, Vec<(u32, u32, u32, u32)>>,
    defs: HashMap<usize, Vec<(u32, u32)>>,
    exits: Vec<(u32, u32, bool, bool)>,
}

pub(in crate::wf) use wanted::wanted;
mod wanted;

fn counted(m: &Module, t: &Ty) -> bool {
    let Ty::Ptr(pt) = *t else { return false };
    matches!(
        m.pointees.get(pt.index()),
        Some(Pointee::Node(
            hirsel_core_layout::FieldTy::Rc(_)
                | hirsel_core_layout::FieldTy::Arc(_)
                | hirsel_core_layout::FieldTy::Shared(_)
        ))
    )
}

fn push<I: PartialEq>(to: &mut Vec<I>, i: I) {
    if !to.contains(&i) {
        to.push(i);
    }
}

impl Stale {
    pub(in crate::wf) fn new(
        m: &Module,
        sig: &Signature,
        own: &Own<'_>,
        l: &Names,
        ats: &[crate::wf::places::Walked],
        scratch: &Debit<'_>,
    ) -> Result<Stale, Error> {
        let b = own.b;
        let slots = own.slots;
        let nv = b.values.len();
        let na = b.addresses.len();
        let modes = &own.modes;
        let entry = b
            .blocks
            .first()
            .and_then(|k| k.params.get(&b.pools.values))
            .unwrap_or_default();
        let counted = |v: usize| counted(m, &b.values[v]);
        let lent = |v: usize| {
            matches!(b.values[v], Ty::Ptr(_))
                && matches!(modes.mode[v], modes::Mode::Plain | modes::Mode::Other)
        };
        let mut ctx = Sources {
            l,
            slots,
            read_of: Vec::new(),
            stores: Vec::new(),
            projected: Vec::new(),
            snapshots: Vec::new(),
            requirements: Vec::new(),
            shared_places: Vec::new(),
            lends: Vec::new(),
        };
        scratch.reserve(&mut ctx.read_of, nv)?;
        ctx.read_of.resize(nv, NONE);
        let mut borrow = Vec::new();
        scratch.reserve(&mut borrow, nv)?;
        borrow.resize(nv, false);
        for k in b.blocks.iter().skip(1) {
            for p in k.params.get(&b.pools.values).unwrap_or_default() {
                borrow[p.index()] = lent(p.index());
            }
        }
        let (mut dropped, mut written, mut used) = (Vec::new(), Vec::new(), Vec::new());
        for x in [&mut dropped, &mut written, &mut used] {
            scratch.reserve(x, na)?;
            x.resize(na, false);
        }
        let mut consumed = Vec::new();
        let mut in_region: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut copies: Vec<(usize, usize, usize, bool)> = Vec::new();
        let mut carried: Vec<bool> = Vec::new();
        let initial = input_regions::initial(m, sig, own, entry, &mut ctx, &mut carried, scratch)?;
        let mut sites: Vec<Arg> = Vec::new();
        let mut muts: Vec<usize> = Vec::new();
        let mut unwraps: HashMap<usize, usize> = HashMap::new();
        let mut acts = Vec::new();
        let mut activations = Vec::new();
        let mut share_sites = Vec::new();
        let mut lend_sites = Vec::new();
        let mut holder_lends = Vec::new();
        let mut view_call_sites: Vec<Arg> = Vec::new();
        for (index, i) in b.insts.iter().enumerate() {
            scratch.check()?;
            own.acts(m, i, &mut acts);
            for act in &acts {
                match *act {
                    Act::Drop(a) => dropped[a.index()] = true,
                    Act::Refill(a)
                    | Act::Write(a)
                    | Act::Mutate(a)
                    | Act::Retag(a, _)
                    | Act::ResultWrite(a)
                    | Act::Invalidate(a) => written[a.index()] = true,
                    Act::Use(a) => used[a.index()] = true,
                    Act::Consume(v) if modes.owned(v) => {
                        scratch.reserve(&mut consumed, 1)?;
                        consumed.push(v.index());
                    }
                    Act::ViewCall(arg) => {
                        if !view_call_sites.contains(&arg) {
                            scratch.reserve(&mut view_call_sites, 1)?;
                            view_call_sites.push(arg);
                        }
                    }
                    _ => {}
                }
            }
            let mut store = |to: AddressId, value: ValueId, follows: bool| -> Result<(), Error> {
                scratch.reserve(&mut ctx.stores, 1)?;
                scratch.reserve(&mut carried, 1)?;
                carried::activate(
                    &mut activations,
                    index,
                    ctx.stores.len(),
                    None,
                    false,
                    scratch,
                )?;
                ctx.stores.push((to.index(), value.index()));
                carried.push(follows);
                Ok(())
            };
            match *i {
                Inst::Pointer { result, .. } if lent(result.index()) => {
                    borrow[result.index()] = true;
                }
                Inst::Read {
                    result,
                    address,
                    mode: ReadMode::Bits,
                } if lent(result.index()) => {
                    borrow[result.index()] = true;
                    let r = result.index();
                    if l.vals[r].iter().any(|p| p.root == slots + r) {
                        ctx.read_of[r] = address.0;
                    }
                }
                Inst::Store { address, value } => {
                    let owner = carried::stored_owner(modes, b, address, value);
                    if (lent(value.index()) || owner) && !l.vals[value.index()].is_empty() {
                        store(address, value, owner)?;
                    }
                    if counted(value.index()) {
                        scratch.reserve(&mut sites, 1)?;
                        sites.push(Arg::Value(value));
                    }
                }
                Inst::Carrier {
                    to,
                    kind: CarrierKind::Block { block, .. },
                } => {
                    if let Some(&region) = modes.region_installs.get(&(to, block)) {
                        store(to, region, true)?;
                    } else if view_install(modes, to, block) && !l.vals[block.index()].is_empty() {
                        store(to, block, true)?;
                    }
                }
                Inst::Alloc {
                    result,
                    place: AllocPlace::Region(r),
                    ..
                } => {
                    scratch.allocation::<usize>(1)?;
                    in_region.entry(r.index()).or_default().push(result.index());
                }
                Inst::Share { node, .. } => {
                    scratch.reserve(&mut sites, 1)?;
                    sites.push(Arg::Value(node));
                }
                Inst::TryUnwrap { result, node, .. } => {
                    scratch.allocation::<(usize, usize)>(1)?;
                    unwraps.insert(result.index(), node.index());
                }
                Inst::Call { call } => {
                    let site = &b.calls[call.index()];
                    let sig = &m.signatures[site.signature.index()];
                    let dest = usize::from(sig.dest.is_some());
                    let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
                    let args = site.args.get(&b.pools.args).unwrap_or_default();
                    carried::call(
                        m,
                        sig,
                        args,
                        skip,
                        index,
                        &mut ctx,
                        &mut carried,
                        &mut copies,
                        &mut activations,
                        scratch,
                    )?;
                    scratch.reserve(&mut sites, args.len())?;
                    for (k, &arg) in args.iter().enumerate() {
                        sites.push(arg);
                        let param = k.checked_sub(dest).and_then(|k| sig.params.get(k + skip));
                        if let (
                            Arg::Value(v),
                            Some(Param::Borrow {
                                loan: Loan::Mut, ..
                            }),
                        ) = (arg, param)
                        {
                            scratch.reserve(&mut muts, 1)?;
                            muts.push(v.index());
                        }
                    }
                }
                _ => {}
            }
            if let Some((to, from, lends)) = carried::copy_source(b, i) {
                if lends {
                    scratch.reserve(&mut ctx.lends, 1)?;
                    scratch.reserve(&mut lend_sites, 1)?;
                    scratch.reserve(&mut holder_lends, 1)?;
                    holder_lends.push(modes.buffers.get(from.index()) == Some(&true));
                    for path in projection::carriers(m, &ats[to.index()].at, false, scratch)? {
                        let target =
                            projection::part(l, &mut ctx.projected, to.index(), &path, scratch)?;
                        let source =
                            projection::part(l, &mut ctx.projected, from.index(), &path, scratch)?;
                        scratch.reserve(&mut ctx.shared_places, 1)?;
                        scratch.reserve(&mut share_sites, 1)?;
                        ctx.shared_places.push((target, source));
                        share_sites.push(index);
                    }
                    lend_sites.push(index);
                    ctx.lends.push((to.index(), from.index()));
                }
                scratch.reserve(&mut copies, 1)?;
                copies.push((index, to.index(), from.index(), false));
            }
        }
        let first_share = carried::copies(
            m,
            b,
            l,
            &mut ctx,
            &copies,
            &mut carried,
            &mut holder_lends,
            lend_sites,
            share_sites,
            &mut activations,
            scratch,
        )?;
        let shared_places =
            crate::wf::permission::shared_places(m, b, ats, modes, entry, &own.views, scratch)?;
        let mut vals: ByRoot<Id> = ByRoot::new();
        let read_only = capture_words::read_only(m, b, ats, modes, l, scratch)?;
        let shared = capture_words::shared_pointers(
            m,
            b,
            ats,
            modes,
            l,
            &shared_places,
            &read_only,
            scratch,
        )?;
        let mut out = Vec::new();
        for v in 0..nv {
            if !matches!(b.values[v], Ty::Ptr(_)) {
                continue;
            }
            scratch.check()?;
            out.clear();
            for o in &l.vals[v] {
                ctx.resolve(o, 3, &mut out);
            }
            if borrow[v] {
                for o in out.drain(..) {
                    vals.push(o, Id::Val(v as u32), scratch)?;
                }
            }
        }
        let regions = region_tokens::Origins::new(m, own, l, &ctx, sig, scratch)?;
        let invalid = input_regions::invalid(&ctx, &regions, scratch)?;
        let (holds, held) = carried::holds(&ctx, &regions, scratch)?;
        let mut joins = joins::JoinHolds::new(b, modes, &borrow, &holds, scratch)?;
        let mut targets: ByRoot<u32> = ByRoot::new();
        for (e, ts) in holds.iter().enumerate() {
            for t in ts.iter() {
                targets.push(t.clone(), e as u32, scratch)?;
            }
        }
        let mut based: HashMap<usize, Vec<usize>> = HashMap::new();
        for (a, base) in modes.base.iter().enumerate() {
            if let Some(v) = base.filter(|v| borrow[v.index()]) {
                scratch.allocation::<usize>(1)?;
                based.entry(v.index()).or_default().push(a);
            }
        }
        let params: Vec<usize> = entry.iter().map(|v| slots + v.index()).collect();
        let named = |p: &Pl| {
            (p.root < slots || params.contains(&p.root))
                && !p.steps.iter().any(|&(k, ..)| matches!(k, 6 | 7))
        };
        let mut at: HashMap<usize, At<Id>> = HashMap::new();
        let mut writes: Vec<WriteOver<Id>> = Vec::new();
        let mut write_by_place: HashMap<(&[Pl], Option<Id>), usize> = HashMap::new();
        let mut wplaces: Vec<Pl> = Vec::new();
        let mut windex: HashMap<Pl, u32> = HashMap::new();
        let mut through_of: Vec<Vec<u32>> = Vec::new();
        for a in 0..na {
            scratch.check()?;
            if !(dropped[a] || written[a] || used[a]) {
                continue;
            }
            let mut x = At::<Id>::default();
            let walk = modes.base[a].map(|v| Id::Val(v.0));
            let places = &l.addrs[a][..];
            let mut write = None;
            if written[a] {
                let i = *write_by_place.entry((places, walk)).or_insert(writes.len());
                if i == writes.len() {
                    scratch.reserve(&mut writes, 1)?;
                    writes.push(WriteOver::default());
                    write = writes.last_mut();
                }
                x.write = Some(i);
            }
            let checks_place = dropped[a] || write.is_some();
            for p in places {
                let mut walkers = Vec::new();
                for (o, id) in vals.at(p.root).filter(|_| checks_place) {
                    let other = walk != Some(*id);
                    if dropped[a] && freed(o, p) {
                        if other {
                            push(&mut x.full, *id);
                        }
                    } else if dropped[a] && !p.cut && !named(p) && overlap(o, p) {
                        push(&mut walkers, *id);
                    }
                    if let Some(write) = write.as_deref_mut()
                        && other
                        && under(o, p)
                    {
                        write.record(o, p, *id, places.len() == 1);
                    }
                }
                for (o, (e, lend)) in held.at(p.root).filter(|_| checks_place) {
                    let hit = if *lend { overlap(o, p) } else { freed(o, p) };
                    if dropped[a] && hit {
                        push(&mut x.full, Id::Hold(*e));
                    }
                    if let Some(write) = write.as_deref_mut()
                        && !lend
                        && under(o, p)
                    {
                        write.record(o, p, Id::Hold(*e), places.len() == 1);
                    }
                }
                for (t, e) in targets.at(p.root) {
                    if used[a] && overlap(p, t) {
                        let pair = joins.check_target(l, modes.base[a], *e, &holds, scratch)?;
                        push(&mut x.hold, pair);
                    }
                    if (written[a] || dropped[a]) && behind(p, t) {
                        let pair = joins.check_target(l, modes.base[a], *e, &holds, scratch)?;
                        push(&mut x.through, pair);
                    }
                }
                if walkers.is_empty() {
                    continue;
                }
                let i = match windex.get(p) {
                    Some(&i) => i,
                    None => {
                        let i = wplaces.len() as u32;
                        scratch.allocation::<Pl>(1)?;
                        wplaces.push(p.clone());
                        windex.insert(p.clone(), i);
                        through_of.push(Vec::new());
                        i
                    }
                };
                push(&mut x.full, Id::Walk(i));
                for id in walkers {
                    let Id::Val(v) = id else { continue };
                    let through = Id::Through(v, i);
                    push(&mut x.full, through);
                    scratch.allocation::<u32>(1)?;
                    push(&mut through_of[i as usize], v);
                    for &w in based.get(&(v as usize)).into_iter().flatten() {
                        if (used[w] || dropped[w])
                            && l.addrs[w]
                                .iter()
                                .any(|q| q.root == p.root && overlap(q, p) && !freed(p, q))
                        {
                            let y = at.entry(w).or_default();
                            push(&mut y.walk, through);
                        }
                    }
                }
            }
            if written[a] || dropped[a] {
                x.view_carrier = shared_places[a] == crate::wf::permission::Permission::ViewCarrier;
                x.shared = shared_places[a] == crate::wf::permission::Permission::Frozen
                    || (!ats[a].access.barrier
                        && modes.base[a].is_some_and(|v| shared.get(v.index()) == Some(&true)));
                x.shared_writes(
                    m,
                    b.addresses[a].ty,
                    &ats[a],
                    places,
                    &targets,
                    first_share,
                    scratch,
                )?;
            }
            let y = at.entry(a).or_default();
            y.full = x.full;
            y.write = x.write;
            y.hold = x.hold;
            y.through = x.through;
            y.shared = x.shared;
            y.view_carrier = x.view_carrier;
            y.through_shared = x.through_shared;
            y.contains_shared = x.contains_shared;
            y.mutates_shared = x.mutates_shared;
        }
        joins.close(b, l, &holds, scratch)?;
        let ended = |i: u32| {
            std::iter::once(Id::Walk(i)).chain(
                through_of[i as usize]
                    .iter()
                    .map(move |&v| Id::Through(v, i)),
            )
        };
        let mut begins: HashMap<usize, Vec<Id>> = HashMap::new();
        for (i, p) in wplaces.iter().enumerate() {
            if p.root < slots {
                let ends = begins.entry(p.root).or_default();
                for id in ended(i as u32) {
                    scratch.allocation::<Id>(1)?;
                    push(ends, id);
                }
            }
        }
        for (e, ts) in holds.iter().enumerate() {
            if let Some(t) = ts.first()
                && t.root < slots
                && ts.iter().all(|u| u.root == t.root)
            {
                joins.extend_clears(e as u32, begins.entry(t.root).or_default(), scratch)?;
            }
        }
        for a in (0..na).filter(|&a| written[a]) {
            let [w] = &l.addrs[a][..] else { continue };
            let mut clear = Vec::new();
            for (i, p) in wplaces.iter().enumerate() {
                if covers(m, b, w, p) {
                    clear.extend(ended(i as u32));
                }
            }
            for (e, ts) in holds.iter().enumerate() {
                if !ts.is_empty() && ts.iter().all(|t| covers(m, b, w, t)) {
                    if let Some(case) = carried::payload_case(w, ts) {
                        joins.extend_case_holds(
                            e as u32,
                            case,
                            &mut at.entry(a).or_default().case_holds,
                            scratch,
                        )?;
                    }
                    joins.extend_clears(e as u32, &mut clear, scratch)?;
                }
            }
            if !clear.is_empty() {
                scratch.allocation::<Id>(clear.len())?;
                let y = at.entry(a).or_default();
                for id in clear {
                    push(&mut y.clear, id);
                }
            }
        }
        let kills = |places: &mut dyn Iterator<Item = &Pl>| {
            let mut ids = Vec::new();
            for p in places {
                for (o, id) in vals.at(p.root) {
                    if inside(o, p) {
                        push(&mut ids, *id);
                    }
                }
                for (o, (e, lend)) in held.at(p.root) {
                    if if *lend { overlap(o, p) } else { inside(o, p) } {
                        push(&mut ids, Id::Hold(*e));
                    }
                }
            }
            ids
        };
        let mut consumes: HashMap<usize, Vec<Id>> = HashMap::new();
        for &v in &consumed {
            scratch.check()?;
            let blocks = in_region.get(&v).into_iter().flatten();
            let ids = kills(&mut l.vals[v].iter().chain(blocks.flat_map(|&k| &l.vals[k])));
            scratch.allocation::<Id>(ids.len() + 1)?;
            consumes.insert(v, ids);
        }
        let mut deads: HashMap<usize, Vec<Id>> = HashMap::new();
        for i in &b.insts {
            if let Inst::StorageDead { slot } = *i {
                let whole = Pl {
                    root: slot.index(),
                    steps: vec![],
                    cut: false,
                };
                let ids = kills(&mut std::iter::once(&whole));
                scratch.allocation::<Id>(ids.len())?;
                deads.insert(slot.index(), ids);
            }
        }
        let view_calls = view_call_kills(b, l, slots, &view_call_sites, &vals, &held, scratch)?;
        let mut nodes: ByRoot<u32> = ByRoot::new();
        for v in (0..nv).filter(|&v| counted(v)) {
            for o in &l.vals[v] {
                nodes.push(o.clone(), v as u32, scratch)?;
            }
        }
        let payload = |places: &[Pl]| -> Option<Vec<Id>> {
            let mut found = None;
            for p in places {
                for i in 0..p.steps.len() {
                    let opens = p.steps[i] == (0, 1, 0)
                        && match i.checked_sub(1) {
                            Some(d) => matches!(p.steps[d], (6 | 7, n, _) if n != 0),
                            None => p.root >= slots && counted(p.root - slots),
                        };
                    if !opens {
                        continue;
                    }
                    let ids: &mut Vec<Id> = found.get_or_insert_with(Vec::new);
                    let before = &p.steps[..i];
                    for (o, h) in nodes.at(p.root) {
                        if o.steps == before || (o.cut && before.starts_with(&o.steps)) {
                            push(ids, Id::Node(*h));
                        }
                    }
                }
            }
            found
        };
        let mut mut_nodes: HashMap<usize, Vec<Id>> = HashMap::new();
        for (&a, x) in at.iter_mut() {
            if written[a] || dropped[a] {
                x.payload = payload(&l.addrs[a]);
            }
        }
        for &v in &muts {
            if let Some(ids) = payload(&l.vals[v]) {
                scratch.allocation::<Id>(ids.len() + 1)?;
                mut_nodes.insert(v, ids);
            }
        }
        let any_payload = !mut_nodes.is_empty() || at.values().any(|x| x.payload.is_some());
        let mut escapes: HashMap<Arg, Vec<Id>> = HashMap::new();
        if any_payload {
            for &arg in &sites {
                scratch.check()?;
                let (places, node) = match arg {
                    Arg::Value(v) if matches!(b.values[v.index()], Ty::Ptr(_)) => {
                        (&l.vals[v.index()], counted(v.index()))
                    }
                    Arg::Value(_) => continue,
                    Arg::Address(a) => (&l.addrs[a.index()], false),
                };
                let mut ids = Vec::new();
                for (o, h) in &nodes.all {
                    let meets = places.iter().any(|p| {
                        if node {
                            overlap(o, p)
                        } else {
                            o.root == p.root && o.steps.starts_with(&p.steps)
                        }
                    });
                    if meets {
                        push(&mut ids, Id::Node(*h));
                    }
                }
                if !ids.is_empty() {
                    scratch.allocation::<Id>(ids.len() + 1)?;
                    escapes.insert(arg, ids);
                }
            }
            for &v in &consumed {
                if counted(v) {
                    consumes.entry(v).or_default().push(Id::Node(v as u32));
                }
            }
        }
        let mut set: std::collections::HashSet<Id> = Default::default();
        let mut checked: std::collections::HashSet<Id> = Default::default();
        for x in &writes {
            set.extend(x.deep.iter().chain(x.cased.iter().map(|(_, id)| id)));
        }
        for x in at.values() {
            set.extend(&x.full);
            checked.extend(
                x.through_shared
                    .iter()
                    .chain(&x.contains_shared)
                    .chain(&x.mutates_shared),
            );
            checked.extend(
                (x.hold.iter().chain(&x.through))
                    .flat_map(|(h, a)| [h, a])
                    .chain(&x.walk),
            );
        }
        set.extend((0..initial).map(|k| Id::Armed(k as u32)));
        checked.extend(invalid.values().flatten());
        for a in &activations {
            set.insert(Id::Armed(a.target as u32));
            if let Some(src) = a.source {
                checked.insert(Id::Armed(src as u32));
            }
        }
        let exits = carried::exits(
            sig,
            own,
            entry,
            &ctx,
            &carried,
            &holder_lends,
            &regions,
            scratch,
        )?;
        checked.extend(exits.iter().flat_map(|(h, a, _, _)| [h, a]));
        let walked: Vec<Id> = checked
            .iter()
            .filter_map(|id| match *id {
                Id::Through(_, w) => Some(Id::Walk(w)),
                _ => None,
            })
            .collect();
        checked.extend(walked);
        set.extend(
            consumes
                .values()
                .chain(deads.values())
                .chain(view_calls.values())
                .flatten(),
        );
        joins.activate_bits(&mut set, &mut checked);
        let mut st = Stale::default();
        st.mut_buffers = carried::mut_holes(own, sig, &dropped, scratch)?;
        let mut bits: HashMap<Id, u32> = HashMap::new();
        let mut width = 0u32;
        scratch.reserve(&mut st.bit, nv)?;
        st.bit.resize(nv, NONE);
        for v in 0..nv {
            if set.contains(&Id::Val(v as u32)) {
                st.bit[v] = width;
                bits.insert(Id::Val(v as u32), width);
                width += 1;
            }
        }
        let mut spot: Vec<Id> = set
            .iter()
            .copied()
            .filter(|id| !matches!(id, Id::Val(_)) && checked.contains(id))
            .collect();
        spot.sort_by_key(|id| match *id {
            Id::Hold(e) => (0, e, 0),
            Id::Armed(e) => (0, e, 1),
            Id::HoldVia(v, e) => (1, e, v * 3),
            Id::ArmedVia(v, e) => (1, e, v * 3 + 1),
            Id::ReachVia(v, e) => (1, e, v * 3 + 2),
            Id::Walk(w) => (2, w, 0),
            Id::Through(v, w) => (3, w, v),
            Id::Val(v) | Id::Node(v) => (4, v, 0),
        });
        scratch.allocation::<(Id, u32)>(spot.len() + nv)?;
        for id in spot {
            bits.insert(id, width);
            width += 1;
        }
        st.nodes = width as usize;
        scratch.reserve(&mut st.node, nv)?;
        st.node.resize(nv, NONE);
        if any_payload {
            scratch.reserve(&mut st.fresh, nv)?;
            st.fresh.resize(nv, false);
            for v in (0..nv).filter(|&v| counted(v)) {
                st.node[v] = width;
                bits.insert(Id::Node(v as u32), width);
                width += 1;
            }
            for i in &b.insts {
                if let Inst::Alloc { result, .. } = *i {
                    st.fresh[result.index()] = true;
                }
            }
        }
        st.width = width as usize;
        let map = |ids: &[Id]| -> Vec<u32> {
            ids.iter().filter_map(|id| bits.get(id).copied()).collect()
        };
        st.initial_regions = (0..initial)
            .filter_map(|k| bits.get(&Id::Armed(k as u32)).copied())
            .collect();
        st.invalid_bindings = invalid.into_iter().map(|(i, ids)| (i, map(&ids))).collect();
        st.writes = writes
            .into_iter()
            .map(|x| WriteOver {
                deep: map(&x.deep),
                cased: x
                    .cased
                    .into_iter()
                    .filter_map(|(c, id)| Some((c, *bits.get(&id)?)))
                    .collect(),
            })
            .collect();
        for (a, x) in at {
            let y = At {
                full: map(&x.full),
                write: x
                    .write
                    .filter(|&i| !st.writes[i].deep.is_empty() || !st.writes[i].cased.is_empty()),
                clear: map(&x.clear),
                case_holds: x
                    .case_holds
                    .iter()
                    .filter_map(|&(c, id)| Some((c, *bits.get(&id)?)))
                    .collect(),
                hold: x
                    .hold
                    .iter()
                    .filter_map(|(h, a)| {
                        Some((*bits.get(h)?, bits.get(a).copied().unwrap_or(NONE)))
                    })
                    .collect(),
                walk: map(&x.walk),
                through: x
                    .through
                    .iter()
                    .filter_map(|(h, a)| {
                        Some((*bits.get(h)?, bits.get(a).copied().unwrap_or(NONE)))
                    })
                    .collect(),
                payload: x.payload.as_deref().map(map),
                shared: x.shared,
                view_carrier: x.view_carrier,
                through_shared: map(&x.through_shared),
                contains_shared: map(&x.contains_shared),
                mutates_shared: map(&x.mutates_shared),
            };
            let empty = y.full.is_empty()
                && y.write.is_none()
                && y.clear.is_empty()
                && y.case_holds.is_empty()
                && y.hold.is_empty()
                && y.walk.is_empty()
                && y.through.is_empty()
                && y.payload.is_none()
                && y.through_shared.is_empty()
                && y.contains_shared.is_empty()
                && !y.shared
                && !y.view_carrier;
            if !empty {
                scratch.allocation::<At<u32>>(1)?;
                st.addrs.insert(a, y);
            }
        }
        let keep = |from: HashMap<usize, Vec<Id>>| -> HashMap<usize, Vec<u32>> {
            from.into_iter()
                .map(|(k, ids)| (k, map(&ids)))
                .filter(|(_, ids)| !ids.is_empty())
                .collect()
        };
        st.exits = exits
            .iter()
            .filter_map(|&(h, a, dest, permits)| {
                let armed = bits.get(&a).copied().unwrap_or(NONE);
                let stale = bits.get(&h).copied().unwrap_or(NONE);
                (stale != NONE || !permits).then_some((stale, armed, dest, permits))
            })
            .collect();
        st.activations = carried::compact(activations, &bits, scratch)?;
        st.consumes = keep(consumes);
        st.deads = keep(deads);
        st.begins = keep(begins);
        st.muts = mut_nodes
            .into_iter()
            .map(|(k, ids)| (k, map(&ids)))
            .collect();
        st.escapes = escapes.into_iter().map(|(k, ids)| (k, map(&ids))).collect();
        st.view_calls = view_calls
            .into_iter()
            .map(|(k, ids)| (k, map(&ids)))
            .filter(|(_, ids)| !ids.is_empty())
            .collect();
        for (w, vs) in through_of.iter().enumerate() {
            let w = w as u32;
            let Some(&from) = bits.get(&Id::Walk(w)) else {
                continue;
            };
            for &v in vs {
                if let Some(&to) = bits.get(&Id::Through(v, w)) {
                    scratch.allocation::<(u32, u32)>(1)?;
                    st.defs.entry(v as usize).or_default().push((to, from));
                }
            }
        }
        wanted::record_edges(b, &through_of, &bits, &unwraps, &mut st, scratch)?;
        joins.finish(b, l, &holds, &bits, &mut st, scratch)?;
        Ok(st)
    }
}
