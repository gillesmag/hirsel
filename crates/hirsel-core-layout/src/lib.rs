#[cfg(test)]
hirsel_guard::install!();

pub mod abi_layout;
mod apple_records;
pub mod charge;
pub mod compute_rt;
#[cfg(test)]
mod contained_ledger;
#[doc(hidden)]
pub mod contained_witness;
mod continuation;
pub mod cross;
pub mod event;
pub mod flow;
mod foreign;
pub mod isa;
pub mod law;
pub mod map_hash;
pub mod map_index;
mod pieces;
mod recipe;
mod shape;
pub mod show;
pub mod source_positions;
pub mod stack;
pub mod storage;
mod target;
pub mod writer;

pub use continuation::{Frames, Point, frames, spare_words};
pub use foreign::{foreign_cleanup, foreign_kind, next_foreign_handle};
pub use pieces::{LEAF_PIECES, holed_pieces, leaf_pieces};
pub use target::{
    AppleRecord, Arch, BuildTarget, CAbi, CExtension, ContextArgument, ObjectFormat, Os,
    OutputKind, Target, c_extension,
};

pub fn intern_shape<K: Eq + std::hash::Hash, S: std::hash::BuildHasher>(
    shapes: &mut Vec<Row>,
    rows: &mut std::collections::HashMap<K, TypeRef, S>,
    key: K,
    shape: Row,
) -> (TypeRef, bool) {
    match rows.entry(key) {
        std::collections::hash_map::Entry::Occupied(entry) => (*entry.get(), false),
        std::collections::hash_map::Entry::Vacant(entry) => {
            let row = TypeRef(shapes.len() as u32);
            shapes.push(shape);
            entry.insert(row);
            (row, true)
        }
    }
}

pub use recipe::{
    CField, CLOSURE_CARRIER, CaseOps, Cleanup, Compact, CompactSet, ComputeError, DropRecipe,
    Encoding, FieldDrop, Fixed, Layout, LayoutError, MapEntry, Niche, POINTER, PhysicalLayout, Pos,
    Recipe, RecipeRow, RecipeScratch, SEQ_CARRIER, Size, Tag, case_of, case_word, cleanup_class,
    column_strides, columns, compact_extent, compact_starts, compute, compute_budgeted, extend,
    field_niche, field_size, held_size, map_entry, read_case, storage_free, tag_width, terminal,
    word,
};
pub use shape::{
    Body, Carried, Case, Field, FieldTy, FuncRef, Handle, PtRef, RefMap, RefVisit, Repr, Row,
    Scalar, Shape, SigRef, Ty, TypeRef, Vector, Width,
};

#[cfg(test)]
mod tests;

pub const FRAME_LIST_BYTES: u64 = 128;
pub const COMPUTE_WIRE_BYTES_DEFAULT: u32 = 1024 * 1024;
pub const COMPUTE_WIRE_BYTES_MAX: u32 = 1024 * 1024 * 1024;
pub const FRAME_LIST_LINK_BYTES: u64 = 24;

/// Low bit marks uncharged static `FrozenBytes`; capacity word holds length.
pub const FROZEN_STATIC_UNCHARGED: u64 = 1;

/// Loaded String literal capacity tag; bit 63 stays clear for variant niches while odd heap capacities stay exact.
pub const STRING_LITERAL_TAG: u64 = (1 << 62) | 1;

pub const STRING_LITERAL_TAG_MASK: u64 = (1 << 63) | STRING_LITERAL_TAG;

pub const fn is_string_literal_capacity(capacity: u64) -> bool {
    capacity & STRING_LITERAL_TAG_MASK == STRING_LITERAL_TAG
}
