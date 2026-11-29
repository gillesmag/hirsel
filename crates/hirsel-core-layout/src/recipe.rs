//! Layout recipes: computed once per declared shape (ARCH "Runtime and layout").
//!
//! Own, resource, fixed-layout region blocks and scoped types use native offsets
//! and either direct or niche variant tags. Own fields are placed by decreasing
//! alignment and size. A variant payload may move its niche carrier to fit
//! other cases around the tag. Compact types use the byte-aligned blob layout
//! of MEM-9..12 with constant or relative field positions.

use std::cmp::Reverse;
mod zero_sizes;
use zero_sizes::ZeroSizes;

use crate::shape::{
    Body, Carried, Field, FieldTy, FuncRef, Handle, Repr, Row, Scalar, Shape, Ty, TypeRef, Width,
};

/// Native size and alignment of a field slot of this type in a fixed layout.
pub const POINTER: u64 = 8;
/// `List`, `String`, `Bytes` carrier: data pointer, length, capacity (u64 each).
pub const SEQ_CARRIER: u64 = 24;
/// `own fn` and `scoped fn` carrier: code pointer, environment pointer.
pub const CLOSURE_CARRIER: u64 = 16;

/// Physical layout of values held in memory. Logical charge-v1 sizes are shared.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PhysicalLayout {
    #[default]
    Native64,
    Wasm32,
}

impl PhysicalLayout {
    pub const fn pointer_bytes(self) -> u64 {
        match self {
            Self::Native64 => 8,
            Self::Wasm32 => 4,
        }
    }

    pub fn recipes(self, shapes: &[Row]) -> Result<Vec<RecipeRow>, LayoutError> {
        let mut rows = Vec::new();
        RecipeScratch {
            physical: self,
            ..Default::default()
        }
        .extend(shapes, &mut rows)?;
        Ok(rows)
    }

