use super::*;
use super::{Refusal, RefusalKind as Kind, refuse};
use crate::decode::Debit;

mod origins;
mod rows;
use origins::origins;
pub(super) use origins::{check_call, reaches, traced};

pub(super) type Steps = Vec<(u8, u32, u32)>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Pl {
    pub(super) root: usize,
    pub(super) steps: Steps,
    pub(super) cut: bool,
}

pub(super) const DEEP: usize = 16;

pub(super) fn step(p: &mut Pl, s: &Step) -> bool {
    match *s {
        Step::Deref => return false,
        _ if p.cut => {}
        _ if p.steps.len() >= DEEP => p.cut = true,
        Step::Field(f) => p.steps.push((0, f, 0)),
        Step::CaseField { case, field } => p.steps.push((1, case, field)),
        Step::Seq(w) => p.steps.push((2, w as u32, 0)),
        Step::Index(_) | Step::Element(_) | Step::Byte(_) => p.cut = true,
    }
    true
}

#[derive(Clone, Copy, Default)]
pub(super) struct Span {
    bytes: Option<u64>,
    size: Option<u64>,
    ty: Option<u32>,
}

fn reach(p: &mut Pl, steps: &[Step], nodes: &[(u32, bool)], elements: bool) {
    let mut nodes = nodes.iter();
    for s in steps {
        match s {
            Step::Deref => {
                let (node, boxed) = nodes.next().copied().unwrap_or((0, false));
                enter_boxed(p, node, boxed);
            }
            Step::Index(_) | Step::Element(_) if elements && !p.cut && p.steps.len() < DEEP => {
                p.steps.push((10, 0, 0));
            }
            _ => {
                step(p, s);
            }
        }
    }
}

pub(super) fn enter(p: &mut Pl, node: u32) {
    enter_boxed(p, node, false);
}

pub(super) fn enter_boxed(p: &mut Pl, node: u32, boxed: bool) {
    if opened(p).is_some_and(|w| p.steps[w].0 == 3) {
        p.cut = false;
    }
    if !p.cut && p.steps.len() < DEEP {
        p.steps.push((6, node, u32::from(boxed)));
    } else {
        p.cut = true;
        if node != 0 && !p.steps.contains(&(7, node, 0)) {
            p.steps.push((7, node, 0));
        }
        if boxed && !p.steps.contains(&(7, 0, 1)) {
            p.steps.push((7, 0, 1));
        }
    }
}

fn opened(p: &Pl) -> Option<usize> {
    let after = p
        .steps
        .iter()
        .rposition(|&(k, ..)| k == 6)
        .map_or(0, |d| d + 1);
    let w = p.steps[after..]
        .iter()
        .rposition(|&(k, ..)| matches!(k, 3 | 4))?;
    p.cut.then_some(after + w)
}

enum Win {
    Whole,
    Deref(usize),
}

fn window(p: &mut Pl, steps: &[Step], span: Span) -> Option<Win> {
    let open = |p: &mut Pl, start: u64| -> Option<()> {
        let end = start.checked_add(span.size?.max(1))?;
        let w = (3, u32::try_from(start).ok()?, u32::try_from(end).ok()?);
        if p.steps.len() + 2 > DEEP {
            return None;
        }
        p.steps.push(w);
        p.steps.extend(span.ty.map(|t| (5, t, 0)));
        p.cut = true;
        Some(())
    };
    let Some(w) = opened(p) else {
        if !p.cut && !steps.is_empty() {
            let mut q = p.clone();
            open(&mut q, span.bytes?)?;
            *p = q;
            return Some(Win::Whole);
        }
        return None;
    };
    let (k, s, e) = p.steps[w];
    let bare = k == 3 && p.steps[w + 1..].iter().all(|&(k, ..)| k == 5);
    if let Some(c) = span.bytes {
        if steps.is_empty() && !bare {
            return Some(Win::Whole);
        }
        p.steps.truncate(w);
        if bare && let Some(start) = u64::from(s).checked_add(c) {
            open(p, start)?;
            return Some(Win::Whole);
        }
        return None;
    }
    let typed = p.steps.get(w + 1).is_some_and(|&(k, ..)| k == 5);
    let mut kind = k;
    for (at, st) in steps.iter().enumerate() {
        match *st {
            Step::Deref => return Some(Win::Deref(at)),
            Step::Byte(_) if kind != 0 => {
                p.steps.truncate(w);
                kind = 0;
            }
            _ if kind != 3 => {}
            Step::Field(f) if typed && p.steps.len() < DEEP => p.steps.push((0, f, 0)),
            Step::CaseField { case, field } if typed && p.steps.len() < DEEP => {
                p.steps.push((1, case, field))
            }
            Step::Seq(x) if typed && p.steps.len() < DEEP => p.steps.push((2, x as u32, 0)),
            _ => {
                p.steps.truncate(w);
                p.steps.push((4, s, e));
                kind = 4;
            }
        }
    }
    Some(Win::Whole)
}

