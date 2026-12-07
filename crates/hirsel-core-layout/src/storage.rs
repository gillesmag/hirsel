//! The bytes of a carrier form's storage block for a capacity: the one rule an
//! `alloc .. capacity c` and a `grow` are sized by. The engines lower it
//! through [`Arith`] and the evaluator runs it on `u64`, so a module never
//! states a block's size apart from the capacity it holds. Every step
//! saturates: a size past the address space fails at the allocator, never
//! wraps into a small block.

use crate::map_index::{
    GROUP_WIDTH, HEADER_BYTES, MAX_CAPACITY, NARROW_GROUP_BYTES, WIDE_CAPACITY, WIDE_GROUP_BYTES,
};
use crate::{Body, Field, FieldTy, PhysicalLayout, RecipeRow, Repr, Row, TypeRef, columns};

/// How a carrier form's storage bytes follow from its capacity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StorageBytes {
    /// `seq e`: `capacity × stride(e)`.
    Seq { stride: u64 },
    /// `columns t`: each column's `capacity × stride`, rounded up to 8, in
    /// field order ([`crate::column_strides`]).
    Columns { strides: Vec<u64> },
    /// `map k v`: `capacity` entries, then the index header and its groups
    /// (docs/implementation/map-index.md; [`crate::map_index::IndexLayout`]).
    Map { entry: u64 },
}