    pub fn held_size(
        self,
        shapes: &[Row],
        recipes: &[RecipeRow],
        holder: Repr,
        ty: &FieldTy,
    ) -> (u64, u64, u64) {
        measure(self, shapes, holder, ty, &|t| &recipes[t.index()]).expect("an accepted field type")
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Recipe {
    pub layout: Layout,
    /// charge-v1 logical size (MEM-24): no padding; an own variant is 8 plus its
    /// largest payload. For a compact type, its constant extent at its declared
    /// width when it has one, else `None`.
    pub logical_size: Option<u64>,
    /// No cleanup is needed and the value may be copied bitwise (T2.2).
    pub plain: bool,
    /// Present exactly when cleaning a value of the type does anything.
    pub drop: Option<DropRecipe>,
}

/// A row of a recipe table. Tables share recipes as they share rows ([`Row`]): a
/// recipe that names no row is the same in every table that holds its row, and a
/// write copies a shared recipe first (`Arc::make_mut`).
pub type RecipeRow = std::sync::Arc<Recipe>;

impl Recipe {
    /// Whether the recipe names a row, so [`Self::map_refs`] may change it.
    pub fn names_row(&self) -> bool {
        let compact = match &self.layout {
            Layout::Compact(set) => set
                .at
                .iter()
                .flat_map(|c| c.fields.iter().flatten())
                .any(|field| matches!(field.size, Size::Inline(_))),
            Layout::Fixed(_) => false,
        };
        compact
            || self
                .drop
                .as_ref()
                .is_some_and(|drop| drop.fields.iter().flatten().any(|f| f.ty.names_row()))
    }
    /// Translate a recipe's shape references into the table where it will be used.
    pub fn map_refs(&mut self, mut map: impl FnMut(TypeRef) -> TypeRef) {
        if let Layout::Compact(set) = &mut self.layout {
            for field in set
                .at
                .iter_mut()
                .flat_map(|c| c.fields.iter_mut().flatten())
            {
                if let Size::Inline(row) = &mut field.size {
                    *row = map(*row);
                }
            }
        }
        if let Some(drop) = &mut self.drop {
            for field in drop.fields.iter_mut().flatten() {
                field.ty.map_refs(&mut map);
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Layout {
    Fixed(Fixed),
    Compact(CompactSet),
}

/// A compact type's encodings. A compact value held inline or as a link target is
/// encoded with its holder's width (MEM-9), so a type has one encoding per width.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CompactSet {
    pub declared: Width,
    /// Indexed by `Width::index`.
    pub at: [Compact; 3],
}

impl CompactSet {
    pub fn at(&self, w: Width) -> &Compact {
        &self.at[w.index()]
    }
    pub fn declared(&self) -> &Compact {
        self.at(self.declared)
    }
}

/// Where a variant keeps which case it is, and how the case is encoded there. Every
/// consumer reads a case through [`read_case`] and writes one through [`case_word`];
/// nothing else interprets a tag word.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tag {
    pub offset: u64,
    /// The word's width in bytes: 1, 2 or 4 for a direct tag (the smallest that
    /// holds the case count); for a niche, the width of the niche it uses (8 for a
    /// pointer or a capacity).
    pub width: u64,
    pub encoding: Encoding,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Encoding {
    /// The word is the case ordinal.
    Direct,
    /// The variant is laid out as case `dataful`'s payload, and every other case is
    /// in `first..=last` and keeps its data, if any, wholly before or wholly after the
    /// tag word. Case `c != dataful` is the word
    /// `start + (c - first)` (mod 2^(8 × width)), a value no payload of `dataful`
    /// holds; any other word is `dataful`, whose case is written by its payload alone.
    Niche {
        dataful: u32,
        first: u32,
        last: u32,
        start: u64,
    },
}

/// Bit patterns no valid value of a type holds: `count` values from `start` (mod
/// 2^(8 × width)) in the `width`-byte little-endian word at `offset`. Each field type
/// states its own once ([`field_niche`]); a variant with one dataful case spends
/// some on its other cases (MEM-13 keeps this private).
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Niche {
    pub offset: u64,
    pub width: u64,
    pub start: u64,
    pub count: u64,
}

/// The arithmetic a consumer reads a case with: the evaluator on words, an engine on
/// IR values. Values are u64; `below` and `select` treat 0 as false.
pub trait CaseOps {
    type V: Copy;
    fn constant(&mut self, n: u64) -> Self::V;
    /// Wrapping.
    fn add(&mut self, a: Self::V, b: Self::V) -> Self::V;
    /// Wrapping.
    fn sub(&mut self, a: Self::V, b: Self::V) -> Self::V;
    fn and(&mut self, a: Self::V, b: Self::V) -> Self::V;
    /// Unsigned `a < b`, as 1 or 0.
    fn below(&mut self, a: Self::V, b: Self::V) -> Self::V;
    fn select(&mut self, c: Self::V, yes: Self::V, no: Self::V) -> Self::V;
}

/// The case ordinal of a variant whose tag word (`tag.width` bytes at `tag.offset`,
/// zero-extended) is `word`.
pub fn read_case<O: CaseOps>(tag: &Tag, o: &mut O, word: O::V) -> O::V {
    match tag.encoding {
        Encoding::Direct => word,
        Encoding::Niche {
            dataful,
            first,
            last,
            start,
        } => {
            let s = o.constant(start);
            let mut rel = o.sub(word, s);
            if tag.width < 8 {
                let mask = o.constant((1u64 << (8 * tag.width)) - 1);
                rel = o.and(rel, mask);
            }
            let k = o.constant(u64::from(last - first) + 1);
            let empty = o.below(rel, k);
            let f = o.constant(u64::from(first));
            let case = o.add(rel, f);
            let d = o.constant(u64::from(dataful));
            o.select(empty, case, d)
        }
    }
}

/// The tag word that makes a variant case `case`, or `None` when the case is written
/// by its payload alone (the dataful case of a niche).
pub fn case_word(tag: &Tag, case: u32) -> Option<u64> {
    match tag.encoding {
        Encoding::Direct => Some(u64::from(case)),
        Encoding::Niche { dataful, .. } if case == dataful => None,
        Encoding::Niche { first, start, .. } => {
            let word = start.wrapping_add(u64::from(case - first));
            Some(if tag.width < 8 {
                word & ((1u64 << (8 * tag.width)) - 1)
            } else {
                word
            })
        }
    }
}

/// [`read_case`] on a word in hand.
pub fn case_of(tag: &Tag, word: u64) -> u32 {
    struct Words;
    impl CaseOps for Words {
        type V = u64;
        fn constant(&mut self, n: u64) -> u64 {
            n
        }
        fn add(&mut self, a: u64, b: u64) -> u64 {
            a.wrapping_add(b)
        }
        fn sub(&mut self, a: u64, b: u64) -> u64 {
            a.wrapping_sub(b)
        }
        fn and(&mut self, a: u64, b: u64) -> u64 {
            a & b
        }
        fn below(&mut self, a: u64, b: u64) -> u64 {
            u64::from(a < b)
        }
        fn select(&mut self, c: u64, yes: u64, no: u64) -> u64 {
            if c != 0 { yes } else { no }
        }
    }
    read_case(tag, &mut Words, word) as u32
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Fixed {
    pub size: u64,
    pub align: u64,
    pub tag: Option<Tag>,
    /// Byte offsets indexed by declaration order: one row for a record, one per case.
    pub offsets: Vec<Vec<u64>>,
    /// The spare values of the type, for a variant that holds it (the one with the
    /// most, ties to the lowest offset).
    pub niche: Option<Niche>,
}

/// Where a compact field starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Pos {
    /// A constant byte offset from the value's start.
    At(u64),
    /// `plus` bytes after the end of variable field `field` of the same case.
    After { field: u32, plus: u64 },
}

/// How many bytes a compact field occupies.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Size {
    Fixed(u64),
    /// `W` count, then `count * stride` bytes: a `FixedSpan`, or a `Text` (stride 1).
    FixedSpan {
        stride: u64,
    },
    /// `W` count, `W` byte length of the elements, then the elements (MEM-12).
    SeqSpan,
    /// As `SeqSpan`, then a trailer of `count` `W` offsets, each from the first
    /// element byte to its element. The stored byte length excludes the trailer;
    /// the holder's extent includes it.
    IndexedSpan,
    /// An inline compact value whose extent is walked by its recipe at the holder's
    /// width.
    Inline(TypeRef),
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CField {
    pub pos: Pos,
    pub size: Size,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Compact {
    pub width: Width,
    pub tag: Option<Tag>,
    /// One row for a record, one per case (each case's first field follows the tag).
    pub fields: Vec<Vec<CField>>,
    /// The extent when every field of every case is fixed and all cases are equal.
    pub fixed_extent: Option<u64>,
}

/// One owned field a value's cleanup visits, in cleanup order.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FieldDrop {
    pub field: u32,
    pub offset: u64,
    pub ty: FieldTy,
}

/// FAIL-8: the finalizer runs first, then fields in reverse declaration order,
/// then the block is freed and refunded. A row whose cleanup reaches no
/// finalizer, resource, handle, `own fn`, `Arc`, region reference or block of a
/// `send` type only frees and refunds to the cleaning task's limits; FAIL-8
/// leaves that order to SEM-8's as-if rule, so it cleans its fields in
/// declaration order instead (see `drop_recipe`). A `List` (`Seq`) and an inline array
/// (`FieldTy::Array`, at the stride `field_size` gives) clean their completed
/// elements from index 0 up (SEM-9, core.md); a `Map` cleans entry by entry in
/// insertion order, each key before its value ([`map_entry`]). Those loops are in
/// the glue built from this recipe. A `Seq` or `Map` with storage then frees it,
/// refunding round8(capacity × element logical size), resp. round8(capacity ×
/// (key + value + 16)) (MEM-24), to its own record; capacity 0 has no storage,
/// whatever its data pointer (a string literal points at static data), so engines
/// test the capacity, never the pointer.
///
/// **Counted cleanup** visits the same order, one step at a time, so a release
/// yields one descendant at a time and resumes by a cursor of steps taken. Steps,
/// counted over the visit order: a `Box`, `Rc` or `Arc` field is one step (it
/// yields its node); a record or `Inline` is its fields' steps in order; a variant
/// is its active case's; an inline array of n is n times its element's. A `Seq`
/// or `Map` whose element (key and value) takes c steps is `slots × c + 1` steps,
/// slot i's steps at `i × c` within it and the last step freeing the storage;
/// `slots` is its length, read from the carrier, which cleanup does not change
/// until that last step; a `Seq` of plain elements, `String` included, is so one
/// step. A row whose recipe has a finalizer (a core slot kernel's own row) takes
/// one step for the finalizer, step 0 of the row, then its fields' steps. A
/// resource, a handle and an `own fn` are one step each. So a cursor names the
/// same point whichever engine built the glue.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DropRecipe {
    pub finalizer: Option<FuncRef>,
    /// One list for a record, one per case.
    pub fields: Vec<Vec<FieldDrop>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LayoutError {
    /// A type contains itself by value (MEM-13).
    Cycle { ty: String },
    /// A field type the declaration's representation does not allow (MEM-9, MEM-17).
    Field {
        ty: String,
        field: String,
        why: &'static str,
    },
    /// A constant extent exceeds the compact width's blob cap (MEM-9).
    TooLarge { ty: String },
    /// A compact type that can encode to zero bytes (MEM-9).
    Empty { ty: String },
    /// A row whose published [`Carried`] contradicts its body.
    Carried { ty: String },
    /// The native layout needs `bytes` at `field`, past the engine's 64-bit size range
    /// (`u64::MAX` bytes): a resource refusal of the implementation (PROG-6), not a rule.
    NativeRange {
        ty: String,
        field: String,
        bytes: u128,
    },
}

/// The smallest tag of u8/u16/u32 that holds `cases` ordinals.
pub fn tag_width(cases: usize) -> u64 {
    if cases <= 1 << 8 {
        1
    } else if cases <= 1 << 16 {
        2
    } else {
        4
    }
}

fn checked_align_up(n: u64, a: u64) -> Option<u64> {
    n.div_ceil(a).checked_mul(a)
}

/// `n` aligned up to `a`, where the result may pass `u64::MAX`.
fn wide_align_up(n: u128, a: u64) -> u128 {
    n.div_ceil(a.into()) * u128::from(a)
}

fn align_up(n: u64, a: u64) -> u64 {
    n.div_ceil(a) * a
}

mod budget;
pub use budget::{ComputeError, compute_budgeted};
/// Recipes for every shape of a module, indexed like `shapes`.
pub fn compute(shapes: &[Row]) -> Result<Vec<RecipeRow>, LayoutError> {
    PhysicalLayout::Native64.recipes(shapes)
}
/// Compute only the appended shapes. `recipes` describes an unchanged prefix of
/// `shapes`; neither that prefix nor its references may change between extensions.
/// A refused suffix leaves the existing recipes intact.
pub fn extend(shapes: &[Row], recipes: &mut Vec<RecipeRow>) -> Result<(), LayoutError> {
    RecipeScratch::default().extend(shapes, recipes)
}
/// Reusable traversal storage for appending recipes to an unchanged prefix.
#[derive(Default)]
pub struct RecipeScratch {
    physical: PhysicalLayout,
    state: Vec<State>,
    order: Vec<TypeRef>,
    stack: Vec<TypeRef>,
    suffix: Vec<Option<RecipeRow>>,
    effects: std::cell::RefCell<Effects>,
    #[cfg(test)]
    pub(crate) initialized_rows: usize,
}
impl RecipeScratch {
    /// Compute the new suffix, retaining the prior recipes on refusal. Visit state
    /// is indexed relative to that suffix; references into the prefix are done.
    pub fn extend(
        &mut self,
        shapes: &[Row],
        recipes: &mut Vec<RecipeRow>,
    ) -> Result<(), LayoutError> {
        self.extend_with(shapes, recipes, |_, make| make().map(RecipeRow::new))
    }

    /// Extend using the caller's owner for layout recipes, with the same dependency
    /// order and rollback as a direct extension.
    pub fn extend_with(
        &mut self,
        shapes: &[Row],
        recipes: &mut Vec<RecipeRow>,
        mut resolve: impl FnMut(
            TypeRef,
            &dyn Fn() -> Result<Recipe, LayoutError>,
        ) -> Result<RecipeRow, LayoutError>,
    ) -> Result<(), LayoutError> {
        let prefix = recipes.len();
        let appended = shapes.len() - prefix;
        self.state.clear();
        self.state.resize(appended, State::Todo);
        #[cfg(test)]
        {
            self.initialized_rows += self.state.len();
        }
        self.suffix.clear();
        if let [shape] = &shapes[prefix..]
            && inline_deps(shape).all(|dep| dep.index() < prefix)
        {
            let mut pending = [None];
            let out = Computed {
                physical: self.physical,
                prefix: recipes,
                suffix: &mut pending,
                effects: &self.effects,
            };
            let row = TypeRef(prefix as u32);
            match resolve(row, &|| recipe(shapes, row, &out)) {
                Ok(recipe) => recipes.push(recipe),
                Err(error) => {
                    self.effects.get_mut().truncate(prefix);
                    return Err(error);
                }
            }
            return Ok(());
        }
        self.order.clear();
        self.stack.clear();
        for i in prefix..shapes.len() {
            visit(
                shapes,
                TypeRef(i as u32),
                prefix,
                &mut self.state,
                &mut self.order,
                &mut self.stack,
            )?;
        }
        self.suffix.resize_with(appended, || None);
        let out = Computed {
            physical: self.physical,
            prefix: recipes,
            suffix: &mut self.suffix,
            effects: &self.effects,
        };
        for &t in &self.order {
            match resolve(t, &|| recipe(shapes, t, &out)) {
                Ok(recipe) => out.suffix[t.index() - prefix] = Some(recipe),
                Err(error) => {
                    out.effects.borrow_mut().truncate(prefix);
                    return Err(error);
                }
            }
        }
        recipes.extend(self.suffix.drain(..).map(|r| r.expect("visited")));
        Ok(())
    }
}

struct Computed<'a> {
    physical: PhysicalLayout,
    prefix: &'a [RecipeRow],
    suffix: &'a mut [Option<RecipeRow>],
    effects: &'a std::cell::RefCell<Effects>,
}

/// Which rows' cleanup can observe its own order, memoized across extensions
/// (a row's answer depends only on rows it reaches, which never change).
#[derive(Default)]
struct Effects {
    /// Per row: 0 unknown, 1 order-free, 2 effectful.
    rows: Vec<u8>,
    pending: Vec<(TypeRef, usize)>,
    targets: Vec<TypeRef>,
    send: Sendable,
    zero: ZeroSizes,
}

impl Effects {
    fn truncate(&mut self, len: usize) {
        self.rows.truncate(len);
        self.send.rows.truncate(len);
        self.zero.truncate(len);
    }

    /// Whether cleaning a value of row `root` can observe the order of its steps
    /// (SEM-8): it reaches a finalizer, a resource, a handle, an `own fn`
    /// environment, an `Arc` (its releases are task events), a region reference,
    /// or a block a value of a `send` type owns, which may be charged to another
    /// task's limit, so its refund is an event (MEM-20). Any other cleanup only
    /// frees blocks and refunds them to the cleaning task's own limits, which
    /// nothing runs between, so those steps commute.
    fn effectful(&mut self, shapes: &[Row], root: TypeRef) -> bool {
        let Effects {
            rows,
            pending,
            targets,
            send,
            ..
        } = self;
        if rows.len() < shapes.len() {
            rows.resize(shapes.len(), 0);
        }
        match rows[root.index()] {
            1 => return false,
            2 => return true,
            _ => {}
        }

        // Each pending row retains its parent. A witness proves its path
        // effectful. Only exhausting every edge proves the closure order-free.
        pending.clear();
        rows[root.index()] = 3;
        pending.push((root, 0));
        let mut cursor = 0;
        let mut found = false;
        'walk: while let Some(&(t, _)) = pending.get(cursor) {
            let shape = &shapes[t.index()];
            if shape.repr == Repr::Resource || shape.finalizer.is_some() {
                found = true;
                break;
            }
            for f in shape_fields(shape) {
                targets.clear();
                if !owned_rows(shapes, send, &f.ty, targets) {
                    found = true;
                    break 'walk;
                }
                for &d in targets.iter() {
                    match rows[d.index()] {
                        2 => {
                            found = true;
                            break 'walk;
                        }
                        0 => {
                            rows[d.index()] = 3;
                            pending.push((d, cursor));
                        }
                        _ => {}
                    }
                }
            }
            cursor += 1;
        }
        if found {
            loop {
                let (t, parent) = pending[cursor];
                rows[t.index()] = 2;
                if cursor == 0 {
                    break;
                }
                cursor = parent;
            }
            for &(t, _) in pending.iter() {
                if rows[t.index()] == 3 {
                    rows[t.index()] = 0;
                }
            }
        } else {
            for &(t, _) in pending.iter() {
                rows[t.index()] = 1;
            }
        }
        found
    }
}

/// Which rows are `send` (CONC-2): the declaration allows it ([`Shape::send`])
/// and every field is. A row on the current path counts as `send`, so a
/// recursive type is `send` when its other fields are; an answer may err only
/// towards `send`, which keeps FAIL-8's order.
#[derive(Default)]
struct Sendable {
    /// Per row: 0 unknown, 1 send, 2 not, 3 on the path.
    rows: Vec<u8>,
}

impl Sendable {
    fn row(&mut self, shapes: &[Row], t: TypeRef) -> bool {
        if self.rows.len() < shapes.len() {
            self.rows.resize(shapes.len(), 0);
        }
        match self.rows[t.index()] {
            1 | 3 => return true,
            2 => return false,
            _ => {}
        }
        let shape = &shapes[t.index()];
        self.rows[t.index()] = 3;
        let send = shape.send && shape_fields(shape).all(|f| self.ty(shapes, &f.ty));
        self.rows[t.index()] = if send { 1 } else { 2 };
        send
    }
    fn ty(&mut self, shapes: &[Row], ty: &FieldTy) -> bool {
        match ty {
            FieldTy::Inline(t) | FieldTy::Box(t) => self.row(shapes, *t),
            FieldTy::Seq(e) | FieldTy::Columns(e) | FieldTy::Array(e, _) => self.ty(shapes, e),
            FieldTy::Map(k, v) => self.ty(shapes, k) && self.ty(shapes, v),
            FieldTy::Rc(_) | FieldTy::Borrow | FieldTy::View(_) | FieldTy::RegionRef(_) => false,
            FieldTy::Text
            | FieldTy::Link(_)
            | FieldTy::Locator(_)
            | FieldTy::FixedSpan(_)
            | FieldTy::SeqSpan(_)
            | FieldTy::IndexedSpan(_)
            | FieldTy::Scalar(_)
            | FieldTy::Fn
            | FieldTy::OwnFn
            | FieldTy::Arc(_)
            | FieldTy::Shared(_)
            | FieldTy::Handle(_)
            | FieldTy::FrozenBytes => true,
        }
    }
}

/// The rows whose cleanup cleaning a field of `ty` runs, or false when
/// cleaning it can observe order by itself (see [`Effects::effectful`]): a
/// block of a `send` type may have arrived from another task and refund there.
/// An allow-list: a field type not named here is effectful.
fn owned_rows(shapes: &[Row], send: &mut Sendable, ty: &FieldTy, rows: &mut Vec<TypeRef>) -> bool {
    match ty {
        FieldTy::Box(t) if send.row(shapes, *t) => false,
        FieldTy::Seq(e) | FieldTy::Columns(e) if send.ty(shapes, e) => false,
        FieldTy::Map(k, v) if send.ty(shapes, k) && send.ty(shapes, v) => false,
        FieldTy::Inline(t) | FieldTy::Box(t) | FieldTy::Rc(t) => {
            rows.push(*t);
            true
        }
        FieldTy::Seq(e) | FieldTy::Columns(e) | FieldTy::Array(e, _) => {
            owned_rows(shapes, send, e, rows)
        }
        FieldTy::Map(k, v) => {
            owned_rows(shapes, send, k, rows) && owned_rows(shapes, send, v, rows)
        }
        FieldTy::Scalar(_)
        | FieldTy::Fn
        | FieldTy::Borrow
        | FieldTy::View(_)
        | FieldTy::Text
        | FieldTy::Link(_)
        | FieldTy::Locator(_)
        | FieldTy::Handle(Handle::Capability) => true,
        FieldTy::FixedSpan(e) | FieldTy::SeqSpan(e) | FieldTy::IndexedSpan(e) => {
            owned_rows(shapes, send, e, rows)
        }
        FieldTy::FrozenBytes
        | FieldTy::Arc(_)
        | FieldTy::Shared(_)
        | FieldTy::RegionRef(_)
        | FieldTy::OwnFn
        | FieldTy::Handle(_) => false,
    }
}
impl Computed<'_> {
    fn get(&self, t: TypeRef) -> Option<&Recipe> {
        if t.index() < self.prefix.len() {
            Some(&*self.prefix[t.index()])
        } else {
            self.suffix[t.index() - self.prefix.len()].as_deref()
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Todo,
    Visiting,
    Done,
}

/// Depth is bounded by the number of declared types (each is visited once); an
/// explicit stack keeps it off the native stack.
fn visit(
    shapes: &[Row],
    root: TypeRef,
    prefix: usize,
    state: &mut [State],
    order: &mut Vec<TypeRef>,
    stack: &mut Vec<TypeRef>,
) -> Result<(), LayoutError> {
    stack.push(root);
    while let Some(&t) = stack.last() {
        match state[t.index() - prefix] {
            State::Done => {
                stack.pop();
            }
            State::Visiting | State::Todo => {
                state[t.index() - prefix] = State::Visiting;
                let pending = inline_deps(&shapes[t.index()])
                    .find(|d| d.index() >= prefix && state[d.index() - prefix] != State::Done);
                if let Some(d) = pending {
                    if state[d.index() - prefix] == State::Visiting {
                        return Err(LayoutError::Cycle {
                            ty: shapes[t.index()].name.clone(),
                        });
                    }
                    stack.push(d);
                    continue;
                }
                order.push(t);
                state[t.index() - prefix] = State::Done;
                stack.pop();
            }
        }
    }
    Ok(())
}

fn inline_deps(shape: &Shape) -> impl Iterator<Item = TypeRef> + '_ {
    shape_fields(shape).filter_map(|f| inline_target(&f.ty))
}

fn shape_fields(shape: &Shape) -> impl Iterator<Item = &Field> {
    let (fields, cases): (&[Field], &[_]) = match &shape.body {
        Body::Record(f) => (f, &[]),
        Body::Variant(c) => (&[], c),
    };
    fields
        .iter()
        .chain(cases.iter().flat_map(|c| c.fields.iter()))
}

fn inline_target(ty: &FieldTy) -> Option<TypeRef> {
    match ty {
        FieldTy::Inline(t) => Some(*t),
        FieldTy::Array(e, _) => inline_target(e),
        FieldTy::FixedSpan(e) | FieldTy::View(e) => inline_target(e),
        _ => None,
    }
}

fn cases(shape: &Shape) -> Vec<&[Field]> {
    match &shape.body {
        Body::Record(f) => vec![&f[..]],
        Body::Variant(c) => c.iter().map(|c| &c.fields[..]).collect(),
    }
}

fn done<'a>(out: &'a Computed<'_>, t: TypeRef) -> &'a Recipe {
    out.get(t).expect("inline dependency computed first")
}

fn recipe(shapes: &[Row], this: TypeRef, out: &Computed<'_>) -> Result<Recipe, LayoutError> {
    let shape = &shapes[this.index()];
    let refused = || LayoutError::Carried {
        ty: shape.name.clone(),
    };
    if !carries(shapes, shape) {
        return Err(refused());
    }
    let recipe = match shape.repr {
        Repr::Compact(w) => compact(shapes, shape, w, out),
        _ => fixed(shapes, shape, this, out),
    }?;
    // A variant carried as a word is laid out as exactly that word: its tag.
    if let (Body::Variant(_), Carried::Value(t)) = (&shape.body, shape.carried) {
        let word = |f: &Fixed| {
            f.tag
                .is_some_and(|tag| tag.offset == 0 && tag.width == f.size)
                && matches!(t, Ty::Scalar(s) if s.size() == f.size)
        };
        if !matches!(&recipe.layout, Layout::Fixed(f) if word(f)) {
            return Err(refused());
        }
    }
    Ok(recipe)
}

/// A row's published [`Carried`] agrees with its body: a value record is exactly one
/// field holding that value (a capability designation is a `u64`, and a `ptr`
/// is a plain `fn` or a borrow), a row carried as nothing has no fields, a value
/// variant is the word [`word`] gives, and an address row may be anything.
fn carries(shapes: &[Row], shape: &Shape) -> bool {
    let fields = match &shape.body {
        Body::Record(fields) => fields.as_slice(),
        Body::Variant(_) => {
            return match shape.carried {
                Carried::Address => true,
                Carried::Value(Ty::Scalar(s)) => word(shapes, shape) == Some(s),
                _ => false,
            };
        }
    };
    match (shape.carried, fields) {
        (Carried::Address, _) => true,
        (Carried::Nothing, []) => true,
        (Carried::Value(Ty::Scalar(s)), [f]) => {
            f.ty == FieldTy::Scalar(s)
                || s == Scalar::U64 && f.ty == FieldTy::Handle(Handle::Capability)
        }
        (Carried::Value(Ty::Ptr), [f]) => matches!(f.ty, FieldTy::Fn | FieldTy::Borrow),
        _ => false,
    }
}

/// The one scalar word a variant row's bytes are, when they are exactly one (FORM
/// #78): such a row is carried as that word. Own and fixed-layout region variants only.
///
/// - Every case fieldless: the direct tag, `u8`, `u16` or `u32` by case count.
/// - One case holding one field and every other case fieldless, where that field is a
///   `bool` (the word `u8`), a `char` (`u32`), a one-field record of one, or an inline
///   row that is itself such a variant, with spare values left for the other cases: the niche encoding stores
///   the tag in that word (`Option[char]`'s `None` is 0x110000).
///
/// Everything else is None, including a plain `fn` payload (no niche) and a record.
pub fn word(shapes: &[Row], shape: &Shape) -> Option<Scalar> {
    spare_word(shapes, shape).map(|(s, _)| s)
}

/// [`word`] and the spare values its word still has.
fn spare_word(shapes: &[Row], shape: &Shape) -> Option<(Scalar, u64)> {
    use Scalar::{U8, U16, U32};
    if !matches!(shape.repr, Repr::Own | Repr::Region) {
        return None;
    }
    let Body::Variant(cases) = &shape.body else {
        return None;
    };
    let n = cases.len() as u64;
    let mut dataful = cases.iter().filter(|c| !c.fields.is_empty());
    match (dataful.next(), dataful.next()) {
        (None, _) if n > 0 => {
            let width = tag_width(cases.len());
            let s = match width {
                1 => U8,
                2 => U16,
                _ => U32,
            };
            Some((s, (1u64 << (8 * width)) - n))
        }
        (Some(case), None) if n >= 2 => {
            let [field] = case.fields.as_slice() else {
                return None;
            };
            let (s, spare) = field_word(shapes, &field.ty)?;
            Some((s, spare.checked_sub(n - 1)?))
        }
        _ => None,
    }
}

/// The word a variant's one payload field gives, and its spare values: a `bool` or a
/// `char`, a one-field record of one (the scalar row `char` is `{ 0: char }`), or a
/// word variant.
fn field_word(shapes: &[Row], ty: &FieldTy) -> Option<(Scalar, u64)> {
    use Scalar::{Bool, Char, U8, U32};
    match ty {
        FieldTy::Scalar(Bool) => Some((U8, 254)),
        FieldTy::Scalar(Char) => Some((U32, (1u64 << 32) - 0x11_0000)),
        FieldTy::Inline(t) => {
            let shape = &shapes[t.index()];
            match &shape.body {
                Body::Record(fields) if matches!(shape.repr, Repr::Own | Repr::Region) => {
                    match fields.as_slice() {
                        [f] => field_word(shapes, &f.ty),
                        _ => None,
                    }
                }
                Body::Record(_) => None,
                Body::Variant(_) => spare_word(shapes, shape),
            }
        }
        _ => None,
    }
}

fn err(shape: &Shape, f: &Field, why: &'static str) -> LayoutError {
    LayoutError::Field {
        ty: shape.name.clone(),
        field: f.name.clone(),
        why,
    }
}

/// Own fields are ordered by alignment, size, then declaration ordinal.
fn field_order(repr: Repr, measured: &[(u64, u64, u64)]) -> Vec<usize> {
    let mut order: Vec<_> = (0..measured.len()).collect();
    if repr == Repr::Own {
        order.sort_unstable_by_key(|&i| {
            let (size, align, _) = measured[i];
            (Reverse(align), Reverse(size), i)
        });
    }
    order
}

/// Offsets remain indexed by declaration ordinal in every recipe.
fn place_in_order(
    measured: &[(u64, u64, u64)],
    order: &[usize],
    start: u64,
) -> Result<(Vec<u64>, u64), (usize, u128)> {
    let mut off = start;
    let mut offsets = vec![0; measured.len()];
    for &i in order {
        let (size, align, _) = measured[i];
        off = checked_align_up(off, align).ok_or_else(|| (i, wide_align_up(off.into(), align)))?;
        offsets[i] = off;
        off = off
            .checked_add(size)
            .ok_or_else(|| (i, u128::from(off) + u128::from(size)))?;
    }
    Ok((offsets, off))
}

fn place_row(
    shape: &Shape,
    row: &[Field],
    measured: &[(u64, u64, u64)],
    start: u64,
) -> Result<(Vec<u64>, u64), LayoutError> {
    let order;
    let order = match measured.len() {
        0 => &[][..],
        1 => &[0],
        _ => {
            order = field_order(shape.repr, measured);
            &order
        }
    };
    place_in_order(measured, order, start).map_err(|(i, bytes)| LayoutError::NativeRange {
        ty: shape.name.clone(),
        field: row[i].name.clone(),
        bytes,
    })
}

mod niche;
pub use niche::field_niche;
use niche::{best_niche, niche_layout};

fn fixed(
    shapes: &[Row],
    shape: &Shape,
    this: TypeRef,
    out: &Computed<'_>,
) -> Result<Recipe, LayoutError> {
    let rows = cases(shape);
    let variant = matches!(shape.body, Body::Variant(_));
    // (size, align, logical) per field, per case.
    let get = |t: TypeRef| done(out, t);
    let mut measured = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut m = Vec::with_capacity(row.len());
        for f in row.iter() {
            m.push(
                measure(out.physical, shapes, shape.repr, &f.ty, &get)
                    .map_err(|error| error.at(shape, f))?,
            );
        }
        measured.push(m);
    }
    // charge-v1 (MEM-24): a variant is 8 plus its largest payload, however it is laid
    // out.
    let mut logical = 0;
    for (m, fields) in measured.iter().zip(&rows) {
        let mut row_logical = if variant { 8u64 } else { 0 };
        for (&(_, _, bytes), f) in m.iter().zip(fields.iter()) {
            row_logical = row_logical
                .checked_add(bytes)
                .ok_or_else(|| err(shape, f, "logical size exceeds 2^64 - 1 bytes"))?;
        }
        logical = logical.max(row_logical);
    }
    let fields_align = measured.iter().flatten().map(|&(_, a, _)| a).max();
    let niched = if variant {
        niche_layout(shapes, &rows, &measured, shape, out)?
    } else {
        None
    };
    let (offsets, end, tag, niche, align) = if let Some((offsets, end, tag, rest)) = niched {
        (offsets, end, Some(tag), rest, fields_align.unwrap_or(1))
    } else {
        let width = variant.then(|| tag_width(rows.len()));
        let align = fields_align.into_iter().chain(width).max().unwrap_or(1);
        let start = width.map_or(0, |t| align_up(t, align));
        let mut offsets = Vec::with_capacity(rows.len());
        let mut end = start;
        for (m, fields) in measured.iter().zip(&rows) {
            let (row, row_end) = place_row(shape, fields, m, start)?;
            end = end.max(row_end);
            offsets.push(row);
        }
        let niche = match width {
            Some(w) => {
                let spare = (1u64 << (8 * w)) - rows.len() as u64;
                (spare > 0).then_some(Niche {
                    offset: 0,
                    width: w,
                    start: rows.len() as u64,
                    count: spare,
                })
            }
            None => best_niche(
                out.physical,
                shapes,
                rows.first().copied().unwrap_or(&[]),
                offsets.first().map_or(&[][..], |o| &o[..]),
                &get,
            )
            .map(|(_, niche)| niche),
        };
        let tag = width.map(|width| Tag {
            offset: 0,
            width,
            encoding: Encoding::Direct,
        });
        (offsets, end, tag, niche, align)
    };
    let size = checked_align_up(end, align).ok_or_else(|| LayoutError::NativeRange {
        ty: shape.name.clone(),
        field: rows
            .iter()
            .flat_map(|r| r.iter())
            .last()
            .map_or_else(String::new, |f| f.name.clone()),
        bytes: wide_align_up(end.into(), align),
    })?;
    let drop = drop_recipe(shapes, shape, &rows, &offsets, out, this);
    Ok(Recipe {
        plain: drop.is_none() && shape.repr != Repr::Resource,
        drop,
        logical_size: Some(logical),
        layout: Layout::Fixed(Fixed {
            size,
            align,
            tag,
            offsets,
            niche,
        }),
    })
}

mod measure;
use measure::measure;

/// One `Map[K, V]` entry slot. The carrier is {entries, slots, capacity} (u64
/// each): `slots` entries were inserted since the storage was made, in insertion
/// order, at `entries + i × stride`. The entry tuple holds a u64 placement
/// meta (nonzero live, zero removed), the key and the value. The removed entry's key
/// and value have already been cleaned (SEM-5). Growth copies the live entries in order, so `slots` restarts at the
/// live count. The live count and the lookup index follow the `capacity` entries
/// in the same block, private to the map operations; cleanup reads only entries
/// and charges never count them (MEM-24: an entry is charged key + value + 16).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MapEntry {
    pub stride: u64,
    pub align: u64,
    pub meta: u64,
    pub key: u64,
    pub value: u64,
}

pub fn map_entry(shapes: &[Row], recipes: &[RecipeRow], k: &FieldTy, v: &FieldTy) -> MapEntry {
    let word = (8, 8, 8);
    let measured = [
        word,
        field_size(shapes, recipes, k),
        field_size(shapes, recipes, v),
    ];
    let align = measured.iter().map(|&(_, align, _)| align).max().unwrap();
    let (offsets, end) = place_in_order(&measured, &field_order(Repr::Own, &measured), 0)
        .expect("the front accepts the map-entry row");
    MapEntry {
        stride: align_up(end, align),
        align,
        meta: offsets[0],
        key: offsets[1],
        value: offsets[2],
    }
}

/// Native size, native alignment and logical size of an own-held field of type `ty`
/// whose shape is already accepted: what drop glue needs for an array's stride.
pub fn field_size(shapes: &[Row], recipes: &[RecipeRow], ty: &FieldTy) -> (u64, u64, u64) {
    held_size(shapes, recipes, Repr::Own, ty)
}

/// [`field_size`] of a field held by a value whose representation is `holder`.
pub fn held_size(
    shapes: &[Row],
    recipes: &[RecipeRow],
    holder: Repr,
    ty: &FieldTy,
) -> (u64, u64, u64) {
    PhysicalLayout::Native64.held_size(shapes, recipes, holder, ty)
}

/// The columns of `Columns(row)` storage, in field order: the front end gives a
/// `Columns` edge only to an own record row with fields, and stores each field in
/// its own column (a `Seq` edge holds every other row).
pub fn columns<'s>(shapes: &'s [Row], row: &'s FieldTy) -> Vec<&'s FieldTy> {
    if let FieldTy::Inline(t) = row
        && let Body::Record(fields) = &shapes[t.index()].body
        && !fields.is_empty()
    {
        return fields.iter().map(|f| &f.ty).collect();
    }
    vec![row]
}

/// Each column of `Columns[T]` storage with its native stride (see [`columns`]).
/// Column `k` of a block of capacity `c` starts at the sum, over the columns
/// before it, of `c × stride` rounded up to 8; the block is that sum over all of
/// them. Its charge is `Seq(T)`'s, `c × logical(T)` rounded up to 8 (MEM-24).
pub fn column_strides(shapes: &[Row], recipes: &[RecipeRow], row: &FieldTy) -> Vec<(FieldTy, u64)> {
    columns(shapes, row)
        .into_iter()
        .map(|c| (c.clone(), field_size(shapes, recipes, c).0))
        .collect()
}

/// SEM-4: a `List` of a zero-sized element has no element storage (its capacity is
/// 2^64 - 1 from creation and nothing is admitted), so it has nothing to clean.
pub fn storage_free(shapes: &[Row], ty: &FieldTy) -> bool {
    matches!(ty, FieldTy::Seq(e) | FieldTy::Columns(e) if ZeroSizes::default().field(shapes, e))
}

fn needs_drop(shapes: &[Row], ty: &FieldTy, out: &Computed<'_>) -> bool {
    drops(
        shapes,
        ty,
        &|t| done(out, t).drop.is_some(),
        &mut out.effects.borrow_mut().zero,
    )
}

/// How the block an owning edge points at is cleaned, which fixes the native prefix it
/// needs (crate `hirsel-core-ir`, "Cleanup classes").
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Cleanup {
    /// Cleaning the block drops nothing: a free alone, nothing to resume, no frame.
    Terminal,
    /// A non-terminal `Box`, `Rc` or `Arc` payload: one fixed-size root whose recipe,
    /// charge and payload offset the edge's type fixes. Also every `own fn`
    /// environment: its first word names its own fixed descriptor, since the edge
    /// does not fix its captures.
    Fixed,
    /// Non-terminal `Seq` or `Map` storage: its extent is not fixed by the edge.
    Dynamic,
    /// A `Box`, `Rc` or `Arc` of a resource type: the resource block, with its own
    /// prefix and cleanup.
    Resource,
}

/// Whether cleaning the block `edge` owns is a free with nothing to drop
/// ([`cleanup_class`] is [`Cleanup::Terminal`]).
pub fn terminal(shapes: &[Row], recipes: &[RecipeRow], edge: &FieldTy) -> bool {
    cleanup_class(shapes, recipes, edge) == Some(Cleanup::Terminal)
}

/// The cleanup class of the block an owning edge (`Box`, `Rc`, `Arc`, `Seq`, `Map`,
/// `OwnFn`) points at; `None` for an edge that owns no block. Terminal is a `Box` or
/// counted payload whose type has no drop recipe, `Seq` storage of elements that need no
/// drop (`String` and `Bytes` buffers, a `List` of plain elements), or `Map` storage whose
/// keys and values need none. Derived, never stored.
pub fn cleanup_class(shapes: &[Row], recipes: &[RecipeRow], edge: &FieldTy) -> Option<Cleanup> {
    let drop = |t: TypeRef| recipes[t.index()].drop.is_some();
    let mut zero = ZeroSizes::default();
    Some(match edge {
        FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) => {
            if shapes[t.index()].repr == Repr::Resource {
                Cleanup::Resource
            } else if drop(*t) {
                Cleanup::Fixed
            } else {
                Cleanup::Terminal
            }
        }
        FieldTy::FrozenBytes => Cleanup::Terminal,
        FieldTy::Seq(e) | FieldTy::Columns(e) if !drops(shapes, e, &drop, &mut zero) => {
            Cleanup::Terminal
        }
        FieldTy::Map(k, v)
            if !drops(shapes, k, &drop, &mut zero) && !drops(shapes, v, &drop, &mut zero) =>
        {
            Cleanup::Terminal
        }
        FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => Cleanup::Dynamic,
        FieldTy::OwnFn => Cleanup::Fixed,
        _ => return None,
    })
}