pub(super) fn overlap(a: &Pl, b: &Pl) -> bool {
    let nodes = |p: &[(u8, u32, u32)]| {
        p.iter()
            .filter(|&&(k, n, _)| matches!(k, 6 | 7) && n != 0)
            .map(|&(_, n, _)| n)
            .collect::<Vec<_>>()
    };
    let shared = |p: &[(u8, u32, u32)], q: &[(u8, u32, u32)]| {
        let (m, n) = (nodes(p), nodes(q));
        m.iter().any(|t| n.contains(t))
    };
    if a.root != b.root {
        return shared(&a.steps, &b.steps);
    }
    let Some(d) = a.steps.iter().zip(&b.steps).position(|(x, y)| x != y) else {
        return true;
    };
    let ((k, s, e), (l, t, f)) = (a.steps[d], b.steps[d]);
    let parted = match (k, l) {
        (3 | 4, 3 | 4) => s >= f || t >= e,
        (0..=2, 0..=2) | (0..=2, 6) | (6, 0..=2) => true,
        (9, 9) => true,
        _ => false,
    };
    !parted || shared(&a.steps[d..], &b.steps[d..])
}

pub(super) fn covers(m: &Module, b: &Body, writer: &Pl, target: &Pl) -> bool {
    if writer.cut || writer.root != target.root {
        return false;
    }
    if target.steps.starts_with(&writer.steps) {
        return !target.steps[writer.steps.len()..]
            .iter()
            .any(|&(k, ..)| matches!(k, 6 | 7));
    }
    if !writer.steps.starts_with(&target.steps) || target.root >= b.slots.len() {
        return false;
    }
    let PlaceTy::Declared(mut ty) = b.slots[target.root] else {
        return false;
    };
    let descend = |ty: TypeId, &(kind, a, c): &(u8, u32, u32)| -> Option<TypeId> {
        let shape = m.types.get(ty.index())?;
        let field = match kind {
            0 => shape.fields(None)?.get(a as usize)?,
            1 => shape.fields(Some(a))?.get(c as usize)?,
            _ => return None,
        };
        match field.ty {
            hirsel_core_layout::FieldTy::Inline(next) => Some(TypeId(next.0)),
            _ => None,
        }
    };
    for step in &target.steps {
        let Some(next) = descend(ty, step) else {
            return false;
        };
        ty = next;
    }
    let rest = &writer.steps[target.steps.len()..];
    for (idx, step) in rest.iter().enumerate() {
        if *step != (0, 0, 0) {
            return false;
        }
        let Some(shape) = m.types.get(ty.index()) else {
            return false;
        };
        let hirsel_core_layout::Body::Record(fields) = &shape.body else {
            return false;
        };
        if shape.repr == hirsel_core_layout::Repr::Resource || fields.len() != 1 {
            return false;
        }
        if idx + 1 < rest.len() {
            let hirsel_core_layout::FieldTy::Inline(next) = fields[0].ty else {
                return false;
            };
            ty = TypeId(next.0);
        }
    }
    true
}

pub(super) struct Names {
    pub(super) addrs: Vec<Vec<Pl>>,
    pub(super) derefs: Vec<Vec<Pl>>,
    pub(super) vals: Vec<Vec<Pl>>,
    pub(super) origins: Vec<Vec<Pl>>,
    pub(super) fills: origins::Fills,
}

