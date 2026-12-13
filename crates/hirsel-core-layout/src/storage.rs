//! Every size step saturates so overflow fails at the allocator rather than wrapping to a small block.

use crate::map_index::{
    GROUP_WIDTH, HEADER_BYTES, MAX_CAPACITY, NARROW_GROUP_BYTES, WIDE_CAPACITY, WIDE_GROUP_BYTES,
};
use crate::{Body, Field, FieldTy, PhysicalLayout, RecipeRow, Repr, Row, Scalar, TypeRef, columns};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StorageBytes {
    Seq { stride: u64 },
    Columns { strides: Vec<u64> },
    Map { entry: u64 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StorageRegionKind {
    Seq {
        stride: u64,
    },
    Column {
        preceding_strides: Vec<u64>,
        stride: u64,
    },
    MapEntries {
        entry_stride: u64,
    },
    MapHeader {
        entry_stride: u64,
    },
    MapGroups {
        entry_stride: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StorageRegion {
    pub element: FieldTy,
    pub stride: u64,
    pub kind: StorageRegionKind,
}

fn lower_columns_bytes<A: Arith>(a: &mut A, strides: &[u64], capacity: &A::V) -> A::V {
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

fn lower_map_group_bytes<A: Arith>(a: &mut A, capacity: &A::V) -> A::V {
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
    a.mul_sat(&groups, &stride)
}

impl StorageRegion {
    pub fn lower_offset<A: Arith>(&self, a: &mut A, capacity: &A::V) -> A::V {
        match &self.kind {
            StorageRegionKind::Seq { .. } | StorageRegionKind::MapEntries { .. } => a.konst(0),
            StorageRegionKind::Column {
                preceding_strides, ..
            } => lower_columns_bytes(a, preceding_strides, capacity),
            StorageRegionKind::MapHeader { entry_stride } => {
                let entry = a.konst(*entry_stride);
                a.mul_sat(capacity, &entry)
            }
            StorageRegionKind::MapGroups { entry_stride } => {
                let entry = a.konst(*entry_stride);
                let entries = a.mul_sat(capacity, &entry);
                let header = a.konst(HEADER_BYTES);
                a.add_sat(&entries, &header)
            }
        }
    }

    pub fn offset(&self, capacity: u64) -> u64 {
        self.lower_offset(&mut Words, &capacity)
    }

    pub fn lower_count<A: Arith>(&self, a: &mut A, capacity: &A::V) -> A::V {
        match &self.kind {
            StorageRegionKind::Seq { .. }
            | StorageRegionKind::Column { .. }
            | StorageRegionKind::MapEntries { .. } => capacity.clone(),
            StorageRegionKind::MapHeader { .. } => a.konst(HEADER_BYTES / 8),
            StorageRegionKind::MapGroups { .. } => lower_map_group_bytes(a, capacity),
        }
    }

    pub fn count(&self, capacity: u64) -> u64 {
        if capacity == 0 {
            return 0;
        }
        self.lower_count(&mut Words, &capacity)
    }
}

pub fn regions(
    physical: PhysicalLayout,
    shapes: &[Row],
    recipes: &[RecipeRow],
    form: &FieldTy,
) -> Option<Vec<StorageRegion>> {
    let stride = |e: &FieldTy| physical.held_size(shapes, recipes, Repr::Own, e).0;
    Some(match form {
        FieldTy::Seq(e) => {
            let s = stride(e);
            vec![StorageRegion {
                element: (**e).clone(),
                stride: s,
                kind: StorageRegionKind::Seq { stride: s },
            }]
        }
        FieldTy::Columns(row) => {
            let cols = columns(shapes, row);
            let mut preceding = Vec::with_capacity(cols.len());
            let mut out = Vec::with_capacity(cols.len());
            for col in cols {
                let s = stride(col);
                out.push(StorageRegion {
                    element: col.clone(),
                    stride: s,
                    kind: StorageRegionKind::Column {
                        preceding_strides: preceding.clone(),
                        stride: s,
                    },
                });
                preceding.push(s);
            }
            out
        }
        FieldTy::Map(k, v) => {
            let entry_stride = physical.map_entry(shapes, recipes, k, v).stride;
            vec![
                StorageRegion {
                    element: FieldTy::Map(k.clone(), v.clone()),
                    stride: entry_stride,
                    kind: StorageRegionKind::MapEntries { entry_stride },
                },
                StorageRegion {
                    element: FieldTy::Scalar(Scalar::U64),
                    stride: 8,
                    kind: StorageRegionKind::MapHeader { entry_stride },
                },
                StorageRegion {
                    element: FieldTy::Scalar(Scalar::U8),
                    stride: 1,
                    kind: StorageRegionKind::MapGroups { entry_stride },
                },
            ]
        }
        _ => return None,
    })
}

pub trait Arith {
    type V: Clone;
    fn konst(&mut self, k: u64) -> Self::V;
    fn mul_sat(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    fn add_sat(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    fn sub(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    fn and(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    fn shl(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    fn leading_zeros(&mut self, a: &Self::V) -> Self::V;
    fn pick_gt(&mut self, a: &Self::V, b: &Self::V, yes: &Self::V, no: &Self::V) -> Self::V;
}

impl StorageBytes {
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

    pub fn lower<A: Arith>(&self, a: &mut A, capacity: &A::V) -> A::V {
        match self {
            Self::Seq { stride } => {
                let stride = a.konst(*stride);
                a.mul_sat(capacity, &stride)
            }
            Self::Columns { strides } => lower_columns_bytes(a, strides, capacity),
            Self::Map { entry } => {
                let entry = a.konst(*entry);
                let entries = a.mul_sat(capacity, &entry);
                let group_bytes = lower_map_group_bytes(a, capacity);
                let header = a.konst(HEADER_BYTES);
                let index = a.add_sat(&group_bytes, &header);
                a.add_sat(&entries, &index)
            }
        }
    }

    pub fn bytes(&self, capacity: u64) -> u64 {
        self.lower(&mut Words, &capacity)
    }
}

/// Stack slots with pointer words under an inline array must be zeroed so runtime-indexed reads of unwritten elements see null/empty carriers.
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
        FieldTy::View(f) | FieldTy::Mut(f) => zeroed_slot(shapes, f),
        _ => false,
    }
}

fn pointer_words(shapes: &[Row], ty: &FieldTy) -> bool {
    match ty {
        FieldTy::Scalar(_)
        | FieldTy::Vector(_)
        | FieldTy::Text
        | FieldTy::FixedSpan(_)
        | FieldTy::SeqSpan(_)
        | FieldTy::IndexedSpan(_) => false,
        FieldTy::Array(e, _) | FieldTy::View(e) | FieldTy::Mut(e) => pointer_words(shapes, e),
        FieldTy::Inline(t) => fields(shapes, *t).any(|f| pointer_words(shapes, f)),
        _ => true,
    }
}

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
                    let map_regions = [
                        StorageRegion {
                            element: FieldTy::Scalar(Scalar::U8),
                            stride: entry,
                            kind: StorageRegionKind::MapEntries {
                                entry_stride: entry,
                            },
                        },
                        StorageRegion {
                            element: FieldTy::Scalar(Scalar::U64),
                            stride: 8,
                            kind: StorageRegionKind::MapHeader {
                                entry_stride: entry,
                            },
                        },
                        StorageRegion {
                            element: FieldTy::Scalar(Scalar::U8),
                            stride: 1,
                            kind: StorageRegionKind::MapGroups {
                                entry_stride: entry,
                            },
                        },
                    ];
                    assert_eq!(map_regions[0].offset(cap), 0);
                    assert_eq!(map_regions[0].count(cap), cap);
                    assert_eq!(map_regions[1].offset(cap), layout.header);
                    assert_eq!(map_regions[1].count(cap), HEADER_BYTES / 8);
                    assert_eq!(map_regions[2].offset(cap), layout.header + HEADER_BYTES);
                    assert_eq!(
                        map_regions[2].count(cap),
                        layout.groups * layout.group_bytes
                    );
                    assert_eq!(
                        map_regions[2].offset(cap) + map_regions[2].count(cap),
                        layout.physical
                    );
                }
            }
        }
    }
}
