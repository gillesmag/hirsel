use super::*;

#[derive(Clone, Copy)]
pub(super) enum WriteKind {
    General,
    SeqWord(SeqWord),
}

#[derive(Clone, Debug)]
pub(super) enum StorageAccess {
    Index {
        carrier: Pl,
        idx: ValueId,
        owning: bool,
    },
    MapHeader {
        carrier: Pl,
        idx: ValueId,
    },
    Byte {
        carrier: Pl,
        off: ValueId,
        width: Option<u64>,
    },
    MapGroups {
        carrier: Pl,
        off: ValueId,
        width: Option<u64>,
    },
    DirectMapGroups,
}

#[derive(Clone, Debug, Default)]
pub(super) struct AddrStorage {
    pub(super) prefix: Vec<StorageAccess>,
    pub(super) trailing: Option<StorageAccess>,
    pub(super) last_carrier: Option<Pl>,
    pub(super) word: bool,
    pub(super) elem: bool,
    pub(super) under: bool,
    pub(super) owner: bool,
    pub(super) entry: Option<(Pl, Part)>,
    pub(super) row: Option<Pl>,
    pub(super) live: Vec<Pl>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::wf) enum Part {
    Whole,
    Meta,
    Held,
}

pub(super) fn owning_carrier(m: &Module, recipes: &[RecipeRow], form: &FieldTy) -> bool {
    matches!(
        form,
        FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)
    ) && hirsel_core_layout::cleanup_class(&m.types, recipes, form)
        == Some(hirsel_core_layout::Cleanup::Dynamic)
}