impl Names {
    pub(super) fn places(&self, argument: Arg) -> &[Pl] {
        match argument {
            Arg::Address(a) => &self.addrs[a.index()],
            Arg::Value(v) => &self.vals[v.index()],
        }
    }
}

fn spread(
    b: &Body,
    mut vals: Vec<Vec<Pl>>,
    slots: bool,
    edges: &[(usize, usize)],
    spans: &[Span],
    holders: Option<&Holders>,
    scratch: &Debit<'_>,
) -> Result<Names, Error> {
    let mut addrs: Vec<Vec<Pl>> = Vec::new();
    scratch.reserve(&mut addrs, b.addresses.len())?;
    addrs.resize_with(b.addresses.len(), Vec::new);
    let mut derefs: Vec<Vec<Pl>> = Vec::new();
    scratch.reserve(&mut derefs, b.addresses.len())?;
    derefs.resize_with(b.addresses.len(), Vec::new);
    let mut pointers: Vec<(usize, usize)> = Vec::new();
    for i in &b.insts {
        if let Inst::Pointer { result, address } = *i {
            scratch.reserve(&mut pointers, 1)?;
            pointers.push((result.index(), address.index()));
        }
    }
    let union = |to: &mut Vec<Pl>, from: &[Pl]| -> Result<bool, Error> {
        let mut grew = false;
        for p in from {
            if !to.contains(p) {
                scratch.reserve(to, 1)?;
                scratch.allocation::<(u8, u32, u32)>(p.steps.len())?;
                to.push(p.clone());
                grew = true;
            }
        }
        Ok(grew)
    };
    loop {
        scratch.check()?;
        let mut grew = false;
        for (i, info) in b.addresses.iter().enumerate() {
            scratch.check()?;
            let base = match info.base {
                AddressBase::Slot(s) if slots => vec![Pl {
                    root: s.index(),
                    steps: vec![],
                    cut: false,
                }],
                AddressBase::Slot(_) => vec![],
                AddressBase::Address(x) => addrs[x.index()].clone(),
                AddressBase::Value(v) => vals[v.index()].clone(),
            };
            let steps = info.steps.get(&b.pools.steps).unwrap_or_default();
            let mut out = vec![];
            let mut read = vec![];
            for mut p in base {
                let win = window(&mut p, steps, spans.get(i).copied().unwrap_or_default());
                if let Some(h) = holders {
                    let nodes = &h.derefs[i][..];
                    match win {
                        Some(Win::Whole) => {}
                        Some(Win::Deref(at)) => {
                            let d = steps[..at].iter().filter(|s| **s == Step::Deref).count();
                            let (node, boxed) = nodes.get(d).copied().unwrap_or((0, false));
                            enter_boxed(&mut p, node, boxed);
                            let rest = nodes.get(d + 1..).unwrap_or(&[]);
                            reach(&mut p, &steps[at + 1..], rest, h.elements);
                        }
                        None => reach(&mut p, steps, nodes, h.elements),
                    }
                    out.push(p);
                    continue;
                }
                match win {
                    Some(Win::Whole) => {
                        out.push(p);
                        continue;
                    }
                    Some(Win::Deref(_)) => {
                        read.push(p);
                        continue;
                    }
                    None => {}
                }
                let mut whole = true;
                for s in steps {
                    if !step(&mut p, s) {
                        read.push(p.clone());
                        whole = false;
                        break;
                    }
                }
                if whole {
                    out.push(p);
                }
            }
            grew |= union(&mut addrs[i], &out)?;
            union(&mut derefs[i], &read)?;
        }
        for &(v, a) in &pointers {
            let from = addrs[a].clone();
            grew |= union(&mut vals[v], &from)?;
        }
        for &(v, a, node, boxed) in holders.map_or(&[][..], |h| &h.reads[..]) {
            let mut from = addrs[a].clone();
            for p in &mut from {
                enter_boxed(p, node, boxed);
            }
            grew |= union(&mut vals[v], &from)?;
        }
        for &(a, p) in edges {
            let from = vals[a].clone();
            grew |= union(&mut vals[p], &from)?;
        }
        if !grew {
            return Ok(Names {
                addrs,
                derefs,
                vals,
                origins: Vec::new(),
                fills: origins::Fills::default(),
            });
        }
    }
}