/// Whether a value of `ty` has anything to drop, given which rows have a recipe.
fn drops(
    shapes: &[Row],
    ty: &FieldTy,
    drop: &dyn Fn(TypeRef) -> bool,
    zero: &mut ZeroSizes,
) -> bool {
    match ty {
        FieldTy::Seq(e) | FieldTy::Columns(e) => !zero.field(shapes, e),
        FieldTy::FrozenBytes => true,
        FieldTy::Inline(t) => !matches!(shapes[t.index()].repr, Repr::Compact(_)) && drop(*t),
        FieldTy::Handle(Handle::Capability) => false,
        FieldTy::Box(_)
        | FieldTy::Rc(_)
        | FieldTy::Arc(_)
        | FieldTy::Shared(_)
        | FieldTy::Map(..)
        | FieldTy::OwnFn
        | FieldTy::Handle(_) => true,
        FieldTy::Array(e, n) => *n > 0 && drops(shapes, e, drop, zero),
        _ => false,
    }
}

fn drop_recipe(
    shapes: &[Row],
    shape: &Shape,
    rows: &[&[Field]],
    offsets: &[Vec<u64>],
    out: &Computed<'_>,
    this: TypeRef,
) -> Option<DropRecipe> {
    // A resource always cleans its block, cell and grant.
    let any = shape.repr == Repr::Resource || shape.finalizer.is_some();
    let drops = |row: &[Field], offs: &[u64]| {
        row.iter()
            .enumerate()
            .filter(|(_, f)| needs_drop(shapes, &f.ty, out))
            .map(|(i, f)| FieldDrop {
                field: i as u32,
                offset: offs[i],
                ty: f.ty.clone(),
            })
            .collect::<Vec<_>>()
    };
    let mut fields = if let ([row], [offs]) = (rows, offsets) {
        let row = drops(row, offs);
        if row.is_empty() && !any {
            return None;
        }
        vec![row]
    } else {
        rows.iter()
            .zip(offsets)
            .map(|(row, offs)| drops(row, offs))
            .collect()
    };
    // Order only needs proving when one case has more than one drop.
    if fields.iter().any(|r| r.len() > 1) && out.effects.borrow_mut().effectful(shapes, this) {
        for row in &mut fields {
            row.reverse();
        }
    }
    (any || fields.iter().any(|r| !r.is_empty())).then_some(DropRecipe {
        finalizer: shape.finalizer,
        fields,
    })
}