pub(super) fn compute_addr_storage(
    m: &Module,
    b: &Body,
    ats: &[Walked],
    exact_pl: &[Pl],
    init_consts: &[Option<u64>],
    recipes: &[RecipeRow],
    scratch: &Debit<'_>,
) -> Result<Vec<AddrStorage>, Error> {
    let mut addr_storage: Vec<AddrStorage> = Vec::new();
    scratch.reserve(&mut addr_storage, b.addresses.len())?;
    let mut pointed: BTreeMap<u32, usize> = BTreeMap::new();
    let mut installed: BTreeSet<usize> = BTreeSet::new();
    for inst in b.insts.iter() {
        match *inst {
            Inst::Pointer { result, address } => {
                pointed.insert(result.0, address.index());
            }
            Inst::Carrier { to: c, .. }
            | Inst::Grow { carrier: c, .. }
            | Inst::SeqPush { carrier: c, .. }
            | Inst::SeqPop { carrier: c, .. }
            | Inst::SeqTruncate { carrier: c, .. } => {
                installed.insert(c.index());
            }
            _ => {}
        }
    }
    let mut owning_rows: std::collections::HashMap<FieldTy, bool> = Default::default();
    let mut owning = |form: &FieldTy| {
        *owning_rows
            .entry(form.clone())
            .or_insert_with(|| owning_carrier(m, recipes, form))
    };
    for i in 0..b.addresses.len() {
        scratch.check()?;
        let info = &b.addresses[i];
        let steps = info.steps.get(&b.pools.steps).unwrap_or_default();
        let mut st_acc = match info.base {
            AddressBase::Address(x) => {
                let mut inherited = addr_storage[x.index()].clone();
                if !steps.is_empty()
                    && let Some(t) = inherited.trailing.take()
                {
                    inherited.prefix.push(t);
                }
                inherited.word &= steps.is_empty();
                inherited
            }
            AddressBase::Value(v) => match pointed.get(&v.0) {
                Some(&x) if x < i => AddrStorage {
                    word: addr_storage[x].word && steps.is_empty(),
                    elem: addr_storage[x].elem,
                    under: addr_storage[x].under,
                    entry: addr_storage[x].entry.clone(),
                    row: addr_storage[x].row.clone(),
                    live: addr_storage[x].live.clone(),
                    ..AddrStorage::default()
                },
                _ => AddrStorage::default(),
            },
            AddressBase::Slot(_) => AddrStorage::default(),
        };
        let mut at = match info.base {
            AddressBase::Slot(s) => Some(places::stated(m, b.slots[s.index()])),
            AddressBase::Address(x) => Some(ats[x.index()].at.clone()),
            AddressBase::Value(v) => match b.values[v.index()] {
                Ty::Ptr(pt) => pointee_at(m, pt),
                _ => None,
            },
        };
        let mut pl = match info.base {
            AddressBase::Slot(s) => Pl {
                root: s.index(),
                steps: Vec::new(),
                cut: false,
            },
            AddressBase::Address(x) => exact_pl[x.index()].clone(),
            AddressBase::Value(v) => base_value_pl(b, ats, v, exact_pl),
        };
        let counted_start = match info.base {
            AddressBase::Address(x) => ats[x.index()].counted.len(),
            _ => 0,
        };
        let mut deref_i = counted_start;
        let mut cur_carrier = st_acc.last_carrier.clone();
        for (si, s) in steps.iter().enumerate() {
            let is_last = si + 1 == steps.len();
            let Some(cur_at) = at.take() else { break };
            match *s {
                Step::Deref => {
                    st_acc.under |= st_acc.elem;
                    st_acc.elem = false;
                    st_acc.entry = None;
                    st_acc.row = None;
                    let uw = places::unwrap(m, cur_at.clone());
                    if matches!(
                        uw,
                        At::Field(FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..))
                    ) {
                        cur_carrier = Some(pl.clone());
                    } else {
                        cur_carrier = None;
                    }
                    let node = ats[i]
                        .counted
                        .get(deref_i)
                        .copied()
                        .flatten()
                        .map_or(0, |t| t.0 + 1);
                    deref_i += 1;
                    at = deref_at(m, cur_at);
                    enter(&mut pl, node);
                }
                Step::Field(f) => {
                    let transparent = f == 0
                        && matches!(
                            cur_at,
                            At::Declared(t) if is_sole_carrier_wrapper(m, t)
                        )
                        || (f == 0
                            && matches!(
                                cur_at,
                                At::Field(FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..))
                            ));
                    at = field_step_at(m, cur_at, f);
                    if !transparent {
                        exact_step(&mut pl, s, Some(init_consts));
                    }
                    if let Some((e, part @ Part::Whole)) = &mut st_acc.entry {
                        *part = if f == 0 { Part::Meta } else { Part::Held };
                        if f != 0 {
                            st_acc.live.push(e.clone());
                        }
                    }
                }
                Step::CaseField { case, field: f } => {
                    if let At::Declared(t) = cur_at
                        && let Some(fs) = m.types[t.index()].fields(Some(case))
                        && let Some(field) = fs.get(f as usize)
                    {
                        at = Some(places::field_at(m, &field.ty));
                    }
                    cur_carrier = None;
                    exact_step(&mut pl, s, Some(init_consts));
                }
                Step::Element(_) => {
                    if let At::Array(e, _) = cur_at {
                        at = Some(places::field_at(m, &e));
                    }
                    cur_carrier = None;
                    exact_step(&mut pl, s, Some(init_consts));
                }
                Step::Seq(_) => {
                    if is_last && let At::Field(form) = places::unwrap(m, cur_at) {
                        st_acc.word = owning(&form);
                    }
                    at = Some(places::stated(m, info.ty));
                    cur_carrier = None;
                    exact_step(&mut pl, s, Some(init_consts));
                }
                Step::Index(idx) => {
                    let push_acc = |acc: StorageAccess, st_acc: &mut AddrStorage| {
                        if is_last {
                            st_acc.trailing = Some(acc);
                        } else {
                            st_acc.prefix.push(acc);
                        }
                    };
                    match cur_at {
                        At::Storage(ref form @ FieldTy::Seq(ref e)) => {
                            let owning = owning(form);
                            st_acc.elem |= owning;
                            if let Some(c) = cur_carrier.clone() {
                                push_acc(
                                    StorageAccess::Index {
                                        carrier: c,
                                        idx,
                                        owning,
                                    },
                                    &mut st_acc,
                                );
                            }
                            at = Some(places::field_at(m, e));
                        }
                        At::StorageRegion {
                            form: ref form @ FieldTy::Columns(ref row),
                            region,
                        } => {
                            let owning = owning(form);
                            st_acc.elem |= owning;
                            if let Some(c) = cur_carrier.clone() {
                                if owning {
                                    let mut r = c.clone();
                                    enter(&mut r, 0);
                                    exact_step(&mut r, s, Some(init_consts));
                                    st_acc.row = Some(r);
                                }
                                push_acc(
                                    StorageAccess::Index {
                                        carrier: c,
                                        idx,
                                        owning,
                                    },
                                    &mut st_acc,
                                );
                            }
                            let cols = hirsel_core_layout::columns(&m.types, row);
                            at = cols
                                .get(region as usize)
                                .map(|col| places::field_at(m, col));
                        }
                        At::StorageRegion {
                            form: FieldTy::Map(k, v),
                            region: 0,
                        } => {
                            let owning = owning(&FieldTy::Map(k.clone(), v.clone()));
                            st_acc.elem |= owning;
                            if let Some(c) = cur_carrier.clone() {
                                let acc = StorageAccess::Index {
                                    carrier: c,
                                    idx,
                                    owning,
                                };
                                push_acc(acc, &mut st_acc);
                            }
                            at = Some(At::MapEntry(*k, *v));
                            if owning {
                                let mut e = pl.clone();
                                exact_step(&mut e, s, Some(init_consts));
                                st_acc.entry = Some((e, Part::Whole));
                            }
                        }
                        At::StorageRegion {
                            form: FieldTy::Map(..),
                            region: 1,
                        } => {
                            if let Some(c) = cur_carrier.clone() {
                                push_acc(StorageAccess::MapHeader { carrier: c, idx }, &mut st_acc);
                            }
                            at = Some(At::Value(Ty::Scalar(Scalar::U64)));
                        }
                        At::StorageRegion {
                            form: FieldTy::Map(..),
                            region: 2,
                        } => {
                            push_acc(StorageAccess::DirectMapGroups, &mut st_acc);
                            at = Some(At::Value(Ty::Scalar(Scalar::U8)));
                        }
                        other => {
                            if let At::Array(e, _) = places::unwrap(m, other) {
                                at = Some(places::field_at(m, &e));
                            }
                        }
                    }
                    cur_carrier = None;
                    exact_step(&mut pl, s, Some(init_consts));
                }
                Step::Byte(off) => {
                    let push_acc = |acc: StorageAccess, st_acc: &mut AddrStorage| {
                        if is_last {
                            st_acc.trailing = Some(acc);
                        } else {
                            st_acc.prefix.push(acc);
                        }
                    };
                    match cur_at {
                        At::Storage(FieldTy::Seq(ref e)) if **e == FieldTy::Scalar(Scalar::U8) => {
                            if let Some(c) = cur_carrier.clone() {
                                let width = place_fixed_size(m, recipes, info.ty);
                                let acc = StorageAccess::Byte {
                                    carrier: c,
                                    off,
                                    width,
                                };
                                push_acc(acc, &mut st_acc);
                            }
                        }
                        At::StorageRegion {
                            form: FieldTy::Map(..),
                            region: 2,
                        } => {
                            let acc = match cur_carrier.clone() {
                                Some(carrier) => StorageAccess::MapGroups {
                                    carrier,
                                    off,
                                    width: place_fixed_size(m, recipes, info.ty),
                                },
                                None => StorageAccess::DirectMapGroups,
                            };
                            push_acc(acc, &mut st_acc);
                        }
                        _ => {}
                    }
                    at = Some(places::stated(m, info.ty));
                    cur_carrier = None;
                    exact_step(&mut pl, s, Some(init_consts));
                }
            }
        }
        st_acc.last_carrier = cur_carrier;
        if installed.contains(&i)
            && let At::Field(form) = places::unwrap(m, places::stated(m, info.ty))
        {
            st_acc.owner = owning(&form);
        }
        addr_storage.push(st_acc);
    }
    Ok(addr_storage)
}

