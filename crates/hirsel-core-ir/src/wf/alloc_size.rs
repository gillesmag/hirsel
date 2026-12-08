//! A block holds what its kind says it holds. A carrier's storage (`seq`,
//! `columns`, `map`) states its capacity, and the engine sizes the block from
//! it (`hirsel_core_layout::storage`). A box, counted node, environment or
//! resource states a `size` and `align` that cover its row's checked layout:
//! engines lay the payload over the block and write it through `deref` and
//! field steps, so a smaller block would be overrun. That size is a constant
//! the check evaluates (a `const`, a layout constant, or a checked sum or
//! product of them); a runtime size is refused. A region blob and a frozen
//! literal's tag state plain bytes: the blob is byte storage, and the tag is
//! no block.

use super::{Error, need};
use crate::decode::Debit;
use crate::*;
use hirsel_core_layout::{FieldTy, Layout, RecipeRow};
use std::collections::HashMap;

/// The instruction defining each value [`constant`] may fold.
type Defs = HashMap<ValueId, usize>;

/// What an `alloc` of a kind states its size by.
enum Sized {
    /// A capacity: the engine derives the bytes.
    Capacity,
    /// A constant byte count of at least this many bytes, and an alignment.
    Fixed(u64, u64),
    /// Plain bytes, unchecked: a region blob or a tag.
    Bytes,
}

/// Every `alloc` in `b` against the layouts of `m`.
pub(super) fn check(
    m: &Module,
    b: &Body,
    recipes: &[RecipeRow],
    budget: &Debit<'_>,
) -> Result<(), Error> {
    let scratch = budget.scratch();
    let mut defs = None;
    for inst in &b.insts {
        match *inst {
            Inst::Alloc {
                ref kind,
                place,
                size,
                align,
                ..
            } => {
                if let AllocPlace::LentFrame(storage) = place {
                    check_frame_slot(
                        m,
                        b,
                        recipes,
                        storage,
                        hirsel_core_layout::FRAME_LIST_BYTES
                            + hirsel_core_layout::FRAME_LIST_LINK_BYTES,
                    )
                    .map_err(Error::Invalid)?;
                    if let AllocKind::Own { edge } = kind
                        && let FieldTy::Seq(elem) = edge.as_ref()
                    {
                        need(crate::ir::runtime_types::is_plain_field(m, elem, 0), || {
                            "lent frame storage requires a plain element type".into()
                        })
                        .map_err(Error::Invalid)?;
                    }
                }
                let sized = sized(m, recipes, kind).map_err(Error::Invalid)?;
                let (need_size, need_align) = match (sized, size) {
                    (Sized::Capacity, AllocSize::Capacity(_))
                    | (Sized::Bytes, AllocSize::Bytes(_)) => {
                        continue;
                    }
                    (Sized::Fixed(s, a), AllocSize::Bytes(_)) => (s, a),
                    (Sized::Capacity, AllocSize::Bytes(_)) => {
                        return Err(Error::Invalid(format!(
                            "alloc {kind:?}: a carrier's storage states its capacity, not bytes"
                        )));
                    }
                    (_, AllocSize::Capacity(_)) => {
                        return Err(Error::Invalid(format!(
                            "alloc {kind:?}: only a carrier's storage states a capacity"
                        )));
                    }
                };
                let size = size.value();
                let defs = match &mut defs {
                    Some(defs) => defs,
                    None => {
                        scratch.allocation::<(ValueId, usize)>(b.insts.len().saturating_mul(2))?;
                        let folded = b.insts.iter().enumerate().filter_map(|(i, x)| match *x {
                            Inst::Const { result, .. }
                            | Inst::LayoutConst { result, .. }
                            | Inst::IntArith { result, .. }
                            | Inst::Binary { result, .. } => Some((result, i)),
                            _ => None,
                        });
                        defs.insert(folded.collect())
                    }
                };
                let got = constant(m, b, defs, recipes, size, 0);
                need(
                    got.is_some_and(|s| s >= need_size) && align >= need_align,
                    || {
                        format!(
                            "alloc {kind:?}: size {} align {align} does not cover its {need_size} bytes \
                         aligned to {need_align}",
                            got.map_or_else(
                                || format!("v{} (not a constant)", size.0),
                                |s| s.to_string()
                            )
                        )
                    },
                )
                .map_err(Error::Invalid)?;
            }
            Inst::Carrier { to, kind } => {
                check_carrier_layout(m, b, recipes, to, kind).map_err(Error::Invalid)?;
            }
            _ => continue,
        }
    }
    Ok(())
}