pub(super) fn names(
    m: &Module,
    b: &Body,
    entry: &[ValueId],
    projected: &[ValueId],
    layouts: &mut Layouts<'_, '_>,
    scratch: &Debit<'_>,
) -> Result<(Names, Names, Vec<usize>), Error> {
    let spans = spans(m, b, layouts, scratch)?;
    let slots = b.slots.len();
    let mut vals: Vec<Vec<Pl>> = Vec::new();
    scratch.reserve(&mut vals, b.values.len())?;
    vals.resize_with(b.values.len(), Vec::new);
    for (k, v) in entry.iter().chain(projected).enumerate() {
        scratch.reserve(&mut vals[v.index()], 1)?;
        vals[v.index()].push(Pl {
            root: slots + k,
            steps: vec![],
            cut: false,
        });
    }
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for e in &b.edges {
        for (a, p) in ptr_args(b, e) {
            // The entry block's pointer parameters are the caller's places: the
            // join rule below does not visit it, so no edge may rebind one.
            refuse(
                e.target.index() != 0 || a == p,
                Kind::EntryEdgePointer,
                || format!("an edge into b0 gives pointer parameter v{} v{}", p.0, a.0),
            )
            .map_err(Error::Own)?;
            scratch.reserve(&mut edges, 1)?;
            edges.push((a.index(), p.index()));
        }
    }
    let under = spread(b, vals, true, &edges, &spans, None, scratch)?;
    let mut joins: Vec<usize> = Vec::new();
    let mut joined = Vec::new();
    scratch.reserve(&mut joined, b.values.len())?;
    joined.resize(b.values.len(), false);
    let based = |a: AddressId| {
        let mut at = a;
        loop {
            match b.addresses[at.index()].base {
                AddressBase::Address(x) => at = x,
                AddressBase::Value(v) => return Some(v.index()),
                AddressBase::Slot(_) => return None,
            }
        }
    };
    loop {
        scratch.check()?;
        let mut grew = false;
        for i in &b.insts {
            if let Inst::Pointer { result, address } = *i
                && !joined[result.index()]
                && based(address).is_some_and(|v| joined[v])
            {
                joined[result.index()] = true;
                grew = true;
            }
        }
        for k in b.blocks.iter().skip(1) {
            for p in k.params.get(&b.pools.values).unwrap_or_default() {
                let idx = p.index();
                if joined[idx] || !matches!(b.values[idx], Ty::Ptr(_)) || under.vals[idx].is_empty()
                {
                    continue;
                }
                let mixed = || {
                    edges
                        .iter()
                        .any(|&(a, to)| to == idx && (under.vals[a].is_empty() || joined[a]))
                };
                if under.vals[idx].len() > 1 || mixed() {
                    scratch.reserve(&mut joins, 1)?;
                    joins.push(idx);
                    joined[idx] = true;
                    grew = true;
                }
            }
        }
        if !grew {
            break;
        }
    }
    let mut seed: Vec<Vec<Pl>> = Vec::new();
    scratch.reserve(&mut seed, b.values.len())?;
    seed.resize_with(b.values.len(), Vec::new);
    for (k, &p) in joins.iter().enumerate() {
        scratch.reserve(&mut seed[p], 1)?;
        seed[p].push(Pl {
            root: slots + entry.len() + projected.len() + k,
            steps: vec![],
            cut: false,
        });
    }
    let joined = spread(b, seed, false, &[], &spans, None, scratch)?;
    Ok((under, joined, joins))
}

#[derive(Clone)]
struct Holders {
    derefs: Vec<Vec<(u32, bool)>>,
    reads: Vec<(usize, usize, u32, bool)>,
    elements: bool,
}

