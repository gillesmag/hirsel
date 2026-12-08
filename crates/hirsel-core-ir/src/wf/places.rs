//! An address's steps: each index is an integer, a carrier word is a leaf, and
//! a field step lands on a place whose declared row the walk from its root
//! knows, as both native engines walk it. A record field typed as a holder
//! (`arc t`, a box) is a counted or boxed pointer, not `t`'s row: a field of
//! the payload follows a `deref` step, or a place rooted at the payload itself.
//! Only a place that holds a pointer is dereferenced.
//!
//! Where a walk from a slot knows the place it reaches, an instruction that
//! relies on an address's stated type (a read, a store, a drop, a loan)
//! requires the two to agree ([`agrees`]). That catches producer mistakes; it
//! is not a boundary against a hostile producer. A `byte` or `index` step
//! takes its place from the address's stated type, even on a walk from a slot
//! (`slot s0 = u8`, `s0 index v : u64` stores 8 bytes into 1), and a walk from
//! a pointer value knows nothing of its pointee, so both are the producer's
//! word.

use super::{Ctx, R, need};
use crate::decode::Debit;
use crate::*;
use hirsel_core_layout::{Body as RowBody, Carried, FieldTy, Repr};

/// What the walk knows about the place an address prefix names.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum At {
    Declared(TypeId),
    /// A `Box(t)` or `Resource`/`Region` `Inline(t)` holder word.
    Pointer(FieldTy),
    /// An `Rc(t)`, `Arc(t)`, or `Shared(t)` counted holder word.
    Counted(FieldTy),
    /// A headed counted node (`Rc(t)`, `Arc(t)`, `Shared(t)`): field 0 = count, field 1 = payload.
    Node(FieldTy),
    /// A heap closure environment block for captures row `t`: field 0 = header, field 1 = `t`.
    Env(TypeId),
    /// Static data bytes (read-only).
    Static(StaticId),
    /// Static descriptor of signature `g` (read-only).
    Descriptor(SigId),
    /// `Code[F]` pack handle of signature `g` (read-only, `PackEntry` only).
    Pack(SigId),
    Array(FieldTy, u64),
    Value(Ty),
    /// A field form with no row of its own (a carrier, a handle, a callable).
    Field(FieldTy),
    /// Behind a `Storage` pointer value (last remaining untyped base until slice 5).
    Untyped,
}