fn check_frame_slot(
    m: &Module,
    b: &Body,
    recipes: &[RecipeRow],
    storage: AddressId,
    min_bytes: u64,
) -> Result<(), String> {
    let info = b
        .addresses
        .get(storage.index())
        .ok_or_else(|| format!("a{} out of range", storage.0))?;
    let AddressBase::Slot(slot) = info.base else {
        return Err(format!(
            "a{}: frame storage must name a local slot",
            storage.0
        ));
    };
    need(info.steps.len == 0, || {
        format!("a{}: frame storage must name a whole slot", storage.0)
    })?;
    let slot_ty = b.slots[slot.index()];
    need(crate::ir::runtime_types::is_plain_place(m, slot_ty), || {
        format!("a{}: frame storage slot must have a plain type", storage.0)
    })?;
    let size = match slot_ty {
        PlaceTy::Declared(t) => match &recipes.get(t.index()).ok_or("unknown type")?.layout {
            Layout::Fixed(f) => f.size,
            Layout::Compact(_) => {
                return Err(format!(
                    "a{}: frame storage slot must have fixed layout",
                    storage.0
                ));
            }
        },
        PlaceTy::Value(Ty::Scalar(s)) => s.size(),
        PlaceTy::Value(Ty::Vector(v)) => v.size(),
        PlaceTy::Value(Ty::Ptr(_)) => 0,
    };
    need(size >= min_bytes, || {
        format!(
            "a{}: frame storage slot size {size} is smaller than {min_bytes} bytes",
            storage.0
        )
    })
}

fn check_carrier_layout(
    m: &Module,
    b: &Body,
    recipes: &[RecipeRow],
    to: AddressId,
    kind: CarrierKind,
) -> Result<(), String> {
    match kind {
        CarrierKind::Frame { storage, .. } => {
            check_frame_slot(m, b, recipes, storage, hirsel_core_layout::FRAME_LIST_BYTES)?;
            let to_ty = b.addresses[to.index()].ty;
            let super::places::At::Field(FieldTy::Seq(elem)) =
                super::places::unwrap(m, super::places::stated(m, to_ty))
            else {
                return Err(format!(
                    "a{}: carrier frame requires a sequence place",
                    to.0
                ));
            };
            need(
                crate::ir::runtime_types::is_plain_field(m, &elem, 0),
                || format!("a{}: carrier frame requires a plain element type", to.0),
            )?;
        }
        CarrierKind::Static { data, len } => {
            let to_ty = b.addresses[to.index()].ty;
            let super::places::At::Field(FieldTy::Seq(elem)) =
                super::places::unwrap(m, super::places::stated(m, to_ty))
            else {
                return Err(format!(
                    "a{}: carrier static requires a sequence place",
                    to.0
                ));
            };
            let bytes = m
                .statics
                .get(data.index())
                .and_then(Static::literal_bytes)
                .ok_or_else(|| format!("d{}: carrier static requires literal bytes", data.0))?;
            let stride = hirsel_core_layout::PhysicalLayout::Native64
                .held_size(&m.types, recipes, hirsel_core_layout::Repr::Own, &elem)
                .0;
            let need_bytes = len
                .checked_mul(stride)
                .ok_or_else(|| format!("a{}: carrier static byte length overflows", to.0))?;
            need(need_bytes <= bytes.len() as u64, || {
                format!(
                    "a{}: carrier static needs {need_bytes} bytes but d{} has {}",
                    to.0,
                    data.0,
                    bytes.len()
                )
            })?;
        }
        _ => {}
    }
    Ok(())
}