fn holders(b: &Body, ats: &[places::Walked], scratch: &Debit<'_>) -> Result<Holders, Error> {
    let node = |t: Option<TypeId>| t.map_or(0, |t| t.0 + 1);
    let mut derefs = Vec::new();
    scratch.reserve(&mut derefs, b.addresses.len())?;
    for (i, a) in b.addresses.iter().enumerate() {
        let from = match a.base {
            AddressBase::Address(x) => ats[x.index()].counted.len(),
            _ => 0,
        };
        let own = ats[i].counted.get(from..).unwrap_or_default();
        let own_boxed = ats[i].boxed.get(from..).unwrap_or_default();
        scratch.allocation::<(u32, bool)>(own.len())?;
        derefs.push(
            own.iter()
                .zip(own_boxed)
                .map(|(&t, &bx)| (node(t), bx))
                .collect(),
        );
    }
    let mut reads = Vec::new();
    for i in &b.insts {
        if let Inst::Read {
            result,
            address,
            mode: ReadMode::Bits | ReadMode::Take,
        } = *i
        {
            let (t, boxed) = match ats.get(address.index()).map(|w| &w.at) {
                Some(places::At::Pointer(hirsel_core_layout::FieldTy::Box(_))) => (None, true),
                Some(places::At::Pointer(_)) => (None, false),
                Some(places::At::Counted(
                    hirsel_core_layout::FieldTy::Rc(t)
                    | hirsel_core_layout::FieldTy::Arc(t)
                    | hirsel_core_layout::FieldTy::Shared(t),
                )) => (Some(TypeId(t.0)), false),
                _ => continue,
            };
            scratch.reserve(&mut reads, 1)?;
            reads.push((result.index(), address.index(), node(t), boxed));
        }
    }
    Ok(Holders {
        derefs,
        reads,
        elements: false,
    })
}

pub(super) fn loans(
    m: &Module,
    b: &Body,
    ats: &[places::Walked],
    layouts: &mut Layouts<'_, '_>,
    scratch: &Debit<'_>,
) -> Result<Names, Error> {
    let spans = spans(m, b, layouts, scratch)?;
    let holders = holders(b, ats, scratch)?;
    let mut named = Vec::new();
    scratch.reserve(&mut named, b.values.len())?;
    named.resize(b.values.len(), false);
    for k in b.blocks.iter().skip(1) {
        for p in k.params.get(&b.pools.values).unwrap_or_default() {
            named[p.index()] = true;
        }
    }
    for i in &b.insts {
        if let Inst::Pointer { result, .. } | Inst::Const { result, .. } = *i {
            named[result.index()] = true;
        }
    }
    for &(v, ..) in &holders.reads {
        named[v] = true;
    }
    let mut vals: Vec<Vec<Pl>> = Vec::new();
    scratch.reserve(&mut vals, b.values.len())?;
    for (v, ty) in b.values.iter().enumerate() {
        if matches!(*ty, Ty::Ptr(_)) && !named[v] {
            scratch.allocation::<Pl>(1)?;
            vals.push(vec![Pl {
                root: b.slots.len() + v,
                steps: vec![],
                cut: false,
            }]);
        } else {
            vals.push(Vec::new());
        }
    }
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for e in &b.edges {
        for (a, p) in ptr_args(b, e) {
            scratch.reserve(&mut edges, 1)?;
            edges.push((a.index(), p.index()));
        }
    }
    let elements = b.addresses.iter().any(|a| {
        a.steps
            .get(&b.pools.steps)
            .unwrap_or_default()
            .iter()
            .any(|s| matches!(s, Step::Index(_) | Step::Element(_)))
    });
    let fine = if elements {
        let walk = Holders {
            elements: true,
            ..holders.clone()
        };
        Some(spread(
            b,
            vals.clone(),
            true,
            &edges,
            &spans,
            Some(&walk),
            scratch,
        )?)
    } else {
        None
    };
    let mut n = spread(b, vals, true, &edges, &spans, Some(&holders), scratch)?;
    let view = fine.as_ref().unwrap_or(&n);
    let (found, mut fills) = origins(m, b, view, ats, scratch)?;
    rows::check(m, b, view, &found, &fills, scratch)?;
    fills.coarsen();
    n.origins = found;
    n.fills = fills;
    Ok(n)
}