fn compact(
    shapes: &[Row],
    shape: &Shape,
    declared: Width,
    out: &Computed<'_>,
) -> Result<Recipe, LayoutError> {
    let rows = cases(shape);
    if matches!(shape.body, Body::Record(ref f) if f.is_empty()) {
        return Err(LayoutError::Empty {
            ty: shape.name.clone(),
        });
    }
    // The compact encoding is public (MEM-9): a variant's tag is its ordinal, except
    // MEM-10's optional link, two cases of which one is empty and the other one link,
    // whose empty case is the zero distance no link holds.
    let link_option = match rows.as_slice() {
        [a, b] if matches!(shape.body, Body::Variant(_)) => match (a, b) {
            ([], [f]) if matches!(f.ty, FieldTy::Link(_)) => Some(1),
            ([f], []) if matches!(f.ty, FieldTy::Link(_)) => Some(0),
            _ => None,
        },
        _ => None,
    };
    let encode = |w: Width| -> Result<Compact, LayoutError> {
        let tag = match link_option {
            Some(dataful) => Some(Tag {
                offset: 0,
                width: w.bytes(),
                encoding: Encoding::Niche {
                    dataful,
                    first: 1 - dataful,
                    last: 1 - dataful,
                    start: 0,
                },
            }),
            None => matches!(shape.body, Body::Variant(_)).then(|| Tag {
                offset: 0,
                width: tag_width(rows.len()),
                encoding: Encoding::Direct,
            }),
        };
        let start = match tag {
            Some(Tag {
                width,
                encoding: Encoding::Direct,
                ..
            }) => width,
            _ => 0,
        };
        let mut fields = Vec::with_capacity(rows.len());
        let mut extents = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut pos = Pos::At(start);
            let mut cfs = Vec::with_capacity(row.len());
            for (i, f) in row.iter().enumerate() {
                let size = compact_size(shapes, shape, f, &f.ty, w, false, out)?;
                let next = match (&size, pos) {
                    (Size::Fixed(n), Pos::At(o)) => Pos::At(
                        o.checked_add(*n)
                            .ok_or_else(|| err(shape, f, "logical size exceeds 2^64 - 1 bytes"))?,
                    ),
                    (Size::Fixed(n), Pos::After { field, plus }) => Pos::After {
                        field,
                        plus: plus
                            .checked_add(*n)
                            .ok_or_else(|| err(shape, f, "logical size exceeds 2^64 - 1 bytes"))?,
                    },
                    (_, _) => Pos::After {
                        field: i as u32,
                        plus: 0,
                    },
                };
                cfs.push(CField { pos, size });
                pos = next;
            }
            extents.push(match pos {
                // The optional link's empty case is its zero word.
                Pos::At(_) if link_option.is_some() && row.is_empty() => Some(w.bytes()),
                Pos::At(n) => Some(n),
                Pos::After { .. } => None,
            });
            fields.push(cfs);
        }
        let fixed_extent = match extents.first() {
            Some(Some(e)) if extents.iter().all(|x| *x == Some(*e)) => Some(*e),
            _ => None,
        };
        Ok(Compact {
            width: w,
            tag,
            fields,
            fixed_extent,
        })
    };
    let at = [
        encode(Width::U16)?,
        encode(Width::U32)?,
        encode(Width::U64)?,
    ];
    let fixed_extent = at[declared.index()].fixed_extent;
    if fixed_extent.is_some_and(|e| e > declared.max_blob()) {
        return Err(LayoutError::TooLarge {
            ty: shape.name.clone(),
        });
    }
    Ok(Recipe {
        layout: Layout::Compact(CompactSet { declared, at }),
        logical_size: fixed_extent,
        plain: true,
        drop: None,
    })
}

