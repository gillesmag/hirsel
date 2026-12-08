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
    Pointer(TypeId),
    Counted(TypeId),
    Array(FieldTy, u64),
    Value(Ty),
    /// A field form with no row of its own (a carrier, a handle, a callable).
    Field(FieldTy),
    /// Behind a pointer value: the address's stated type is all there is.
    Untyped,
}

/// An address's place, whether the walk to it is typed from its root, and, for
/// each `deref` step from there in step order, the counted node type it enters
/// (`None` for a box, or a walk from a pointer value).
#[derive(Clone)]
pub(super) struct Walked {
    pub(super) at: At,
    pub(super) typed: bool,
    pub(super) counted: Vec<Option<TypeId>>,
}

fn held(m: &Module, t: TypeId) -> At {
    match m.types.get(t.index()).map(|r| &r.repr) {
        Some(Repr::Resource | Repr::Region) => At::Pointer(t),
        _ => At::Declared(t),
    }
}

fn stated(m: &Module, p: PlaceTy) -> At {
    match p {
        PlaceTy::Declared(t) => held(m, t),
        PlaceTy::Value(v) => At::Value(v),
    }
}

fn field_at(m: &Module, f: &FieldTy) -> At {
    match f.projection_type(&m.types) {
        FieldTy::Inline(t) => held(m, TypeId(t.0)),
        FieldTy::Box(t) => At::Pointer(TypeId(t.0)),
        FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => At::Counted(TypeId(t.0)),
        FieldTy::Array(e, n) => At::Array((**e).clone(), *n),
        FieldTy::Scalar(s) => At::Value(Ty::Scalar(*s)),
        FieldTy::Vector(v) => At::Value(Ty::Vector(*v)),
        FieldTy::Fn(_) => At::Value(Ty::Ptr),
        other => At::Field(other.clone()),
    }
}

/// A place of a one-field own record is that field's place: the same bytes,
/// read and dropped the same way (`Box[T]` over a `box T` field, `List[T]`
/// over a `seq T`).
fn unwrap(m: &Module, mut at: At) -> At {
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

/// Whether a place the walk reached may be used as `ty`: the same place
/// after [`unwrap`]; a holder's pointer word, or a callable's code word, as
/// `ptr`; a handle's word (opaque to CoreIR) as `ptr` or `u64`; or a row carried as one scalar word (an
/// enumeration's tag, FORM #78) as that word.
pub(super) fn agrees(m: &Module, at: &At, ty: PlaceTy) -> bool {
    let (walked, stated) = (unwrap(m, at.clone()), unwrap(m, stated(m, ty)));
    match (&walked, &stated) {
        (At::Untyped, _) => true,
        _ if walked == stated => true,
        (At::Pointer(_) | At::Counted(_), At::Value(Ty::Ptr)) => true,
        (
            At::Field(FieldTy::Handle(_) | FieldTy::Code(_)),
            At::Value(Ty::Ptr | Ty::Scalar(Scalar::U64)),
        ) => true,
        // A callable's first word is its code; a Dest or Writer is a pointer word.
        (
            At::Field(FieldTy::OwnFn(_) | FieldTy::ScopedFn(_) | FieldTy::Dest | FieldTy::Writer),
            At::Value(Ty::Ptr),
        ) => true,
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
            return Err(format!(
                "a{}: the address states {ty:?} where its place is {at}",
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
    let row = |t: &TypeId| m.types.get(t.index()).map_or("?", |r| r.name.as_str());
    match at {
        At::Declared(t) => format!("a {}", row(t)),
        At::Pointer(t) => format!("a pointer to a {}", row(t)),
        At::Counted(t) => format!("a counted pointer to a {}", row(t)),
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
        typed,
        mut counted,
    } = match a.base {
        AddressBase::Slot(s) => Walked {
            at: stated(m, b.slots[s.index()]),
            typed: true,
            counted: Vec::new(),
        },
        AddressBase::Address(x) => ats[x.index()].clone(),
        AddressBase::Value(_) => Walked {
            at: At::Untyped,
            typed: false,
            counted: Vec::new(),
        },
    };
    for (k, s) in steps.iter().enumerate() {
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
                        At::Value(Ty::Scalar(_) | Ty::Ptr) | At::Pointer(_) | At::Counted(_),
                    ) => {
                        return Err(format!("a{i}: byte step into a word"));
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
                need(
                    k + 1 == steps.len()
                        && a.ty == PlaceTy::Value(w.ty())
                        && matches!(unwrap(m, at), At::Untyped | At::Field(FieldTy::Seq(_))),
                    || {
                        format!(
                            "a{i}: a seq word must be the last step of a carrier, typed as the word"
                        )
                    },
                )?;
                At::Value(w.ty())
            }
            Step::Deref => match at {
                At::Pointer(t) => {
                    counted.push(None);
                    At::Declared(t)
                }
                At::Counted(t) => {
                    counted.push(Some(t));
                    held(m, t)
                }
                At::Untyped => {
                    counted.push(None);
                    At::Untyped
                }
                _ => return Err(format!("a{i}: deref of a place that holds no pointer")),
            },
            Step::Field(f) | Step::CaseField { field: f, .. } => {
                let case = match *s {
                    Step::CaseField { case, .. } => Some(case),
                    _ => None,
                };
                let At::Declared(t) = at else {
                    return Err(format!("a{i}: field step on a place with no declared row"));
                };
                let field = m
                    .types
                    .get(t.index())
                    .and_then(|r| r.fields(case))
                    .and_then(|fs| fs.get(f as usize))
                    .ok_or_else(|| format!("a{i}: t{} has no such field", t.0))?;
                field_at(m, &field.ty)
            }
        };
    }
    // Behind a pointer the stated type is the producer's; a field step of the
    // next address continues from the row it names.
    if at == At::Untyped {
        at = match a.ty {
            PlaceTy::Declared(t) => At::Declared(t),
            PlaceTy::Value(v) => At::Value(v),
        };
        ats.push(Walked {
            at,
            typed: false,
            counted,
        });
    } else {
        ats.push(Walked { at, typed, counted });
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
        AllocPlace::ByteHead | AllocPlace::ByteTail(_) | AllocPlace::ConstantCharge => Some(8),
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
    if matches!(mode, ReadMode::DescriptorCode | ReadMode::ClosureCode) {
        c.is(result, Ty::Ptr)?;
    }
    need(c.place(address)? == PlaceTy::Value(c.ty(result)?), || {
        "read type".into()
    })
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