/// The integer operations [`StorageBytes::lower`] needs, all on `u64`.
pub trait Arith {
    type V: Clone;
    fn konst(&mut self, k: u64) -> Self::V;
    fn mul_sat(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    fn add_sat(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    /// Wrapping.
    fn sub(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    fn and(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    /// `a << b`, `b` below 64.
    fn shl(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    fn leading_zeros(&mut self, a: &Self::V) -> Self::V;
    /// `yes` when `a > b`, else `no`.
    fn pick_gt(&mut self, a: &Self::V, b: &Self::V, yes: &Self::V, no: &Self::V) -> Self::V;
}

impl StorageBytes {
    /// The storage rule of `form` in `physical`'s layout, or `None` when it is
    /// no carrier form.
    pub fn of(
        physical: PhysicalLayout,
        shapes: &[Row],
        recipes: &[RecipeRow],
        form: &FieldTy,
    ) -> Option<Self> {
        let stride = |e: &FieldTy| physical.held_size(shapes, recipes, Repr::Own, e).0;
        Some(match form {
            FieldTy::Seq(e) => Self::Seq { stride: stride(e) },
            FieldTy::Columns(row) => Self::Columns {
                strides: columns(shapes, row).into_iter().map(stride).collect(),
            },
            FieldTy::Map(k, v) => Self::Map {
                entry: physical.map_entry(shapes, recipes, k, v).stride,
            },
            _ => return None,
        })
    }

    /// The bytes for `capacity`, built with `a`.
    pub fn lower<A: Arith>(&self, a: &mut A, capacity: &A::V) -> A::V {
        match self {
            Self::Seq { stride } => {
                let stride = a.konst(*stride);
                a.mul_sat(capacity, &stride)
            }
            Self::Columns { strides } => {
                let (seven, mask) = (a.konst(7), a.konst(!7));
                let mut at = a.konst(0);
                for &stride in strides {
                    let stride = a.konst(stride);
                    let bytes = a.mul_sat(capacity, &stride);
                    let up = a.add_sat(&bytes, &seven);
                    let rounded = a.and(&up, &mask);
                    at = a.add_sat(&at, &rounded);
                }
                at
            }
            Self::Map { entry } => {
                let entry = a.konst(*entry);
                let entries = a.mul_sat(capacity, &entry);
                // Groups: the bucket count (twice the capacity, a power of two,
                // at least a group) over the group width, for the capacity
                // bounded by MAX_CAPACITY, which overflow refuses beyond.
                let max = a.konst(MAX_CAPACITY);
                let bounded = a.pick_gt(capacity, &max, &max, capacity);
                let least = a.konst(GROUP_WIDTH as u64 / 2);
                let c = a.pick_gt(&least, &bounded, &least, &bounded);
                let twice = a.add_sat(&c, &c);
                let one = a.konst(1);
                let last = a.sub(&twice, &one);
                let leading = a.leading_zeros(&last);
                let sixty = a.konst(64 - GROUP_WIDTH.trailing_zeros() as u64);
                let bits = a.sub(&sixty, &leading);
                let groups = a.shl(&one, &bits);
                let wide_max = a.konst(WIDE_CAPACITY);
                let (wide, narrow) = (a.konst(WIDE_GROUP_BYTES), a.konst(NARROW_GROUP_BYTES));
                let stride = a.pick_gt(capacity, &wide_max, &wide, &narrow);
                let group_bytes = a.mul_sat(&groups, &stride);
                let header = a.konst(HEADER_BYTES);
                let index = a.add_sat(&group_bytes, &header);
                a.add_sat(&entries, &index)
            }
        }
    }

    /// The bytes for `capacity`.
    pub fn bytes(&self, capacity: u64) -> u64 {
        self.lower(&mut Words, &capacity)
    }
}

/// Whether a slot holding `ty` is zeroed when its storage begins: some pointer
/// word of it lies under an inline array. The verifier's `written` covers each
/// statically named place, but one write through a run-time `element` index
/// licenses a read of every element, and stack memory is not zero, so the
/// elements nobody wrote must read as null holders and empty carriers. Blocks
/// need no such rule: every `alloc` and `grow` returns zeroed storage, and a
/// resource or region slot holds only its block's pointer.
pub fn zeroed_slot(shapes: &[Row], ty: &FieldTy) -> bool {
    match ty {
        FieldTy::Array(e, _) => pointer_words(shapes, e),
        FieldTy::Inline(t)
            if matches!(
                shapes.get(t.index()).map(|r| r.repr),
                Some(Repr::Resource | Repr::Region)
            ) =>
        {
            false
        }
        FieldTy::Inline(t) => fields(shapes, *t).any(|f| zeroed_slot(shapes, f)),
        FieldTy::View(f) => zeroed_slot(shapes, f),
        _ => false,
    }
}

/// Whether `ty` holds a pointer word of its own or inline: anything but plain
/// scalars, vectors and compact byte forms.
fn pointer_words(shapes: &[Row], ty: &FieldTy) -> bool {
    match ty {
        FieldTy::Scalar(_)
        | FieldTy::Vector(_)
        | FieldTy::Text
        | FieldTy::FixedSpan(_)
        | FieldTy::SeqSpan(_)
        | FieldTy::IndexedSpan(_) => false,
        FieldTy::Array(e, _) | FieldTy::View(e) => pointer_words(shapes, e),
        FieldTy::Inline(t) => fields(shapes, *t).any(|f| pointer_words(shapes, f)),
        _ => true,
    }
}

/// The field types of row `t`, every case's for a variant.
fn fields(shapes: &[Row], t: TypeRef) -> impl Iterator<Item = &FieldTy> {
    let fields: &[Field] = match shapes.get(t.index()).map(|row| &row.body) {
        Some(Body::Record(fields)) => fields,
        Some(Body::Variant(cases)) => {
            return Box::new(cases.iter().flat_map(|c| c.fields.iter().map(|f| &f.ty)))
                as Box<dyn Iterator<Item = &FieldTy>>;
        }
        None => &[],
    };
    Box::new(fields.iter().map(|f| &f.ty))
}

/// [`Arith`] on `u64` itself.
struct Words;

impl Arith for Words {
    type V = u64;
    fn konst(&mut self, k: u64) -> u64 {
        k
    }
    fn mul_sat(&mut self, a: &u64, b: &u64) -> u64 {
        a.saturating_mul(*b)
    }
    fn add_sat(&mut self, a: &u64, b: &u64) -> u64 {
        a.saturating_add(*b)
    }
    fn sub(&mut self, a: &u64, b: &u64) -> u64 {
        a.wrapping_sub(*b)
    }
    fn and(&mut self, a: &u64, b: &u64) -> u64 {
        a & b
    }
    fn shl(&mut self, a: &u64, b: &u64) -> u64 {
        a << b
    }
    fn leading_zeros(&mut self, a: &u64) -> u64 {
        u64::from(a.leading_zeros())
    }
    fn pick_gt(&mut self, a: &u64, b: &u64, yes: &u64, no: &u64) -> u64 {
        if a > b { *yes } else { *no }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_index::{IndexLayout, MAX_CAPACITY, WIDE_CAPACITY};

    /// Bug: an engine sizing a map block by a rule other than the index layout
    /// the runtime probes gives a block shorter than its groups. The engines'
    /// map bytes are the runtime's [`IndexLayout`] wherever it exists.
    #[test]
    fn map_storage_bytes_are_the_index_layout() {
        let caps = [
            1,
            2,
            7,
            8,
            9,
            100,
            1 << 20,
            WIDE_CAPACITY - 1,
            WIDE_CAPACITY,
            WIDE_CAPACITY + 1,
            MAX_CAPACITY - 1,
            MAX_CAPACITY,
        ];
        for entry in [1, 16, 24, 40, 1 << 20] {
            let rule = StorageBytes::Map { entry };
            for cap in caps {
                if let Some(layout) = IndexLayout::new(cap, entry) {
                    assert_eq!(rule.bytes(cap), layout.physical, "cap {cap} entry {entry}");
                }
            }
        }
    }
}