/// An address's place, whether the walk to it is typed from its root, whether
/// the place is read-only, and, for each `deref` step from there in step order,
/// the counted node type it enters (`None` for a box, or a walk from a pointer value).
#[derive(Clone)]
pub(super) struct Walked {
    pub(super) at: At,
    pub(super) typed: bool,
    pub(super) readonly: bool,
    pub(super) counted: Vec<Option<TypeId>>,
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

fn field_at(m: &Module, f: &FieldTy) -> At {
    match f.projection_type(&m.types) {
        FieldTy::Inline(t) => held(m, TypeId(t.0)),
        FieldTy::RegionRef(t) => At::Pointer(FieldTy::Inline(*t)),
        FieldTy::Box(t) => At::Pointer(FieldTy::Box(*t)),
        FieldTy::Rc(t) => At::Counted(FieldTy::Rc(*t)),
        FieldTy::Arc(t) => At::Counted(FieldTy::Arc(*t)),
        FieldTy::Shared(t) => At::Counted(FieldTy::Shared(*t)),
        FieldTy::Array(e, n) => At::Array((**e).clone(), *n),
        FieldTy::Scalar(s) => At::Value(Ty::Scalar(*s)),
        FieldTy::Vector(v) => At::Value(Ty::Vector(*v)),
        FieldTy::Ptr(pt) => At::Value(Ty::Ptr(*pt)),
        other => At::Field(other.clone()),
    }
}

fn pointee_walk(m: &Module, pt: PtId, i: usize) -> Result<(At, bool, bool), String> {
    let p = m
        .pointees
        .get(pt.index())
        .ok_or_else(|| format!("a{i}: unknown pointee p{}", pt.0))?;
    match p {
        Pointee::Place(place) => Ok((stated(m, *place), true, false)),
        Pointee::Node(FieldTy::Inline(t)) => Ok((At::Declared(TypeId(t.0)), true, false)),
        Pointee::Node(FieldTy::Box(t)) => Ok((held(m, TypeId(t.0)), true, false)),
        Pointee::Node(f @ (FieldTy::Rc(_) | FieldTy::Arc(_) | FieldTy::Shared(_))) => {
            Ok((At::Node(f.clone()), true, false))
        }
        Pointee::Node(f) => Err(format!("a{i}: invalid node pointee {f:?}")),
        Pointee::Env(t) => Ok((At::Env(*t), true, false)),
        Pointee::Static(d) => match m.statics.get(d.index()) {
            Some(Static::Aggregate { ty, .. }) => Ok((held(m, *ty), true, true)),
            Some(Static::Computed {
                ty: FieldTy::Inline(t),
                ..
            }) => Ok((held(m, TypeId(t.0)), true, true)),
            Some(Static::Bytes { .. } | Static::Computed { .. }) => {
                Ok((At::Static(*d), true, true))
            }
            None => Err(format!("a{i}: unknown static d{}", d.0)),
        },
        Pointee::Descriptor(g) => Ok((At::Descriptor(*g), true, true)),
        Pointee::Pack(g) => Ok((At::Pack(*g), true, true)),
        Pointee::Storage(_) => Ok((At::Untyped, false, false)),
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

/// A place of a one-field own or scoped record is that field's place: the same
/// bytes, read and dropped the same way (`Box[T]` over a `box T` field,
/// `List[T]` over a `seq T`).
pub(super) fn unwrap(m: &Module, mut at: At) -> At {
    for _ in 0..=m.types.len() {
        let At::Declared(t) = at else { break };
        match m.types.get(t.index()) {
            Some(r) if matches!(r.repr, Repr::Own | Repr::Scoped) => match &r.body {
                RowBody::Record(fields) if fields.len() == 1 => at = field_at(m, &fields[0].ty),
                _ => break,
            },
            _ => break,
        }
    }
    at
}

/// Whether a place the walk reached may be used as `ty`: the same place after
/// [`unwrap`]; a pointer word at its exact pointee (§3.4); a u64 handle word as
/// `u64`; or a row carried as one scalar/pointer word as that exact word.
pub(super) fn agrees(m: &Module, at: &At, ty: PlaceTy) -> bool {
    let (walked, stated) = (unwrap(m, at.clone()), unwrap(m, stated(m, ty)));
    let pt_is = |pt: PtId, want: &Pointee| m.pointees.get(pt.index()) == Some(want);
    match (&walked, &stated) {
        (At::Untyped, _) => true,
        _ if walked == stated => true,
        (At::Pointer(ft) | At::Counted(ft), At::Value(Ty::Ptr(pt))) => {
            pt_is(*pt, &Pointee::Node(ft.clone()))
        }
        (At::Field(FieldTy::Fn(g)), At::Value(Ty::Ptr(pt))) => {
            pt_is(*pt, &Pointee::Function(SigId(g.0)))
        }
        (At::Field(FieldTy::Descriptor(g)), At::Value(Ty::Ptr(pt))) => {
            pt_is(*pt, &Pointee::Descriptor(SigId(g.0)))
        }
        (At::Field(FieldTy::Code(g)), At::Value(Ty::Ptr(pt))) => {
            pt_is(*pt, &Pointee::Pack(SigId(g.0)))
        }
        (At::Field(FieldTy::CodeSlot(g)), At::Value(Ty::Ptr(pt))) => {
            pt_is(*pt, &Pointee::PackSlot(SigId(g.0)))
        }
        (At::Field(FieldTy::Dest), At::Value(Ty::Ptr(pt))) => {
            pt_is(*pt, &Pointee::Token(TokenKind::Dest))
        }
        (At::Field(FieldTy::Writer), At::Value(Ty::Ptr(pt))) => {
            pt_is(*pt, &Pointee::Token(TokenKind::Writer))
        }
        (At::Field(FieldTy::Handle(h)), At::Value(Ty::Ptr(pt))) if !is_u64_handle(*h) => {
            pt_is(*pt, &Pointee::Token(TokenKind::Handle(*h)))
        }
        (At::Field(FieldTy::Handle(h)), At::Value(Ty::Scalar(Scalar::U64)))
            if is_u64_handle(*h) =>
        {
            true
        }
        (At::Field(FieldTy::RegionRef(t)), At::Value(Ty::Ptr(pt))) => {
            pt_is(*pt, &Pointee::Place(PlaceTy::Declared(TypeId(t.0))))
        }
        (At::Declared(t), At::Value(v)) => m
            .types
            .get(t.index())
            .is_some_and(|r| r.carried == Carried::Value(*v)),
        _ => false,
    }
}

impl Ctx<'_> {
    /// The type an instruction may rely on address `a` to name.
    pub(super) fn place(&self, a: AddressId) -> Result<PlaceTy, String> {
        let ty = self.range(a)?;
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
    /// Address `a`'s stated type, for an instruction that takes only its bytes
    /// (`address`, `pointer`, a `copy` of a stated length).
    pub(super) fn range(&self, a: AddressId) -> Result<PlaceTy, String> {
        self.b
            .addresses
            .get(a.index())
            .map(|a| a.ty)
            .ok_or_else(|| format!("a{} out of range", a.0))
    }
}

/// Each address's [`describe`]d place where its walk is typed and its stated
/// type disagrees ([`agrees`]), else `None`.
pub(super) fn disagreements(
    m: &Module,
    b: &Body,
    ats: &[Walked],
    out: &mut Vec<Option<String>>,
    scratch: &Debit<'_>,
) -> Result<(), super::Error> {
    scratch.reserve(out, ats.len())?;
    out.extend(
        ats.iter()
            .zip(&b.addresses)
            .map(|(w, a)| (w.typed && !agrees(m, &w.at, a.ty)).then(|| describe(m, &w.at))),
    );
    Ok(())
}

/// The place `at` names, for a refusal.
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

/// Check address `i`'s steps and record what its place is in `ats[i]`; every
/// base address precedes it (checked by the caller).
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
        mut typed,
        mut readonly,
        mut counted,
    } = match a.base {
        AddressBase::Slot(s) => Walked {
            at: stated(m, b.slots[s.index()]),
            typed: true,
            readonly: false,
            counted: Vec::new(),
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
            let (at, typed, readonly) = pointee_walk(m, pt, i)?;
            Walked {
                at,
                typed,
                readonly,
                counted: Vec::new(),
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
                    // Raw storage the producer lays out: never a scalar or a
                    // pointer word, whose bytes beyond would be another place.
                    // A vector place is contiguous plain scalar lanes in memory.
                    (
                        Step::Byte(_),
                        At::Value(Ty::Scalar(_) | Ty::Ptr(_))
                        | At::Pointer(_)
                        | At::Counted(_)
                        | At::Node(_)
                        | At::Env(_),
                    ) => {
                        return Err(format!("a{i}: byte step into a word or headed block"));
                    }
                    (Step::Byte(_), At::Static(_) | At::Descriptor(_)) => {
                        need(crate::ir::runtime_types::is_plain_place(m, a.ty), || {
                            format!("a{i}: non-plain byte step into static or descriptor")
                        })?;
                        stated(m, a.ty)
                    }
                    (Step::Index(_), At::Static(_) | At::Descriptor(_)) => {
                        return Err(format!("a{i}: index step into static or descriptor"));
                    }
                    (Step::Byte(_) | Step::Index(_), _) => stated(m, a.ty),
                    (_, At::Array(e, len)) => {
                        element(v, len, &e);
                        field_at(m, &e)
                    }
                    _ => return Err(format!("a{i}: element step on a place that is no array")),
                }
            }
            // FORM #113: a carrier word is a leaf of its word's type.
            Step::Seq(w) => {
                need(k + 1 == steps.len(), || {
                    format!("a{i}: a seq word must be the last step of a carrier")
                })?;
                let carrier = unwrap(m, at);
                let ok = match (w, &carrier, a.ty) {
                    (
                        SeqWord::Len | SeqWord::Cap,
                        At::Untyped
                        | At::Field(FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)),
                        PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                    ) => true,
                    (
                        SeqWord::Data,
                        At::Field(ft @ (FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..))),
                        PlaceTy::Value(Ty::Ptr(pt)),
                    ) => m.pointees.get(pt.index()) == Some(&Pointee::Storage(ft.clone())),
                    (SeqWord::Data, At::Untyped, PlaceTy::Value(Ty::Ptr(pt))) => {
                        matches!(m.pointees.get(pt.index()), Some(Pointee::Storage(_)))
                    }
                    _ => false,
                };
                need(ok, || {
                    format!(
                        "a{i}: a seq word must be the last step of a carrier, typed as the word"
                    )
                })?;
                stated(m, a.ty)
            }
            Step::Deref => match at {
                At::Pointer(FieldTy::Inline(t)) => {
                    counted.push(None);
                    At::Declared(TypeId(t.0))
                }
                At::Pointer(FieldTy::Box(t)) => {
                    counted.push(None);
                    held(m, TypeId(t.0))
                }
                At::Counted(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => {
                    counted.push(Some(TypeId(t.0)));
                    held(m, TypeId(t.0))
                }
                At::Value(Ty::Ptr(pt)) => {
                    counted.push(None);
                    let (next_at, next_typed, next_ro) = pointee_walk(m, pt, i)?;
                    typed = next_typed;
                    readonly |= next_ro;
                    next_at
                }
                At::Untyped => {
                    counted.push(None);
                    At::Untyped
                }
                _ => return Err(format!("a{i}: deref of a place that holds no pointer")),
            },
            Step::Field(f) => match at {
                At::Declared(t) => {
                    let field = m
                        .types
                        .get(t.index())
                        .and_then(|r| r.fields(None))
                        .and_then(|fs| fs.get(f as usize))
                        .ok_or_else(|| format!("a{i}: t{} has no such field", t.0))?;
                    if matches!(field.ty, FieldTy::RegionRef(_)) {
                        readonly = true;
                    }
                    field_at(m, &field.ty)
                }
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
                if matches!(field.ty, FieldTy::RegionRef(_)) {
                    readonly = true;
                }
                field_at(m, &field.ty)
            }
        };
    }
    // Behind a storage pointer the stated type is the producer's until slice 5.
    if at == At::Untyped {
        at = match a.ty {
            PlaceTy::Declared(t) => At::Declared(t),
            PlaceTy::Value(v) => At::Value(v),
        };
        ats.push(Walked {
            at,
            typed: false,
            readonly,
            counted,
        });
    } else {
        ats.push(Walked {
            at,
            typed,
            readonly,
            counted,
        });
    }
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

/// Each checked element projection and the length supplied by its declared array type.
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
            c.range(addr)?;
        }
        AllocPlace::Current
        | AllocPlace::PrivateBytes
        | AllocPlace::ByteHead
        | AllocPlace::ConstantCharge
        | AllocPlace::FileBuffer => {}
    }
    Ok(())
}