fn compact_size(
    shapes: &[Row],
    shape: &Shape,
    f: &Field,
    ty: &FieldTy,
    w: Width,
    element: bool,
    out: &Computed<'_>,
) -> Result<Size, LayoutError> {
    Ok(match ty {
        FieldTy::Scalar(s) => Size::Fixed(s.size()),
        FieldTy::Link(_) if element => {
            return Err(err(
                shape,
                f,
                "a link is a field, never an element (MEM-10)",
            ));
        }
        FieldTy::Link(t) => {
            if !matches!(shapes[t.index()].repr, Repr::Compact(_)) {
                return Err(err(
                    shape,
                    f,
                    "a link targets a compact type in the same blob",
                ));
            }
            Size::Fixed(w.bytes())
        }
        FieldTy::Inline(t) if element && shapes[t.index()].repr == Repr::Own => {
            match packed_plain(shapes, *t)
                .map_err(|()| err(shape, f, "logical size exceeds 2^64 - 1 bytes"))?
            {
                Some(n) => Size::Fixed(n),
                None => {
                    return Err(err(
                        shape,
                        f,
                        "a sequence element must have a packed encoding",
                    ));
                }
            }
        }
        FieldTy::Inline(t)
            if element
                && matches!(shapes[t.index()].repr, Repr::Compact(_))
                && out.get(*t).is_none() =>
        {
            Size::Inline(*t)
        }
        FieldTy::Inline(t) => match &done(out, *t).layout {
            Layout::Compact(set) => set.at(w).fixed_extent.map_or(Size::Inline(*t), Size::Fixed),
            Layout::Fixed(_) => match packed_plain(shapes, *t)
                .map_err(|()| err(shape, f, "logical size exceeds 2^64 - 1 bytes"))?
            {
                Some(n) if element => Size::Fixed(n),
                _ => {
                    return Err(err(
                        shape,
                        f,
                        "a compact type holds only compact data inline; an element is packed",
                    ));
                }
            },
        },
        FieldTy::Text => Size::FixedSpan { stride: 1 },
        FieldTy::Array(..) => {
            return Err(err(
                shape,
                f,
                "a compact type holds no inline array (MEM-9)",
            ));
        }
        FieldTy::FixedSpan(e) => match compact_size(shapes, shape, f, e, w, true, out)? {
            Size::Fixed(stride) => Size::FixedSpan { stride },
            _ => return Err(err(shape, f, "FixedSpan elements have one fixed size")),
        },
        FieldTy::SeqSpan(e) | FieldTy::IndexedSpan(e) => {
            compact_size(shapes, shape, f, e, w, true, out)?;
            if matches!(ty, FieldTy::SeqSpan(_)) {
                Size::SeqSpan
            } else {
                Size::IndexedSpan
            }
        }
        _ => {
            return Err(err(
                shape,
                f,
                "a compact type holds no own, counted, resource or locator field",
            ));
        }
    })
}