pub(super) fn negate_cmp(op: CompareOp) -> CompareOp {
    match op {
        CompareOp::Eq => CompareOp::Ne,
        CompareOp::Ne => CompareOp::Eq,
        CompareOp::Lt => CompareOp::Ge,
        CompareOp::Le => CompareOp::Gt,
        CompareOp::Gt => CompareOp::Le,
        CompareOp::Ge => CompareOp::Lt,
    }
}

pub(super) fn is_sole_carrier_wrapper(m: &Module, t: TypeId) -> bool {
    let mut cur = t;
    for _ in 0..8 {
        let Some(row) = m.types.get(cur.index()) else {
            return false;
        };
        if !matches!(row.repr, Repr::Own | Repr::Scoped) {
            return false;
        }
        let hirsel_core_layout::Body::Record(fs) = &row.body else {
            return false;
        };
        if fs.len() != 1 {
            return false;
        }
        match fs[0].ty.projection_type(&m.types) {
            FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => return true,
            FieldTy::Inline(inner) => cur = TypeId(inner.0),
            _ => return false,
        }
    }
    false
}

pub(super) fn build_pl(
    m: &Module,
    b: &Body,
    ats: &[Walked],
    roots: &Roots,
    a: AddressId,
    consts: Option<&[Option<u64>]>,
) -> Pl {
    let mut chunks: Vec<(bool, AddressId)> = Vec::new();
    let mut cur = a;
    let base = loop {
        let Some(info) = b.addresses.get(cur.index()) else {
            return Pl {
                root: usize::MAX,
                steps: Vec::new(),
                cut: true,
            };
        };
        match roots.up(b, cur) {
            Some((x, hop)) => {
                let loaded = matches!(hop, Some(super::super::roots::Hop::Loaded));
                chunks.push((loaded, cur));
                cur = x;
            }
            None => {
                chunks.push((false, cur));
                break info.base;
            }
        }
    };
    chunks.reverse();
    let root = match base {
        AddressBase::Slot(s) => s.index(),
        AddressBase::Value(v) => b.slots.len() + v.index(),
        AddressBase::Address(x) => b.slots.len() + b.values.len() + x.index(),
    };
    let mut pl = Pl {
        root,
        steps: Vec::new(),
        cut: false,
    };
    let base_at = |base: AddressBase| match base {
        AddressBase::Slot(s) => Some(places::stated(m, b.slots[s.index()])),
        AddressBase::Address(x) => Some(ats[x.index()].at.clone()),
        AddressBase::Value(v) => match b.values[v.index()] {
            Ty::Ptr(pt) => pointee_at(m, pt),
            _ => None,
        },
    };
    let mut at = None;
    for (loaded, chunk) in chunks {
        let info = &b.addresses[chunk.index()];
        let steps = info.steps.get(&b.pools.steps).unwrap_or_default();
        if loaded {
            let cur_at = at.take();
            let node = match &cur_at {
                Some(At::Counted(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t))) => t.0 + 1,
                _ => 0,
            };
            enter(&mut pl, node);
            at = cur_at.and_then(|c| match places::unwrap(m, c) {
                At::Counted(f @ (FieldTy::Rc(_) | FieldTy::Arc(_) | FieldTy::Shared(_))) => {
                    Some(At::Node(f))
                }
                other => deref_at(m, other),
            });
        } else {
            at = base_at(info.base);
        }
        let cstart = match info.base {
            AddressBase::Address(x) => ats[x.index()].counted.len(),
            _ => 0,
        };
        let mut derefs = ats[chunk.index()]
            .counted
            .get(cstart..)
            .unwrap_or_default()
            .iter()
            .copied();
        for s in steps {
            let cur_at = at.take();
            if *s == Step::Deref {
                let node = derefs.next().flatten().map_or(0, |t| t.0 + 1);
                enter(&mut pl, node);
                at = cur_at.and_then(|c| deref_at(m, c));
            } else {
                let transparent = matches!(s, Step::Field(0))
                    && (matches!(cur_at, Some(At::Declared(t)) if is_sole_carrier_wrapper(m, t))
                        || matches!(
                            cur_at,
                            Some(At::Field(
                                FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)
                            ))
                        ));
                if !transparent {
                    exact_step(&mut pl, s, consts);
                }
                at = cur_at.and_then(|c| match *s {
                    Step::Field(f) => field_step_at(m, c, f),
                    Step::CaseField { case, field: f } => {
                        if let At::Declared(t) = c
                            && let Some(fs) = m.types[t.index()].fields(Some(case))
                            && let Some(field) = fs.get(f as usize)
                        {
                            Some(places::field_at(m, &field.ty))
                        } else {
                            None
                        }
                    }
                    Step::Element(_) => match c {
                        At::Array(e, _) => Some(places::field_at(m, &e)),
                        _ => None,
                    },
                    Step::Index(_) => match c {
                        At::Storage(FieldTy::Seq(e)) => Some(places::field_at(m, &e)),
                        At::StorageRegion {
                            form: FieldTy::Columns(ref row),
                            region,
                        } => {
                            let cols = hirsel_core_layout::columns(&m.types, row);
                            cols.get(region as usize)
                                .map(|col| places::field_at(m, col))
                        }
                        At::StorageRegion {
                            form: FieldTy::Map(k, v),
                            region: 0,
                        } => Some(At::MapEntry(*k, *v)),
                        At::StorageRegion {
                            form: FieldTy::Map(..),
                            region: 1,
                        } => Some(At::Value(Ty::Scalar(Scalar::U64))),
                        other => match places::unwrap(m, other) {
                            At::Array(e, _) => Some(places::field_at(m, &e)),
                            _ => None,
                        },
                    },
                    Step::Seq(_) | Step::Byte(_) | Step::Deref => None,
                });
            }
        }
    }
    pl
}

