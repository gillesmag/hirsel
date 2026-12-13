use super::{Ctx, R, need};
use crate::decode::Debit;
use crate::*;
use hirsel_core_layout::{Body as RowBody, Carried, FieldTy, Repr};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum At {
    Declared(TypeId),
    Pointer(FieldTy),
    Counted(FieldTy),
    Node(FieldTy),
    Env(TypeId),
    Static(StaticId),
    Descriptor(SigId),
    Pack(SigId),
    Array(FieldTy, u64),
    Value(Ty),
    Field(FieldTy),
    Storage(FieldTy),
    StorageRegion { form: FieldTy, region: u32 },
    MapEntry(FieldTy, FieldTy),
}

#[derive(Clone)]
pub(super) struct Walked {
    pub(super) at: At,
    pub(super) readonly: bool,
    pub(super) counted: Vec<Option<TypeId>>,
    pub(super) boxed: Vec<bool>,
    pub(super) view: bool,
    pub(super) buffer: bool,
    pub(super) access: super::permission::Access,
}

impl Walked {
    pub(super) fn carrier(&self, m: &Module) -> Option<CarrierAccess> {
        let (at, view, buffer) = unwrap_view(m, self.at.clone());
        matches!(
            at,
            At::Field(FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..))
        )
        .then(|| {
            if view || self.view {
                CarrierAccess::View
            } else if buffer || self.buffer {
                CarrierAccess::Buffer
            } else {
                CarrierAccess::Own
            }
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CarrierAccess {
    Own,
    View,
    Buffer,
}

pub(super) fn check_buffer_transfer(
    c: &Ctx,
    inst: &Inst,
    to: AddressId,
    from: AddressId,
    len: CopyLen,
) -> R {
    use CarrierAccess::{Buffer, View};
    c.place(to)?;
    c.place(from)?;
    let (to, from) = (
        c.ats[to.index()].carrier(c.m),
        c.ats[from.index()].carrier(c.m),
    );
    if to != Some(Buffer) && from != Some(Buffer) {
        return Ok(());
    }
    if matches!(
        inst,
        Inst::Copy {
            transfer: Transfer::Plain,
            ..
        }
    ) && to == from
    {
        return Ok(());
    }
    let transfer = match inst {
        Inst::Copy { transfer, .. } => Some(*transfer),
        _ => None,
    };
    need(
        len == CopyLen::Whole
            && from == Some(Buffer)
            && matches!(
                (to, transfer),
                (Some(Buffer | View), Some(Transfer::Move)) | (Some(View), Some(Transfer::Lend))
            ),
        || "a region buffer can only be moved whole or lent as a view".into(),
    )
}

fn held(m: &Module, t: TypeId) -> At {
    match m.types.get(t.index()).map(|r| &r.repr) {
        Some(Repr::Resource | Repr::Region) => At::Pointer(FieldTy::Inline(TypeRef(t.0))),
        _ => At::Declared(t),
    }
}

pub(super) fn stated(m: &Module, p: PlaceTy) -> At {
    match p {
        PlaceTy::Declared(t) => held(m, t),
        PlaceTy::Value(v) => At::Value(v),
    }
}

pub(super) fn field_at(m: &Module, f: &FieldTy) -> At {
    match f.projection_type(&m.types) {
        FieldTy::View(inner)
            if matches!(&**inner, FieldTy::Inline(t)
            if matches!(m.types[t.index()].repr, Repr::Compact(_))) =>
        {
            At::Field(FieldTy::Locator(inner.clone()))
        }
        FieldTy::Inline(t) | FieldTy::RegionRef(t) => held(m, TypeId(t.0)),
        FieldTy::Box(t) => At::Pointer(FieldTy::Box(*t)),
        FieldTy::Rc(t) => At::Counted(FieldTy::Rc(*t)),
        FieldTy::Arc(t) => At::Counted(FieldTy::Arc(*t)),
        FieldTy::Shared(t) => At::Counted(FieldTy::Shared(*t)),
        FieldTy::Array(e, n) => At::Array((**e).clone(), *n),
        FieldTy::Scalar(s) => At::Value(Ty::Scalar(*s)),
        FieldTy::Vector(v) => At::Value(Ty::Vector(*v)),
        FieldTy::Ptr(pt) | FieldTy::BorrowMut(pt) => At::Value(Ty::Ptr(*pt)),
        other => At::Field(other.clone()),
    }
}

impl At {
    pub(super) fn is_locator(&self) -> bool {
        matches!(
            self,
            Self::Field(
                FieldTy::Locator(_)
                    | FieldTy::Text
                    | FieldTy::FixedSpan(_)
                    | FieldTy::SeqSpan(_)
                    | FieldTy::IndexedSpan(_)
            )
        )
    }
}

pub(super) fn byte_storage_pt(m: &Module) -> Option<PtId> {
    m.pointees
        .iter()
        .position(|p| {
            matches!(
                p,
                Pointee::Storage(FieldTy::Seq(e)) if **e == FieldTy::Scalar(Scalar::U8)
            )
        })
        .map(|idx| PtRef(idx as u32))
}

fn pointee_walk(m: &Module, pt: PtId, i: usize) -> Result<(At, bool), String> {
    let p = m
        .pointees
        .get(pt.index())
        .ok_or_else(|| format!("a{i}: unknown pointee p{}", pt.0))?;
    match p {
        Pointee::Place(place) => Ok((stated(m, *place), false)),
        Pointee::Node(FieldTy::Inline(t)) => Ok((At::Declared(TypeId(t.0)), false)),
        Pointee::Node(FieldTy::Box(t)) => Ok((held(m, TypeId(t.0)), false)),
        Pointee::Node(f @ (FieldTy::Rc(_) | FieldTy::Arc(_) | FieldTy::Shared(_))) => {
            Ok((At::Node(f.clone()), false))
        }
        Pointee::Node(f) => Err(format!("a{i}: invalid node pointee {f:?}")),
        Pointee::Env(t) => Ok((At::Env(*t), false)),
        Pointee::Static(d) => match m.statics.get(d.index()) {
            Some(Static::Aggregate { ty, .. }) => Ok((held(m, *ty), true)),
            Some(Static::Computed {
                ty: FieldTy::Inline(t),
                ..
            }) => Ok((held(m, TypeId(t.0)), true)),
            Some(Static::Bytes { .. } | Static::Computed { .. }) => Ok((At::Static(*d), true)),
            None => Err(format!("a{i}: unknown static d{}", d.0)),
        },
        Pointee::Descriptor(g) => Ok((At::Descriptor(*g), true)),
        Pointee::Pack(g) => Ok((At::Pack(*g), true)),
        Pointee::Writer(_) => Err(format!("a{i}: a writer frame has no projectable storage")),
        Pointee::Storage(_) => Err(format!(
            "a{i}: a storage pointer is walked from its carrier"
        )),
        Pointee::Function(_) | Pointee::PackSlot(_) | Pointee::PackEntry(_) | Pointee::Token(_) => {
            Err(format!("a{i}: base pointer cannot be walked"))
        }
    }
}

pub(super) fn is_u64_handle(h: hirsel_core_layout::Handle) -> bool {
    use hirsel_core_layout::Handle as H;
    matches!(
        h,
        H::Capability | H::HostFile | H::Socket | H::Secret | H::Media
    )
}

pub(super) fn unwrap(m: &Module, at: At) -> At {
    unwrap_view(m, at).0
}

pub(super) fn unwrap_view(m: &Module, mut at: At) -> (At, bool, bool) {
    let mut view = false;
    let mut buffer = false;
    for _ in 0..=m.types.len() {
        let At::Declared(t) = at else { break };
        match m.types.get(t.index()) {
            Some(r) if matches!(r.repr, Repr::Own | Repr::Scoped) => match &r.body {
                RowBody::Record(fields) if fields.len() == 1 => {
                    view |= matches!(fields[0].ty, FieldTy::View(_));
                    buffer |= matches!(fields[0].ty, FieldTy::Mut(_));
                    at = field_at(m, &fields[0].ty);
                }
                _ => break,
            },
            _ => break,
        }
    }
    (at, view, buffer)
}

pub(super) fn agrees(m: &Module, at: &At, ty: PlaceTy) -> bool {
    let (walked, stated) = (unwrap(m, at.clone()), unwrap(m, stated(m, ty)));
    let pt_is = |pt: PtId, want: &Pointee| m.pointees.get(pt.index()) == Some(want);
    match (&walked, &stated) {
        _ if walked == stated => true,
        (At::MapEntry(k, v), At::Declared(t)) | (At::Declared(t), At::MapEntry(k, v)) => {
            m.types.get(t.index()).is_some_and(|r| {
                r.repr == Repr::Own
                    && matches!(
                        &r.body,
                        RowBody::Record(fs)
                            if fs.len() == 3
                                && fs[0].ty == FieldTy::Scalar(Scalar::U64)
                                && fs[1].ty == *k
                                && fs[2].ty == *v
                    )
            })
        }
        (At::Pointer(ft) | At::Counted(ft), At::Value(Ty::Ptr(pt))) => {
            pt_is(*pt, &Pointee::Node(ft.clone()))
        }
        (At::Field(FieldTy::Fn(g)), At::Value(Ty::Ptr(pt)))
        | (At::Value(Ty::Ptr(pt)), At::Field(FieldTy::Fn(g))) => {
            pt_is(*pt, &Pointee::Function(SigId(g.0)))
        }
        (At::Field(FieldTy::Descriptor(g)), At::Value(Ty::Ptr(pt)))
        | (At::Value(Ty::Ptr(pt)), At::Field(FieldTy::Descriptor(g))) => {
            pt_is(*pt, &Pointee::Descriptor(SigId(g.0)))
        }
        (At::Field(FieldTy::Code(g)), At::Value(Ty::Ptr(pt)))
        | (At::Value(Ty::Ptr(pt)), At::Field(FieldTy::Code(g))) => {
            pt_is(*pt, &Pointee::Pack(SigId(g.0)))
        }
        (At::Field(FieldTy::CodeSlot(g)), At::Value(Ty::Ptr(pt)))
        | (At::Value(Ty::Ptr(pt)), At::Field(FieldTy::CodeSlot(g))) => {
            pt_is(*pt, &Pointee::PackSlot(SigId(g.0)))
        }
        (At::Field(FieldTy::Dest), At::Value(Ty::Ptr(pt)))
        | (At::Value(Ty::Ptr(pt)), At::Field(FieldTy::Dest)) => {
            pt_is(*pt, &Pointee::Token(TokenKind::Dest))
        }
        (At::Field(FieldTy::Writer), At::Value(Ty::Ptr(pt)))
        | (At::Value(Ty::Ptr(pt)), At::Field(FieldTy::Writer)) => {
            pt_is(*pt, &Pointee::Token(TokenKind::Writer))
        }
        (At::Field(FieldTy::Handle(h)), At::Value(Ty::Ptr(pt)))
        | (At::Value(Ty::Ptr(pt)), At::Field(FieldTy::Handle(h)))
            if !is_u64_handle(*h) =>
        {
            pt_is(*pt, &Pointee::Token(TokenKind::Handle(*h)))
        }
        (At::Field(FieldTy::Handle(h)), At::Value(Ty::Scalar(Scalar::U64)))
        | (At::Value(Ty::Scalar(Scalar::U64)), At::Field(FieldTy::Handle(h)))
            if is_u64_handle(*h) =>
        {
            true
        }
        (At::Field(FieldTy::RegionRef(t)), At::Value(Ty::Ptr(pt))) => {
            pt_is(*pt, &Pointee::Place(PlaceTy::Declared(TypeId(t.0))))
        }
        (At::Declared(t), At::Value(v)) | (At::Value(v), At::Declared(t)) => m
            .types
            .get(t.index())
            .is_some_and(|r| r.carried == Carried::Value(*v)),
        _ => false,
    }
}

impl Ctx<'_> {
    pub(super) fn place(&self, a: AddressId) -> Result<PlaceTy, String> {
        let ty = self
            .b
            .addresses
            .get(a.index())
            .map(|a| a.ty)
            .ok_or_else(|| format!("a{} out of range", a.0))?;
        if let Some(Some(at)) = self.disagrees.get(a.index()) {
            let extra = match ty {
                PlaceTy::Declared(t) => self
                    .m
                    .types
                    .get(t.index())
                    .map(|r| format!(" ({})", r.name))
                    .unwrap_or_default(),
                PlaceTy::Value(_) => String::new(),
            };
            return Err(format!(
                "a{}: the address states {ty:?}{extra} where its place is {at}",
                a.0
            ));
        }
        Ok(ty)
    }
}

pub(super) fn disagreements(
    m: &Module,
    b: &Body,
    ats: &[Walked],
    out: &mut Vec<Option<String>>,
    scratch: &Debit<'_>,
) -> Result<(), super::Error> {
    scratch.reserve(out, ats.len())?;
    out.extend(ats.iter().zip(&b.addresses).map(|(w, a)| {
        let actual = w.carrier(m) == Some(CarrierAccess::Buffer);
        let declared = unwrap_view(m, stated(m, a.ty)).2;
        (actual != declared || !agrees(m, &w.at, a.ty)).then(|| describe(m, &w.at))
    }));
    Ok(())
}

pub(super) fn describe(m: &Module, at: &At) -> String {
    let row = |t: TypeRef| m.types.get(t.index()).map_or("?", |r| r.name.as_str());
    match at {
        At::Declared(t) => format!("a {}", row(TypeRef(t.0))),
        At::Pointer(FieldTy::Box(t) | FieldTy::Inline(t)) => {
            format!("a pointer to a {}", row(*t))
        }
        At::Counted(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => {
            format!("a counted pointer to a {}", row(*t))
        }
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
pub(super) fn walk(m: &Module, b: &Body) -> Result<Vec<Walked>, String> {
    let mut ats = Vec::new();
    for (i, a) in b.addresses.iter().enumerate() {
        address(m, b, &mut ats, i, a, |_, _, _| {})?;
    }
    Ok(ats)
}

pub(super) fn address(
    m: &Module,
    b: &Body,
    ats: &mut Vec<Walked>,
    i: usize,
    a: &AddressInfo,
    mut element: impl FnMut(ValueId, u64, &FieldTy),
) -> R {
    let steps = a.steps.get(&b.pools.steps).ok_or("steps out of pool")?;
    let Walked {
        mut at,
        mut readonly,
        mut counted,
        mut boxed,
        mut view,
        mut buffer,
        mut access,
    } = match a.base {
        AddressBase::Slot(s) => Walked {
            at: stated(m, b.slots[s.index()]),
            readonly: false,
            counted: Vec::new(),
            boxed: Vec::new(),
            view: false,
            buffer: false,
            access: Default::default(),
        },
        AddressBase::Address(x) => ats[x.index()].clone(),
        AddressBase::Value(v) => {
            let Ty::Ptr(pt) = b
                .values
                .get(v.index())
                .copied()
                .ok_or_else(|| format!("v{} out of range", v.0))?
            else {
                return Err(format!("a{i}: base is not a pointer"));
            };
            let (at, readonly) = pointee_walk(m, pt, i)?;
            Walked {
                at,
                readonly,
                counted: Vec::new(),
                boxed: Vec::new(),
                view: false,
                buffer: false,
                access: Default::default(),
            }
        }
    };
    for (k, s) in steps.iter().enumerate() {
        if matches!(at, At::Pack(_)) {
            return Err(format!("a{i}: pack handle accepts no steps"));
        }
        at = match *s {
            Step::Index(v) | Step::Element(v) | Step::Byte(v) => {
                let ty = b
                    .values
                    .get(v.index())
                    .ok_or_else(|| format!("v{} out of range", v.0))?;
                need(ty.int().is_some(), || {
                    format!("a{i}: index is not an integer")
                })?;
                match (*s, at) {
                    (Step::Byte(_), At::Storage(FieldTy::Seq(e)))
                        if *e == FieldTy::Scalar(Scalar::U8) =>
                    {
                        need(crate::ir::runtime_types::is_plain_place(m, a.ty), || {
                            format!("a{i}: byte step into non-plain place")
                        })?;
                        stated(m, a.ty)
                    }
                    (
                        Step::Byte(_),
                        At::StorageRegion {
                            form: FieldTy::Map(..),
                            region: 2,
                        },
                    ) => {
                        need(crate::ir::runtime_types::is_plain_place(m, a.ty), || {
                            format!("a{i}: byte step into non-plain place")
                        })?;
                        stated(m, a.ty)
                    }
                    (Step::Byte(_), At::Descriptor(_)) => {
                        return Err(format!("a{i}: byte step into a descriptor"));
                    }
                    (Step::Byte(_), At::Static(d))
                        if !matches!(m.statics.get(d.index()), Some(Static::Bytes { .. })) =>
                    {
                        return Err(format!("a{i}: byte step into a computed static"));
                    }
                    (Step::Byte(_), At::Static(_)) => {
                        need(crate::ir::runtime_types::is_plain_place(m, a.ty), || {
                            format!("a{i}: non-plain byte step into static or descriptor")
                        })?;
                        stated(m, a.ty)
                    }
                    (Step::Byte(_), At::Declared(_) | At::Array(..) | At::Value(Ty::Vector(_))) => {
                        need(crate::ir::runtime_types::is_plain_place(m, a.ty), || {
                            format!("a{i}: byte step into a non-plain place")
                        })?;
                        stated(m, a.ty)
                    }
                    (Step::Byte(_), _) => {
                        return Err(format!(
                            "a{i}: byte step into a word, carrier, or headed block"
                        ));
                    }
                    (Step::Index(_), At::Storage(FieldTy::Seq(e))) => field_at(m, &e),
                    (
                        Step::Index(_),
                        At::StorageRegion {
                            form: FieldTy::Columns(row),
                            region,
                        },
                    ) => {
                        let cols = hirsel_core_layout::columns(&m.types, &row);
                        let col = cols
                            .get(region as usize)
                            .ok_or_else(|| format!("a{i}: column region {region} out of range"))?;
                        field_at(m, col)
                    }
                    (
                        Step::Index(_),
                        At::StorageRegion {
                            form: FieldTy::Map(k, v),
                            region: 0,
                        },
                    ) => At::MapEntry(*k, *v),
                    (
                        Step::Index(_),
                        At::StorageRegion {
                            form: FieldTy::Map(..),
                            region: 1,
                        },
                    ) => At::Value(Ty::Scalar(Scalar::U64)),
                    (
                        Step::Index(_),
                        At::StorageRegion {
                            form: FieldTy::Map(..),
                            region: 2,
                        },
                    ) => At::Value(Ty::Scalar(Scalar::U8)),
                    (Step::Index(_), cur) => match unwrap(m, cur) {
                        At::Array(e, _) => field_at(m, &e),
                        _ => {
                            return Err(format!(
                                "a{i}: index step on a place that is no array or storage"
                            ));
                        }
                    },
                    (Step::Element(_), At::Array(e, len)) => {
                        element(v, len, &e);
                        field_at(m, &e)
                    }
                    _ => return Err(format!("a{i}: element step on a place that is no array")),
                }
            }
            Step::Seq(w) => {
                need(k + 1 == steps.len(), || {
                    format!("a{i}: a seq word must be the last step of a carrier")
                })?;
                let (carrier, is_view, is_buffer) = unwrap_view(m, at);
                view |= is_view;
                buffer |= is_buffer;
                access.shared |= view;
                let ok = match (w, &carrier, a.ty) {
                    (
                        SeqWord::Len | SeqWord::Cap,
                        At::Field(FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)),
                        PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                    ) => true,
                    (
                        SeqWord::Data,
                        At::Field(ft @ (FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..))),
                        PlaceTy::Value(Ty::Ptr(pt)),
                    ) => m.pointees.get(pt.index()) == Some(&Pointee::Storage(ft.clone())),
                    _ => false,
                };
                need(ok, || {
                    format!(
                        "a{i}: a seq word must be the last step of a carrier, typed as the word"
                    )
                })?;
                stated(m, a.ty)
            }
            Step::Deref => {
                let (ty, is_view, _) = unwrap_view(m, at);
                if matches!(
                    ty,
                    At::Field(FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..))
                ) {
                    access.carrier(view || is_view);
                } else if matches!(ty, At::Value(Ty::Ptr(_))) && view {
                    access.shared = true;
                } else {
                    access.holder();
                    view = false;
                    buffer = false;
                }
                match ty {
                    At::Pointer(FieldTy::Inline(t)) => {
                        counted.push(None);
                        boxed.push(false);
                        if m.types
                            .get(t.index())
                            .is_some_and(|r| r.repr == Repr::Region)
                        {
                            readonly = true;
                        }
                        At::Declared(TypeId(t.0))
                    }
                    At::Pointer(FieldTy::Box(t)) => {
                        counted.push(None);
                        boxed.push(true);
                        held(m, TypeId(t.0))
                    }
                    At::Counted(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => {
                        counted.push(Some(TypeId(t.0)));
                        boxed.push(false);
                        held(m, TypeId(t.0))
                    }
                    At::Field(ft @ (FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..))) => {
                        counted.push(None);
                        boxed.push(false);
                        At::Storage(ft)
                    }
                    At::Value(Ty::Ptr(pt)) => {
                        counted.push(None);
                        boxed.push(false);
                        let (next_at, next_ro) = pointee_walk(m, pt, i)?;
                        readonly |= next_ro;
                        next_at
                    }
                    _ => return Err(format!("a{i}: deref of a place that holds no pointer")),
                }
            }
            Step::Field(f) => match at {
                At::Declared(t) => {
                    let field = m
                        .types
                        .get(t.index())
                        .and_then(|r| r.fields(None))
                        .and_then(|fs| fs.get(f as usize))
                        .ok_or_else(|| format!("a{i}: t{} has no such field", t.0))?;
                    view |= matches!(field.ty, FieldTy::View(_));
                    buffer |= matches!(field.ty, FieldTy::Mut(_));
                    field_at(m, &field.ty)
                }
                At::Storage(FieldTy::Columns(row)) => {
                    let cols = hirsel_core_layout::columns(&m.types, &row);
                    need((f as usize) < cols.len(), || {
                        format!("a{i}: column region {f} out of range")
                    })?;
                    At::StorageRegion {
                        form: FieldTy::Columns(row),
                        region: f,
                    }
                }
                At::Storage(ft @ FieldTy::Map(..)) => {
                    need(f < 3, || {
                        format!("a{i}: map storage has only regions 0, 1, and 2")
                    })?;
                    At::StorageRegion {
                        form: ft,
                        region: f,
                    }
                }
                At::MapEntry(k, v) => match f {
                    0 => At::Value(Ty::Scalar(Scalar::U64)),
                    1 => field_at(m, &k),
                    2 => field_at(m, &v),
                    _ => return Err(format!("a{i}: map entry has only fields 0, 1, and 2")),
                },
                At::Node(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => match f {
                    0 => {
                        readonly = true;
                        At::Value(Ty::Scalar(Scalar::U64))
                    }
                    1 => held(m, TypeId(t.0)),
                    _ => return Err(format!("a{i}: counted node has only fields 0 and 1")),
                },
                At::Env(t) => match f {
                    1 => At::Declared(t),
                    _ => return Err(format!("a{i}: environment block payload is field 1")),
                },
                at if at.is_locator() => {
                    return Err(format!("a{i}: a locator has no projectable fields"));
                }
                At::Field(FieldTy::FrozenBytes) => match f {
                    0 => {
                        let pt = byte_storage_pt(m).ok_or_else(|| {
                            format!("a{i}: frozen bytes field 0 needs byte storage pointee")
                        })?;
                        At::Value(Ty::Ptr(pt))
                    }
                    1 | 2 => At::Value(Ty::Scalar(Scalar::U64)),
                    _ => return Err(format!("a{i}: frozen bytes has only fields 0, 1, and 2")),
                },
                _ => return Err(format!("a{i}: field step on a place with no declared row")),
            },
            Step::CaseField { case, field: f } => {
                let At::Declared(t) = at else {
                    return Err(format!("a{i}: field step on a place with no declared row"));
                };
                let field = m
                    .types
                    .get(t.index())
                    .and_then(|r| r.fields(Some(case)))
                    .and_then(|fs| fs.get(f as usize))
                    .ok_or_else(|| format!("a{i}: t{} has no such field", t.0))?;
                view |= matches!(field.ty, FieldTy::View(_));
                buffer |= matches!(field.ty, FieldTy::Mut(_));
                field_at(m, &field.ty)
            }
        };
    }
    ats.push(Walked {
        at,
        readonly,
        counted,
        boxed,
        view,
        buffer,
        access,
    });
    Ok(())
}

pub(super) fn check_byte_backing(
    place: AllocPlace,
    align: u64,
    edge: Option<&FieldTy>,
    overflow: Option<ValueId>,
) -> R {
    if place == AllocPlace::ConstantCharge {
        need(overflow.is_none(), || {
            "a byte literal has a fixed charge".into()
        })?;
    }
    if let Some(required) = match place {
        AllocPlace::PrivateBytes
        | AllocPlace::ByteHead
        | AllocPlace::ByteTail(_)
        | AllocPlace::ConstantCharge => Some(8),
        AllocPlace::FileBuffer | AllocPlace::FilePartner(_) => Some(4096),
        _ => None,
    } {
        need(
            align == required
                && matches!(edge, Some(FieldTy::Seq(item)) if **item == FieldTy::Scalar(Scalar::U8)),
            || format!("byte backing requires a {required}-aligned byte sequence"),
        )?;
    }
    Ok(())
}

pub(super) fn read(c: &mut Ctx, result: ValueId, address: AddressId, mode: ReadMode) -> R {
    c.def(result)?;
    let res_ty = c.ty(result)?;
    match mode {
        ReadMode::DescriptorCode => {
            let walked = c
                .ats
                .get(address.index())
                .ok_or_else(|| format!("a{} out of range", address.0))?;
            let At::Descriptor(g) = walked.at else {
                return Err(format!(
                    "a{}: descriptor_code requires a descriptor pointer",
                    address.0
                ));
            };
            let ok = match res_ty {
                Ty::Ptr(pt) => c.m.pointees.get(pt.index()) == Some(&Pointee::Function(g)),
                _ => false,
            };
            need(ok, || {
                format!(
                    "v{}: descriptor_code result must be ptr(fn g{})",
                    result.0, g.0
                )
            })
        }
        ReadMode::LocatorAt | ReadMode::LocatorWidth => {
            c.place(address)?;
            let at = unwrap(c.m, c.ats[address.index()].at.clone());
            need(at.is_locator(), || {
                format!(
                    "a{}: locator metadata requires a compact locator",
                    address.0
                )
            })?;
            c.is(result, Ty::Scalar(Scalar::U64))
        }
        ReadMode::PackEntry => {
            let walked = c
                .ats
                .get(address.index())
                .ok_or_else(|| format!("a{} out of range", address.0))?;
            let At::Pack(g) = walked.at else {
                return Err(format!(
                    "a{}: pack_entry requires a pack handle pointer",
                    address.0
                ));
            };
            let ok = match res_ty {
                Ty::Ptr(pt) => c.m.pointees.get(pt.index()) == Some(&Pointee::PackEntry(g)),
                _ => false,
            };
            need(ok, || {
                format!(
                    "v{}: pack_entry result must be ptr(pack_entry g{})",
                    result.0, g.0
                )
            })
        }
        ReadMode::Bits | ReadMode::Take => {
            let actual = c.place(address)?;
            need(actual == PlaceTy::Value(res_ty), || {
                format!(
                    "read type: a{} is {actual:?}, result v{} is {res_ty:?}",
                    address.0, result.0
                )
            })
        }
    }
}

pub(crate) struct ElementBound {
    pub index: ValueId,
    pub length: u64,
    pub scalar: Option<Scalar>,
}

pub(crate) fn inline_bounds(m: &Module, b: &Body) -> Vec<Vec<ElementBound>> {
    let mut ats = Vec::new();
    b.addresses
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let mut bounds = Vec::new();
            address(m, b, &mut ats, i, a, |index, length, element| {
                bounds.push(ElementBound {
                    index,
                    length,
                    scalar: match element {
                        FieldTy::Scalar(scalar) => Some(*scalar),
                        _ => None,
                    },
                });
            })
            .expect("checked address");
            bounds
        })
        .collect()
}

pub(super) fn check_allocation_place(c: &mut Ctx, place: AllocPlace) -> R {
    match place {
        AllocPlace::Region(v) => need(
            *c.ptr_pointee(v)? == Pointee::Token(TokenKind::Region),
            || "alloc region operand must be a region token".into(),
        )?,
        AllocPlace::Like(v) => need(
            matches!(
                c.ptr_pointee(v)?,
                Pointee::Node(_) | Pointee::Storage(_) | Pointee::Env(_)
            ),
            || "alloc like operand must be a block pointer".into(),
        )?,
        AllocPlace::ByteTail(v) | AllocPlace::FilePartner(v) => need(
            matches!(
                c.ptr_pointee(v)?,
                Pointee::Storage(FieldTy::Seq(elem)) if **elem == FieldTy::Scalar(Scalar::U8)
            ),
            || "byte backing partner must be byte storage".into(),
        )?,
        AllocPlace::LentFrame(addr) => {
            c.place(addr)?;
        }
        AllocPlace::Current
        | AllocPlace::PrivateBytes
        | AllocPlace::ByteHead
        | AllocPlace::ConstantCharge
        | AllocPlace::FileBuffer => {}
    }
    Ok(())
}
