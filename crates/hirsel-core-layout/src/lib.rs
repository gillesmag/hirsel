//! Layout recipes for declared shapes and the logical charge policy. Own and
//! resource records and variants, their drop recipes and `charge-v1` are FORM v1a.
//! FORM v1b adds, frozen: inline arrays (SEM-9), stable and scoped records, compact
//! records and active-size variants (MEM-9, MEM-11), `Text` and `FixedSpan` (MEM-12),
//! links (MEM-10), closure environments and the standalone and span-builder charges;
//! at spec 6ef88514, `SeqSpan` and `IndexedSpan` of packed elements (MEM-12), the
//! packed encoding of plain records, locators and the `seq.index_in` charge. See
//! the `hirsel-core-ir` crate docs.
//!
//! Types and recipe computation only: no IR, no code generation, no checking of
//! programs beyond the representation refusals a declaration's shape implies
//! (MEM-9, MEM-13, MEM-17). The checker computes recipes once per module; both
//! native emitters, the evaluator and drop-glue generation read them.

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

/// Reserve a shape before filling its references, using the caller's type identity.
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

/// Physical bytes available for the first storage of an eligible local list.
pub const FRAME_LIST_BYTES: u64 = 128;
/// Default maximum encoded input or result frame for a Wasm32 compute module (1 MiB).
pub const COMPUTE_WIRE_BYTES_DEFAULT: u32 = 1024 * 1024;
/// Upper bound on `compute.wire_bytes` for a Wasm32 compute module (1 GiB).
pub const COMPUTE_WIRE_BYTES_MAX: u32 = 1024 * 1024 * 1024;
/// A loaned list's frame slot also holds its allocation link and original payer.
pub const FRAME_LIST_LINK_BYTES: u64 = 24;

/// FrozenBytes metadata for uncharged static data. The low bit marks static
/// storage; the length is stored in the capacity word.
pub const FROZEN_STATIC_UNCHARGED: u64 = 1;

/// Loaded String capacity. Nonempty byte allocations on the supported x86-64
/// and AArch64 Linux/Darwin targets fit in a user address space below 2^62.
/// Bit 63 remains available to the variant niche. Ordinary odd capacities
/// remain exact, including a one-byte heap String.
pub const STRING_LITERAL_TAG: u64 = (1 << 62) | 1;

/// Bit 63 is clear in a literal tag. In particular, the all-ones capacity
/// of an owning zero-sized list is outside the literal encoding.
pub const STRING_LITERAL_TAG_MASK: u64 = (1 << 63) | STRING_LITERAL_TAG;

pub const fn is_string_literal_capacity(capacity: u64) -> bool {
    capacity & STRING_LITERAL_TAG_MASK == STRING_LITERAL_TAG
}