/// How a block of `kind` is sized. A fixed block whose row has no checked
/// layout yet is left to the checks that refuse the row.
fn sized(m: &Module, recipes: &[RecipeRow], kind: &AllocKind) -> Result<Sized, String> {
    let fixed = |t: TypeId| match &recipes.get(t.index())?.layout {
        Layout::Fixed(f) => Some((f.size, f.align)),
        Layout::Compact(_) => None,
    };
    let align = |t: TypeId| match &recipes.get(t.index())?.layout {
        Layout::Fixed(f) => Some(f.align),
        Layout::Compact(_) => Some(1),
    };
    let held = |t: TypeId| {
        recipes.get(t.index())?;
        Some(LayoutQuery::HeldSize(t).native(&m.types, recipes))
    };
    let or_bytes = |s: Option<(u64, u64)>| s.map_or(Sized::Bytes, |(s, a)| Sized::Fixed(s, a));
    Ok(match kind {
        AllocKind::Own { edge } => match **edge {
            FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => Sized::Capacity,
            FieldTy::Box(t) => or_bytes(held(TypeId(t.0)).zip(align(TypeId(t.0)))),
            // The count word at 0, the payload at 8.
            FieldTy::Rc(t) | FieldTy::Arc(t) => or_bytes((|| {
                Some((
                    held(TypeId(t.0))?.checked_add(8)?,
                    align(TypeId(t.0))?.max(8),
                ))
            })()),
            // The engine returns a tag, not a block.
            FieldTy::FrozenBytes => Sized::Bytes,
            ref edge => {
                return Err(format!(
                    "allocation edge {edge:?} is not an own block's edge"
                ));
            }
        },
        // The descriptor word at 0, the captures from 8.
        AllocKind::Environment { ty } => {
            let t = TypeId(ty.0);
            match &recipes.get(t.index()).map(|r| &r.layout) {
                Some(Layout::Fixed(f)) => {
                    or_bytes(f.size.checked_add(8).map(|s| (s, f.align.max(8))))
                }
                Some(Layout::Compact(_)) => Sized::Fixed(u64::MAX, 8),
                None => Sized::Bytes,
            }
        }
        AllocKind::Resource { grant, ty } => {
            let t = TypeId(ty.0);
            let row = m
                .types
                .get(t.index())
                .ok_or_else(|| format!("resource row {ty:?} is out of range"))?;
            if row.repr != hirsel_core_layout::Repr::Resource || row.grant != *grant {
                return Err(format!(
                    "resource row {ty:?} is no resource of grant {grant}"
                ));
            }
            or_bytes(fixed(t))
        }
        // Byte storage of a run-time length: its walks are byte walks.
        AllocKind::Region => Sized::Bytes,
    })
}

/// The value `v` when the body computes it from constants alone.
fn constant(
    m: &Module,
    b: &Body,
    defs: &Defs,
    recipes: &[RecipeRow],
    v: ValueId,
    depth: u32,
) -> Option<u64> {
    const DEPTH: u32 = 8;
    if depth > DEPTH {
        return None;
    }
    let def = &b.insts[*defs.get(&v)?];
    let operand = |x| constant(m, b, defs, recipes, x, depth + 1);
    match *def {
        Inst::Const { bits, .. } => Some(bits),
        Inst::LayoutConst { ref query, .. } => {
            struct Check {
                len: usize,
                ok: bool,
            }
            impl hirsel_core_layout::RefMap for Check {
                fn ty(&mut self, t: hirsel_core_layout::TypeRef) -> hirsel_core_layout::TypeRef {
                    self.ok &= t.index() < self.len;
                    t
                }
                fn sig(&mut self, s: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
                    s
                }
                fn pointee(&mut self, p: hirsel_core_layout::PtRef) -> hirsel_core_layout::PtRef {
                    p
                }
            }
            let mut check = Check {
                len: recipes.len(),
                ok: true,
            };
            query.clone().map_refs(&mut check);
            let known = check.ok;
            let fixed = |t: TypeId| matches!(recipes[t.index()].layout, Layout::Fixed(_));
            match *query {
                LayoutQuery::Target => None,
                LayoutQuery::BlockSize { ty, .. } if known && !fixed(ty) => None,
                _ if known => Some(query.native(&m.types, recipes)),
                _ => None,
            }
        }
        Inst::IntArith {
            op, left, right, ..
        } => {
            let (l, r) = (operand(left)?, operand(right)?);
            match op {
                ArithOp::Add => l.checked_add(r),
                ArithOp::Mul => l.checked_mul(r),
                _ => None,
            }
        }
        Inst::Binary {
            op: BinaryOp::BitAnd,
            left,
            right,
            ..
        } => Some(operand(left)? & operand(right)?),
        _ => None,
    }
}