/// MEM-12: the packed encoding of a plain record or tuple with at least one field,
/// each a scalar or such a record, as its fields back to back (MEM-9); its size.
fn packed_plain(shapes: &[Row], t: TypeRef) -> Result<Option<u64>, ()> {
    let shape = &shapes[t.index()];
    let Body::Record(fields) = &shape.body else {
        return Ok(None);
    };
    if shape.repr != Repr::Own || fields.is_empty() {
        return Ok(None);
    }
    let mut size = 0u64;
    for field in fields {
        let bytes = match &field.ty {
            FieldTy::Scalar(x) => Some(x.size()),
            FieldTy::Inline(t) => packed_plain(shapes, *t)?,
            _ => None,
        };
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        size = size.checked_add(bytes).ok_or(())?;
    }
    Ok(Some(size))
}

/// Bytes a compact value occupies, read from its blob: the walk the recipe
/// describes. `read_w(offset)` loads a `W`-width unsigned integer at `offset` from
/// the value's start. This is the definition both native engines and the evaluator
/// implement; it is also how tests derive expected extents of hand-built blobs.
pub fn compact_extent(
    recipes: &[RecipeRow],
    ty: TypeRef,
    w: Width,
    base: u64,
    read_w: &dyn Fn(u64) -> u64,
    read_tag: &dyn Fn(u64, u64) -> u64,
) -> u64 {
    let Layout::Compact(set) = &recipes[ty.index()].layout else {
        panic!("compact_extent of a fixed layout")
    };
    let c = set.at(w);
    if let Some(e) = c.fixed_extent {
        return e;
    }
    let case = c
        .tag
        .map_or(0, |t| case_of(&t, read_tag(base + t.offset, t.width))) as usize;
    let row = &c.fields[case];
    let ends = field_ends(recipes, c, row, base, read_w, read_tag);
    ends.last()
        .copied()
        .unwrap_or(base + c.tag.map_or(0, |t| t.width))
        - base
}