pub(super) fn exact_step(p: &mut Pl, s: &Step, consts: Option<&[Option<u64>]>) {
    match (consts, *s) {
        (Some(consts), Step::Index(v) | Step::Element(v)) if !p.cut && p.steps.len() < DEEP => {
            p.steps
                .push(match consts.get(v.index()).copied().flatten() {
                    Some(k) => (9, k as u32, (k >> 32) as u32),
                    None => (8, v.0, 0),
                });
        }
        _ => {
            step(p, s);
        }
    }
}

pub(super) fn base_value_pl(b: &Body, ats: &[Walked], v: ValueId, addr_pl: &[Pl]) -> Pl {
    for inst in &b.insts {
        match *inst {
            Inst::Pointer { result, address } if result == v => {
                return addr_pl[address.index()].clone();
            }
            Inst::Read {
                result,
                address,
                mode: ReadMode::Bits | ReadMode::Take,
            } if result == v => {
                let node = match &ats[address.index()].at {
                    At::Pointer(_) => Some(0u32),
                    At::Counted(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => {
                        Some(t.0 + 1)
                    }
                    _ => None,
                };
                if let Some(node) = node {
                    let mut p = addr_pl[address.index()].clone();
                    enter(&mut p, node);
                    return p;
                }
            }
            _ => {}
        }
    }
    Pl {
        root: b.slots.len() + v.index(),
        steps: Vec::new(),
        cut: false,
    }
}

pub(super) fn carrier_prefix(pl: &Pl) -> Pl {
    let mut c = pl.clone();
    if let Some(&(2, ..)) = c.steps.last() {
        c.steps.pop();
    }
    c
}

pub(super) fn is_strictly_below_variant(writer: &Pl, variant: &Pl) -> bool {
    !variant.cut
        && writer.steps.len() > variant.steps.len()
        && writer.steps.starts_with(&variant.steps)
        && writer.steps[variant.steps.len()].0 == 1
}

pub(super) fn is_strictly_below_carrier(writer: &Pl, carrier: &Pl, word: CarrierWord) -> bool {
    if carrier.cut
        || writer.steps.len() <= carrier.steps.len()
        || !writer.steps.starts_with(&carrier.steps)
    {
        return false;
    }
    let next = writer.steps[carrier.steps.len()];
    match next.0 {
        6 | 7 => true,
        2 => {
            let want = match word {
                CarrierWord::Len | CarrierWord::GroupCap => SeqWord::Len as u32,
                CarrierWord::Cap => SeqWord::Cap as u32,
            };
            next.1 != want
        }
        _ => false,
    }
}

pub(super) fn type_may_contain_row(m: &Module, outer: PlaceTy, target: TypeId) -> bool {
    let PlaceTy::Declared(root) = outer else {
        return false;
    };
    if root == target {
        return true;
    }
    let mut seen = vec![false; m.types.len()];
    let mut stack = vec![root];
    while let Some(t) = stack.pop() {
        if t == target {
            return true;
        }
        if t.index() >= m.types.len() || std::mem::replace(&mut seen[t.index()], true) {
            continue;
        }
        let shape = &m.types[t.index()];
        let push_field = |ft: &FieldTy, stack: &mut Vec<TypeId>| {
            fn walk(ft: &FieldTy, stack: &mut Vec<TypeId>) {
                match ft {
                    FieldTy::Inline(x) => stack.push(TypeId(x.0)),
                    FieldTy::Array(e, _) | FieldTy::View(e) | FieldTy::Mut(e) => walk(e, stack),
                    _ => {}
                }
            }
            walk(ft, stack);
        };
        match &shape.body {
            RowBody::Record(fs) => {
                for f in fs {
                    push_field(&f.ty, &mut stack);
                }
            }
            RowBody::Variant(cs) => {
                for c in cs {
                    for f in &c.fields {
                        push_field(&f.ty, &mut stack);
                    }
                }
            }
        }
    }
    false
}

pub(super) fn type_may_contain_carrier(m: &Module, outer: PlaceTy) -> bool {
    let PlaceTy::Declared(root) = outer else {
        return false;
    };
    let mut seen = vec![false; m.types.len()];
    let mut stack = vec![root];
    while let Some(t) = stack.pop() {
        if t.index() >= m.types.len() || std::mem::replace(&mut seen[t.index()], true) {
            continue;
        }
        let shape = &m.types[t.index()];
        let check_field = |ft: &FieldTy, stack: &mut Vec<TypeId>| -> bool {
            fn walk(ft: &FieldTy, stack: &mut Vec<TypeId>) -> bool {
                match ft {
                    FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => true,
                    FieldTy::Inline(x) => {
                        stack.push(TypeId(x.0));
                        false
                    }
                    FieldTy::Array(e, _) | FieldTy::View(e) | FieldTy::Mut(e) => walk(e, stack),
                    _ => false,
                }
            }
            walk(ft, stack)
        };
        match &shape.body {
            RowBody::Record(fs) => {
                for f in fs {
                    if check_field(&f.ty, &mut stack) {
                        return true;
                    }
                }
            }
            RowBody::Variant(cs) => {
                for c in cs {
                    for f in &c.fields {
                        if check_field(&f.ty, &mut stack) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

pub(super) fn compute_private_slots(
    m: &Module,
    b: &Body,
    addr_pl: &[Pl],
    scratch: &Debit<'_>,
) -> Result<Vec<bool>, Error> {
    let mut private = Vec::new();
    scratch.reserve(&mut private, b.slots.len())?;
    private.resize(b.slots.len(), true);

    let mut val_slots: Vec<BTreeSet<usize>> = Vec::new();
    scratch.reserve(&mut val_slots, b.values.len())?;
    val_slots.resize_with(b.values.len(), BTreeSet::new);

    let mut changed = true;
    while changed {
        scratch.check()?;
        changed = false;
        for inst in &b.insts {
            if let Inst::Pointer { result, address } = *inst {
                let r = addr_pl[address.index()].root;
                if r < b.slots.len() && val_slots[result.index()].insert(r) {
                    changed = true;
                }
                if let AddressBase::Value(base_v) = b.addresses[address.index()].base {
                    let from: Vec<usize> = val_slots[base_v.index()].iter().copied().collect();
                    for s in from {
                        if val_slots[result.index()].insert(s) {
                            changed = true;
                        }
                    }
                }
            }
        }
        for e in &b.edges {
            let params = b.blocks[e.target.index()]
                .params
                .get(&b.pools.values)
                .unwrap_or_default();
            let args = e.args.get(&b.pools.values).unwrap_or_default();
            for (&a, &p) in args.iter().zip(params) {
                if !val_slots[a.index()].is_empty() {
                    let from: Vec<usize> = val_slots[a.index()].iter().copied().collect();
                    for s in from {
                        if val_slots[p.index()].insert(s) {
                            changed = true;
                        }
                    }
                }
            }
        }
    }

    let mark_val_escaped = |v: ValueId, private: &mut [bool]| {
        for &s in &val_slots[v.index()] {
            private[s] = false;
        }
    };

    for inst in &b.insts {
        scratch.check()?;
        match *inst {
            Inst::Store { value, .. } => mark_val_escaped(value, &mut private),
            Inst::Closure { env, .. } => mark_val_escaped(env, &mut private),
            Inst::Carrier { kind, .. } => match kind {
                CarrierKind::Block { block, .. } => mark_val_escaped(block, &mut private),
                CarrierKind::Frame { storage, .. } => {
                    let r = addr_pl[storage.index()].root;
                    if r < b.slots.len() {
                        private[r] = false;
                    }
                }
                _ => {}
            },
            Inst::Alloc {
                place: AllocPlace::LentFrame(storage),
                ..
            } => {
                let r = addr_pl[storage.index()].root;
                if r < b.slots.len() {
                    private[r] = false;
                }
            }
            Inst::Call { call } => {
                let site = &b.calls[call.index()];
                let sig = &m.signatures[site.signature.index()];
                let args = site.args.get(&b.pools.args).unwrap_or_default();
                let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
                let params = sig
                    .dest
                    .map(|ty| Param::Address {
                        place: PlaceTy::Declared(ty),
                        loan: Loan::Mut,
                    })
                    .into_iter()
                    .chain(sig.params.iter().skip(skip).copied());
                for (a, p) in args.iter().zip(params) {
                    match (*a, p) {
                        (Arg::Value(v), _) => mark_val_escaped(v, &mut private),
                        (
                            Arg::Address(addr),
                            Param::Address {
                                loan: Loan::Mut | Loan::Take,
                                ..
                            },
                        ) => {
                            let r = addr_pl[addr.index()].root;
                            if r < b.slots.len() {
                                private[r] = false;
                            }
                            if let AddressBase::Value(v) = b.addresses[addr.index()].base {
                                mark_val_escaped(v, &mut private);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    for term in &b.terminators {
        if let Terminator::Return(vals) = term {
            for &v in vals.get(&b.pools.values).unwrap_or_default() {
                mark_val_escaped(v, &mut private);
            }
        }
    }
    Ok(private)
}

pub(super) fn pointee_at(m: &Module, pt: PtId) -> Option<At> {
    Some(match &m.pointees[pt.index()] {
        Pointee::Place(p) => places::stated(m, *p),
        Pointee::Node(FieldTy::Inline(t)) => At::Declared(TypeId(t.0)),
        Pointee::Node(FieldTy::Box(t)) => places::stated(m, PlaceTy::Declared(TypeId(t.0))),
        Pointee::Node(f @ (FieldTy::Rc(_) | FieldTy::Arc(_) | FieldTy::Shared(_))) => {
            At::Node(f.clone())
        }
        Pointee::Env(t) => At::Env(*t),
        Pointee::Static(d) => match m.statics.get(d.index()) {
            Some(Static::Aggregate { ty, .. }) => places::stated(m, PlaceTy::Declared(*ty)),
            Some(Static::Computed {
                ty: FieldTy::Inline(t),
                ..
            }) => places::stated(m, PlaceTy::Declared(TypeId(t.0))),
            _ => At::Static(*d),
        },
        Pointee::Descriptor(g) => At::Descriptor(*g),
        Pointee::Pack(g) => At::Pack(*g),
        _ => return None,
    })
}

pub(super) fn deref_at(m: &Module, at: At) -> Option<At> {
    Some(match places::unwrap(m, at) {
        At::Pointer(FieldTy::Inline(t)) => At::Declared(TypeId(t.0)),
        At::Pointer(FieldTy::Box(t))
        | At::Counted(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => {
            places::stated(m, PlaceTy::Declared(TypeId(t.0)))
        }
        At::Field(ft @ (FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..))) => {
            At::Storage(ft)
        }
        At::Value(Ty::Ptr(pt)) => return pointee_at(m, pt),
        _ => return None,
    })
}

pub(super) fn field_step_at(m: &Module, at: At, f: u32) -> Option<At> {
    Some(match at {
        At::Declared(t) => {
            let field = m.types[t.index()].fields(None)?.get(f as usize)?;
            places::field_at(m, &field.ty)
        }
        At::Storage(ft @ FieldTy::Columns(_)) => At::StorageRegion {
            form: ft,
            region: f,
        },
        At::Storage(ft @ FieldTy::Map(..)) => At::StorageRegion {
            form: ft,
            region: f,
        },
        At::MapEntry(k, v) => match f {
            0 => At::Value(Ty::Scalar(Scalar::U64)),
            1 => places::field_at(m, &k),
            2 => places::field_at(m, &v),
            _ => return None,
        },
        At::Node(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => match f {
            0 => At::Value(Ty::Scalar(Scalar::U64)),
            _ => places::stated(m, PlaceTy::Declared(TypeId(t.0))),
        },
        At::Env(t) => At::Declared(t),
        At::Field(ft @ (FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..))) if f == 0 => {
            At::Field(ft)
        }
        At::Field(FieldTy::FrozenBytes) => match f {
            0 => At::Value(Ty::Ptr(places::byte_storage_pt(m)?)),
            _ => At::Value(Ty::Scalar(Scalar::U64)),
        },
        _ => return None,
    })
}