pub(super) fn fills_rows(b: &Body) -> bool {
    b.insts.iter().any(|i| match *i {
        Inst::Store { value, .. } => matches!(b.values[value.index()], Ty::Ptr(_)),
        Inst::Copy { .. } | Inst::Move { .. } | Inst::Closure { .. } => true,
        Inst::Carrier { kind, .. } => matches!(
            kind,
            CarrierKind::Block { .. }
                | CarrierKind::Slice { .. }
                | CarrierKind::Column { .. }
                | CarrierKind::MapGroups { .. }
                | CarrierKind::FrozenView { .. }
                | CarrierKind::LocatorWindow { .. }
                | CarrierKind::Frame { .. }
        ),
        _ => false,
    })
}

fn spans(
    m: &Module,
    b: &Body,
    layouts: &mut Layouts<'_, '_>,
    scratch: &Debit<'_>,
) -> Result<Vec<Span>, Error> {
    let mut consts = std::collections::HashMap::new();
    for i in &b.insts {
        if let Inst::Const { result, bits } = *i
            && b.values[result.index()] == Ty::Scalar(Scalar::U64)
        {
            scratch.allocation::<(usize, u64)>(1)?;
            consts.insert(result.index(), bits);
        }
    }
    let bytes = |a: &AddressInfo| {
        a.steps
            .get(&b.pools.steps)
            .unwrap_or_default()
            .iter()
            .try_fold(0u64, |at, s| match *s {
                Step::Byte(v) => at.checked_add(*consts.get(&v.index())?),
                _ => None,
            })
    };
    let windowed = b.addresses.iter().any(|a| {
        let steps = a.steps.get(&b.pools.steps).unwrap_or_default();
        !steps.is_empty() && bytes(a).is_some()
    });
    let mut spans = Vec::new();
    if !windowed {
        return Ok(spans);
    }
    let recipes = layouts.rows()?;
    scratch.reserve(&mut spans, b.addresses.len())?;
    for a in &b.addresses {
        let size = match a.ty {
            PlaceTy::Value(Ty::Scalar(s)) => Some(s.size()),
            PlaceTy::Value(Ty::Ptr(_)) => Some(8),
            PlaceTy::Value(Ty::Vector(v)) => Some(v.size()),
            PlaceTy::Declared(t)
                if matches!(
                    m.types.get(t.index()).map(|r| &r.repr),
                    Some(hirsel_core_layout::Repr::Resource | hirsel_core_layout::Repr::Region)
                ) =>
            {
                Some(8)
            }
            PlaceTy::Declared(t) => recipes.get(t.index()).and_then(|r| r.fixed_size),
        };
        spans.push(Span {
            bytes: bytes(a),
            size,
            ty: match a.ty {
                PlaceTy::Declared(t) => Some(t.0),
                PlaceTy::Value(_) => None,
            },
        });
    }
    Ok(spans)
}

pub(super) struct LayoutFact {
    fixed_size: Option<u64>,
    pub(super) plain: bool,
    pub(super) has_buffer: bool,
    pub(super) drops: bool,
}

pub(super) struct Layouts<'s, 'b> {
    module: &'s Module,
    scratch: &'s Debit<'b>,
    rows: Option<Vec<LayoutFact>>,
    recipes: Vec<hirsel_core_layout::RecipeRow>,
}

impl<'s, 'b> Layouts<'s, 'b> {
    pub(super) fn new(module: &'s Module, scratch: &'s Debit<'b>) -> Self {
        Self {
            module,
            scratch,
            rows: None,
            recipes: Vec::new(),
        }
    }

    pub(super) fn rows(&mut self) -> Result<&[LayoutFact], Error> {
        if self.rows.is_none() {
            let recipes = layouts(self.module, self.scratch)?;
            let mut facts = Vec::new();
            self.scratch.reserve(&mut facts, recipes.len())?;
            facts.extend(recipes.iter().map(|recipe| LayoutFact {
                fixed_size: match &recipe.layout {
                    hirsel_core_layout::Layout::Fixed(fixed) => Some(fixed.size),
                    hirsel_core_layout::Layout::Compact(_) => None,
                },
                plain: recipe.plain,
                has_buffer: recipe.has_buffer,
                drops: recipe.drop.is_some(),
            }));
            self.rows = Some(facts);
            self.recipes = recipes;
        }
        Ok(self.rows.as_deref().expect("layout facts initialized"))
    }

