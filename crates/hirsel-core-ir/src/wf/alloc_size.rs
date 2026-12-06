//! A fixed-size block holds what its kind says it holds: an `alloc` of a box,
//! counted node or environment states a `size` and `align` that cover the
//! payload's checked layout. Engines lay the payload over the block and write
//! it through `deref` and field steps, so a smaller block would be overrun.
//! The size is a constant the check evaluates (a `const`, a layout constant,
//! or a checked sum or product of them); a runtime size is refused.

use super::{Error, need};
use crate::decode::Debit;
use crate::*;
use hirsel_core_layout::{FieldTy, Layout, RecipeRow};
use std::collections::HashMap;

/// The instruction defining each value [`constant`] may fold.
type Defs = HashMap<ValueId, usize>;

/// Every fixed-size `alloc` in `b` against the layouts of `m`.
pub(super) fn check(
    m: &Module,
    b: &Body,
    recipes: &[RecipeRow],
    budget: &Debit<'_>,
) -> Result<(), Error> {
    let scratch = budget.scratch();
    let mut defs = None;
    for inst in &b.insts {
        let Inst::Alloc {
            ref kind,
            size,
            align,
            ..
        } = *inst
        else {
            continue;
        };
        let Some((need_size, need_align)) = needs(m, recipes, kind) else {
            continue;
        };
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
    Ok(())
}

/// The bytes and alignment a fixed-size block of `kind` needs, or `None` for
/// a block whose size the producer computes at run time (a sequence, map or
/// frozen bytes) or that names no row (a resource, a region block).
fn needs(m: &Module, recipes: &[RecipeRow], kind: &AllocKind) -> Option<(u64, u64)> {
    let align = |t: TypeId| match &recipes.get(t.index())?.layout {
        Layout::Fixed(f) => Some(f.align),
        Layout::Compact(_) => Some(1),
    };
    let held = |t: TypeId| {
        recipes.get(t.index())?;
        Some(LayoutQuery::HeldSize(t).native(&m.types, recipes))
    };
    match kind {
        AllocKind::Own { edge } => match **edge {
            FieldTy::Box(t) => Some((held(TypeId(t.0))?, align(TypeId(t.0))?)),
            // The count word at 0, the payload at 8.
            FieldTy::Rc(t) | FieldTy::Arc(t) => Some((
                held(TypeId(t.0))?.checked_add(8)?,
                align(TypeId(t.0))?.max(8),
            )),
            _ => None,
        },
        // The descriptor word at 0, the captures from 8.
        AllocKind::Environment { ty } => {
            let t = TypeId(ty.0);
            let Layout::Fixed(f) = &recipes.get(t.index())?.layout else {
                return Some((u64::MAX, 8));
            };
            Some((f.size.checked_add(8)?, f.align.max(8)))
        }
        AllocKind::Region | AllocKind::Resource { .. } => None,
    }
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
            let mut known = true;
            query.clone().map_types(|t| {
                known &= recipes.get(t.index()).is_some();
                t
            });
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