/// Absolute start of every field of `row` for a value at `base`.
pub fn compact_starts(
    recipes: &[RecipeRow],
    c: &Compact,
    row: &[CField],
    base: u64,
    read_w: &dyn Fn(u64) -> u64,
    read_tag: &dyn Fn(u64, u64) -> u64,
) -> Vec<u64> {
    let ends = field_ends(recipes, c, row, base, read_w, read_tag);
    row.iter()
        .map(|f| match f.pos {
            Pos::At(o) => base + o,
            Pos::After { field, plus } => ends[field as usize] + plus,
        })
        .collect()
}

fn field_ends(
    recipes: &[RecipeRow],
    c: &Compact,
    row: &[CField],
    base: u64,
    read_w: &dyn Fn(u64) -> u64,
    read_tag: &dyn Fn(u64, u64) -> u64,
) -> Vec<u64> {
    let w = c.width.bytes();
    let mut ends: Vec<u64> = Vec::with_capacity(row.len());
    for f in row {
        let start = match f.pos {
            Pos::At(o) => base + o,
            Pos::After { field, plus } => ends[field as usize] + plus,
        };
        let len = match &f.size {
            Size::Fixed(n) => *n,
            Size::FixedSpan { stride } => w + read_w(start) * stride,
            Size::SeqSpan => 2 * w + read_w(start + w),
            Size::IndexedSpan => 2 * w + read_w(start) * w + read_w(start + w),
            Size::Inline(t) => compact_extent(recipes, *t, c.width, start, read_w, read_tag),
        };
        ends.push(start + len);
    }
    ends
}