    pub(super) fn recipes(&mut self) -> Result<&[hirsel_core_layout::RecipeRow], Error> {
        self.rows()?;
        Ok(&self.recipes)
    }
}

pub(in crate::wf) fn layouts(
    m: &Module,
    scratch: &Debit<'_>,
) -> Result<Vec<hirsel_core_layout::RecipeRow>, Error> {
    hirsel_core_layout::compute_budgeted(&m.types, |bytes| scratch.charge_bytes(bytes)).map_err(
        |err| match err {
            hirsel_core_layout::ComputeError::Budget(e) => Error::from(e),
            hirsel_core_layout::ComputeError::Layout(e) => Error::Invalid(format!("layout: {e:?}")),
        },
    )
}

pub(super) fn local_owned_slots(
    m: &Module,
    sig: &Signature,
    b: &Body,
    n: &Names,
    scratch: &Debit<'_>,
) -> Result<Vec<bool>, Error> {
    let mut owned = Vec::new();
    scratch.reserve(&mut owned, b.slots.len())?;
    owned.resize(b.slots.len(), sig.result_anchors().next().is_none());
    for i in &b.insts {
        match *i {
            Inst::Drop { address, .. } => {
                for r in &n.addrs[address.index()] {
                    if r.root < b.slots.len() {
                        owned[r.root] = true;
                    }
                }
            }
            Inst::Call { call } => {
                let site = &b.calls[call.index()];
                let csig = &m.signatures[site.signature.index()];
                if csig.dest.is_some() && csig.result_anchors().next().is_none() {
                    let args = site.args.get(&b.pools.args).unwrap_or_default();
                    if let Some(&Arg::Address(d)) = args.first() {
                        for r in &n.addrs[d.index()] {
                            if r.root < b.slots.len() {
                                owned[r.root] = true;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(owned)
}

pub(super) fn check_moves(b: &Body, layouts: &mut Layouts<'_, '_>) -> Result<(), Error> {
    for inst in &b.insts {
        if let Inst::Copy {
            from,
            to,
            transfer: Transfer::Plain,
            ..
        } = *inst
        {
            for a in [from, to] {
                let PlaceTy::Declared(t) = b.addresses[a.index()].ty else {
                    continue;
                };
                let owns = layouts.rows()?.get(t.index()).is_some_and(|r| !r.plain);
                refuse(!owns, Kind::OwningCopy, || {
                    format!("a{}: a plain copy of owning bytes", a.0)
                })
                .map_err(Error::Own)?;
            }
            continue;
        }
        let Inst::Move { from, to, .. } = *inst else {
            continue;
        };
        for a in [from, to] {
            let t = match b.addresses[a.index()].ty {
                PlaceTy::Declared(t) => Some(t),
                PlaceTy::Value(Ty::Ptr(_)) => None,
                PlaceTy::Value(_) => continue,
            };
            let plain = match t {
                Some(t) => layouts.rows()?.get(t.index()).is_some_and(|r| r.plain),
                None => false,
            };
            refuse(plain, Kind::MoveNotPlain, || {
                format!("a{}: move requires plain operands", a.0)
            })
            .map_err(Error::Own)?;
        }
    }
    Ok(())
}

pub(super) fn ptr_args(b: &Body, e: &Edge) -> Vec<(ValueId, ValueId)> {
    let params = b.blocks[e.target.index()]
        .params
        .get(&b.pools.values)
        .unwrap_or_default();
    let args = e.args.get(&b.pools.values).unwrap_or_default();
    args.iter()
        .zip(params)
        .filter(|(_, p)| matches!(b.values[p.index()], Ty::Ptr(_)))
        .map(|(a, p)| (*a, *p))
        .collect()
}

mod anchors;
pub(in crate::wf) use anchors::anchors;

pub(super) fn is_flag_slot(b: &Body, s: usize) -> bool {
    b.slots.get(s)
        == Some(&PlaceTy::Value(Ty::Scalar(
            hirsel_core_layout::Scalar::Bool,
        )))
}
