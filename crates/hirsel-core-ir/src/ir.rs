//! The CoreIR data types. Extracted from `hirsel-lir/src/ir.rs` (u32 ID arenas,
//! typed pools, immutable values plus mutable slots, block parameters, edges with
//! arguments, source anchors); WHY-NEW-FORM.md lists, per LIR opcode, what was kept,
//! rewritten or deleted.
//!
//! Values are defined exactly once and hold a scalar, pointer or fixed vector; aggregates live in
//! slots or behind pointers and are reached through addresses. Slots are ordinary
//! memory: a read names no "reaching version", so a producer need not build SSA for
//! slots or prove liveness before emitting.

mod flow;
pub use crate::static_data::StaticValue;
pub(crate) use flow::{for_each_successor, successors};
mod allocation;
mod closed;
mod closure;
pub(crate) use closure::ClosureKind;
pub use closure::{Closure, ClosureHook, ClosureRow};
mod host_op;
mod marks;
mod stack;
pub use stack::{STACK_LEAF_SLOT_BYTES, frame_slot_bytes, specialize_stack_leaves};
mod runtime_types;
mod simd;
pub use allocation::*;
pub use closed::CLOSED;
pub use host_op::{HostOp, host_drop_symbol};
pub use marks::without_marks;
pub use runtime_types::{RtOp, Wait};
pub use simd::SimdOp;

use crate::decode::{Debit, DecodeResult};
use hirsel_core_ids::{ContentHash, DefPath};
pub use hirsel_core_layout::{Carried, Row, Scalar, Shape, Ty, Vector};
use hirsel_core_layout::{FieldTy, FuncRef, TypeRef};
use std::collections::HashMap;
use std::marker::PhantomData;

macro_rules! ids { ($($(#[$doc:meta])* $name:ident),* $(,)?) => {$(
    $(#[$doc])*
    #[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
    pub struct $name(pub u32);
    impl $name {
        pub const fn index(self) -> usize {
            self.0 as usize
        }
    }
)*}; }
ids!(
    /// An immutable value of one body.
    ValueId,
    /// A mutable storage slot of one body (a local, a temporary, a destination).
    SlotId,
    /// A computed address: base plus projection steps.
    AddressId,
    BlockId,
    /// A control edge with its block arguments, in `Body::edges`.
    EdgeId,
    /// A call site in `Body::calls`.
    CallId,
    /// A function (defined or external) in `Module::functions`.
    FuncId,
    /// Read-only static data in `Module::statics`.
    StaticId,
    /// A signature row in `Module::signatures`.
    SigId,
    /// An instance row in `Module::instances`.
    InstanceId,
    /// A source item in `Module::items` (debug identity).
    ItemId,
    /// A declared type in `Module::types`: its shape, from which
    /// `hirsel_core_layout::compute` derives the layout and drop recipe.
    TypeId,
);

/// A typed range in one of a body's pools (LIR `PoolRange`, unchanged).
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(bound = "")]
pub struct PoolRange<T> {
    pub start: u32,
    pub len: u32,
    _element: PhantomData<fn() -> T>,
}
impl<T> PoolRange<T> {
    pub const EMPTY: Self = Self::new(0, 0);
    pub const fn new(start: u32, len: u32) -> Self {
        Self {
            start,
            len,
            _element: PhantomData,
        }
    }
    /// The range's elements, or None if it reaches outside `pool`.
    pub fn get<'a>(&self, pool: &'a [T]) -> Option<&'a [T]> {
        let start = self.start as usize;
        pool.get(start..start.checked_add(self.len as usize)?)
    }
    /// Append `items` to `pool` and return their range.
    pub fn push(pool: &mut Vec<T>, items: impl IntoIterator<Item = T>) -> Self {
        let start = pool.len() as u32;
        pool.extend(items);
        Self::new(start, pool.len() as u32 - start)
    }
}
impl<T> Clone for PoolRange<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for PoolRange<T> {}
impl<T> PartialEq for PoolRange<T> {
    fn eq(&self, other: &Self) -> bool {
        (self.start, self.len) == (other.start, other.len)
    }
}
impl<T> Eq for PoolRange<T> {}
impl<T> std::hash::Hash for PoolRange<T> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self.start, self.len).hash(state);
    }
}
impl<T> std::fmt::Debug for PoolRange<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}..+{}", self.start, self.len)
    }
}

/// The type of a slot or of the place an address names.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PlaceTy {
    Value(Ty),
    /// A declared type laid out by its recipe (FORM v1).
    Declared(TypeId),
}

/// One projection step; indices are already-evaluated values (LIR `ProjectionStep`
/// without `Slot` and `FlatAt`, which were library-unit and old-flat steps).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Step {
    /// Follow the pointer stored at this place.
    Deref,
    Field(u32),
    /// A field of one case of a variant (FORM v1b): the payload projection. The
    /// producer tests the case first (`case`); the step itself checks nothing.
    CaseField {
        case: u32,
        field: u32,
    },
    /// Raw storage: the element at this index, at the stride of the address's place
    /// type. Unchecked; a collection's producer tests its length first.
    Index(ValueId),
    /// An element of an inline array place (`Inline[T, n]`, SEM-9, FORM v1b): fails
    /// with `Bounds` when the index is not below `n`, at the `Address` instruction.
    Element(ValueId),
    /// Compact data (FORM v1b): the place this many bytes further on. Blob bytes have
    /// no alignment (MEM-9), so a read, store or copy through an address with a
    /// `byte` step is unaligned. Unchecked.
    Byte(ValueId),
    /// One word of the `seq` field this place is (FORM #113): last in its address,
    /// whose type is the word's (`ptr` data, `u64` len and capacity). An own `List`
    /// or `String` carrier's words are reached this way, so the evaluator checks
    /// `len <= capacity <= charge::seq_len_bound(size(T))` (logical size, SEM-4 and
    /// MEM-24) and an engine may assume it.
    Seq(SeqWord),
}

/// A word of the 24-byte `seq` carrier: data, len, capacity at bytes 0, 8, 16.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SeqWord {
    Data,
    Len,
    Cap,
}

impl SeqWord {
    pub const fn offset(self) -> u64 {
        match self {
            Self::Data => 0,
            Self::Len => 8,
            Self::Cap => 16,
        }
    }
    pub const fn ty(self) -> Ty {
        match self {
            Self::Data => Ty::Ptr,
            Self::Len | Self::Cap => Ty::Scalar(Scalar::U64),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AddressBase {
    Slot(SlotId),
    /// The place a pointer value points at.
    Value(ValueId),
    Address(AddressId),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct AddressInfo {
    pub base: AddressBase,
    pub steps: PoolRange<Step>,
    pub ty: PlaceTy,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum UnaryOp {
    /// Integer negation fails on signed MIN and is refused on unsigned kinds;
    /// float negation flips the sign bit.
    Neg,
    /// Boolean not.
    Not,
    BitNot,
}

/// Scalar binary operations (LIR `BinaryOp` without the comparisons, which are
/// `CompareOp`). Integer `Add`..`Shr` fail as SEM-1 says: `Overflow` on an
/// out-of-range result, on signed `MIN / -1` and on a shift count outside
/// `0..width`; `Division` on a zero divisor. `Div` truncates toward zero and `Rem`
/// takes the dividend's sign; `MIN rem -1` is 0 and does not fail. Float forms are
/// exact IEEE.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
    BitAnd,
    BitOr,
    BitXor,
    /// IEEE 754-2019 minimum/maximum/minimumNumber/maximumNumber on floats;
    /// the ordinary minimum/maximum on integers.
    Min,
    Max,
    MinNumber,
    MaxNumber,
    /// Rotates an integer left by the unsigned count modulo its width. Never fails.
    Rotl,
    /// Upper 64 bits of the exact product of two u64 operands. Never fails.
    MulHigh,
}
impl BinaryOp {
    /// Whether the op on operands of `ty` can fail and so names a failure block.
    pub fn can_fail(self, ty: Ty) -> bool {
        ty.int().is_some()
            && matches!(
                self,
                Self::Add | Self::Sub | Self::Mul | Self::Div | Self::Rem | Self::Shl | Self::Shr
            )
    }
}

/// Comparison of two scalars of one kind, or two pointers (Eq/Ne only). Floats
/// compare by IEEE: an unordered pair makes every op but `Ne` false.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// LIR `ConvertMode`; see its documentation for each mode's exact result. A `char`
/// converts to and from `u32` only (`char.to_u32`, `char.from_u32`), by `Widen` and
/// `TryNarrow`; no other mode takes a `char`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ConvertMode {
    /// The same value at a type that holds every value of the operand; `char` to
    /// `u32` is its code point.
    Widen,
    Truncate,
    /// `flag` (bool) is true exactly when the operand is representable. `u32` to
    /// `char`: true exactly for a Unicode scalar value (0..=0xD7FF, 0xE000..=0x10FFFF),
    /// and the value is then the operand, else 0, so no invalid `char` exists.
    TryNarrow,
    /// `float.to_<int>` (SEM-2) to any integer type: the value truncated toward
    /// zero, and `flag` (u8): 0 in range, 1 NaN, 2 out of range (infinities
    /// included). The value is 0 unless the flag is 0.
    FloatToInt,
    IntToFloat,
    Reinterpret,
    FloatResize,
}

/// The lower-bound test of `FloatToInt` on the operand itself, so a backend needs no
/// trunc: for an integer `low`, trunc(x) >= low iff x > low - 1, and where low - 1 is
/// not representable no float lies strictly between it and `low`, so iff x >= low.
/// Returns the bound and whether the test is strict. `single`: an f32 operand.
pub fn float_to_int_floor(low: f64, single: bool) -> (f64, bool) {
    let below = low - 1.0;
    if below != low && (!single || f64::from(below as f32) == below) {
        (below, true)
    } else {
        (low, false)
    }
}

/// Overflow behaviour of `IntArith` (LIR `ArithMode`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ArithMode {
    Wrapping,
    Saturating,
    /// The wrapped result and a bool flag, true exactly on overflow.
    Checked,
}

/// The ops `IntArith` admits (LIR used `BinaryOp` and a validator rule).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    /// Checked only (`int.checked_div`): the flag is set on a zero divisor or
    /// `MIN / -1`, and the value is then 0.
    Div,
}

/// LIR `ScalarUnaryOp`, plus `RoundEven`: IEEE 754 roundToIntegralTiesToEven
/// (`float.round_even`); `Round` rounds ties away from zero (`float.round`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ScalarUnaryOp {
    Sqrt,
    Floor,
    Ceil,
    Trunc,
    Round,
    RoundEven,
    Abs,
    LeadingZeros,
    TrailingZeros,
    CountOnes,
    SwapBytes,
    ReverseBits,
}
impl ScalarUnaryOp {
    pub const fn is_float(self) -> bool {
        matches!(
            self,
            Self::Sqrt
                | Self::Floor
                | Self::Ceil
                | Self::Trunc
                | Self::Round
                | Self::RoundEven
                | Self::Abs
        )
    }
}

/// How a read uses its place.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ReadMode {
    /// Plain bits; the place is unchanged.
    Bits,
    /// Move out: the place is uninitialized afterwards (its owner moved).
    Take,
}

/// An instruction. A `fail` block is the failure successor of an operation that
/// can fail; the block takes no parameters in FORM v0 and what it does (cause
/// storage, cleanup, propagation) is FORM v1.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Inst {
    /// The bits of a scalar of the result's type (floats by their IEEE bits,
    /// signed integers two's complement in the low bits, bool 0 or 1, char its
    /// scalar value).
    Const {
        result: ValueId,
        bits: u64,
    },
    /// A pointer to read-only static data.
    ReadStatic {
        result: ValueId,
        data: StaticId,
    },
    /// A function's code pointer.
    FunctionRef {
        result: ValueId,
        function: FuncId,
    },
    /// The address of `function`'s static descriptor (PROG-9): read-only words
    /// `{code, length, revision}` then the `length` bytes of `identity`, where
    /// `code` is `function`'s code pointer, `identity` is its identity bytes and
    /// `revision` addresses its revision carrier ([`revision_symbol`]). A program
    /// has one descriptor per function: every unit that refers to it defines it
    /// weak beside the function's code identity, and the linker keeps one, so
    /// two descriptors' addresses are equal exactly when their functions are.
    DescriptorRef {
        result: ValueId,
        function: FuncId,
        identity: StaticId,
        /// Set where `function` is made a plain `fn(take X) -> R` value.
        spawn: Option<SpawnTypes>,
    },
    Unary {
        result: ValueId,
        op: UnaryOp,
        operand: ValueId,
        fail: Option<BlockId>,
    },
    Binary {
        result: ValueId,
        op: BinaryOp,
        left: ValueId,
        right: ValueId,
        fail: Option<BlockId>,
    },
    Compare {
        result: ValueId,
        op: CompareOp,
        left: ValueId,
        right: ValueId,
    },
    Convert {
        result: ValueId,
        flag: Option<ValueId>,
        operand: ValueId,
        mode: ConvertMode,
    },
    IntArith {
        result: ValueId,
        flag: Option<ValueId>,
        op: ArithOp,
        mode: ArithMode,
        left: ValueId,
        right: ValueId,
    },
    /// `left * right + addend`, rounded once.
    MulAdd {
        result: ValueId,
        left: ValueId,
        right: ValueId,
        addend: ValueId,
    },
    ScalarUnary {
        result: ValueId,
        op: ScalarUnaryOp,
        operand: ValueId,
    },
    /// Evaluate an address. An `element` step's bounds check runs here (failing
    /// to `fail`); `index` steps are raw and never fail.
    Address {
        address: AddressId,
        fail: Option<BlockId>,
    },
    Read {
        result: ValueId,
        address: AddressId,
        mode: ReadMode,
    },
    Store {
        address: AddressId,
        value: ValueId,
    },
    /// The slot's storage begins; its content is uninitialized.
    StorageLive {
        slot: SlotId,
    },
    StorageDead {
        slot: SlotId,
    },
    /// Set or clear bit `field` of an initialization mask (an integer value).
    UpdateMask {
        result: ValueId,
        mask: ValueId,
        field: u32,
        initialized: bool,
    },
    Call {
        call: CallId,
    },
    /// FORM v1b: the address of a place, as a pointer value (a view's bytes, a
    /// locator's blob).
    Pointer {
        result: ValueId,
        address: AddressId,
    },

    // ---- FORM v1a ----
    /// Admit `charge` and allocate a block of `size` bytes (a `u64` value: a
    /// sized destination's `n` and a text's length are known only at run time)
    /// aligned to `align`
    /// (MEM-21). On refusal `result` is null and `available` is the room left in the
    /// limit tried (MEM-22), and nothing is allocated; on success `available` is 0. It
    /// never fails: the producer raises `Capacity` on a null result where the source
    /// operation raises (MEM-21).
    Alloc {
        result: ValueId,
        available: ValueId,
        /// Optional opaque payer-entry token, for a region writer only.
        region_entry: Option<ValueId>,
        kind: AllocKind,
        place: AllocPlace,
        charge: ValueId,
        /// Exact logical charge exceeds u64; admission refuses even at MAX room.
        /// Ordinary/counted and region storage only; a resource has a fixed total.
        overflow: Option<ValueId>,
        size: ValueId,
        align: u64,
    },
    /// Free an own, counted or resource block and refund `charge` to the limit its
    /// record leads to (MEM-20, MEM-23). Never fails. A resource's refund leaves out
    /// a cause cell that holds a cause and a grant its finalizer already settled.
    Free {
        block: ValueId,
        charge: ValueId,
    },
    /// Admit room for a lexical frame slot. On success the slot owes the
    /// admitted charge. With `replace`, success also refunds the previous
    /// charge, after admitting the whole new charge. Refusal leaves it alone.
    /// The block branches directly on `admitted`.
    FrameAdmit {
        storage: AddressId,
        admitted: ValueId,
        available: ValueId,
        charge: ValueId,
        overflow: Option<ValueId>,
        replace: bool,
    },
    /// Test whether the frame slot owes a refund. The block branches directly
    /// on this result, so the verifier can refine the obligation on each edge.
    FrameActive {
        storage: AddressId,
        result: ValueId,
    },
    /// Return the charge admitted for this frame slot to the lexical limit.
    /// Consumes the obligation and leaves the storage in place.
    FrameRefund {
        storage: AddressId,
    },
    /// Copy `bytes` bytes from the place `from` to the place `to`. The two ranges
    /// are the same or do not overlap (the evaluator stops the run otherwise). A move of a non-plain value is this copy; the source is then moved
    /// out and its drop flag cleared by the producer. Growth copies the old storage.
    Copy {
        to: AddressId,
        from: AddressId,
        bytes: ValueId,
    },
    /// `grow` (crate docs, "Growth"): replace the storage the sequence carrier at
    /// `carrier` owns (its capacity is not 0) with a block of `size` bytes for
    /// `capacity` elements, consuming the old one. It admits `charge` as `alloc ..
    /// like` the old block does, the whole charge before any refund. On refusal
    /// `result` is null, `available` the room left, and the carrier, its block and
    /// its elements are unchanged; it never fails, as `alloc`. On success the first `moved` bytes (the carrier's
    /// length times its element's stride) are the new block's, the carrier holds the
    /// new data and `capacity`, and then the old block is dead, even at an unchanged
    /// address, and `refund` (its charge) goes back to the limit its record leads to.
    Grow {
        result: ValueId,
        available: ValueId,
        carrier: AddressId,
        charge: ValueId,
        overflow: Option<ValueId>,
        size: ValueId,
        align: u64,
        capacity: ValueId,
        moved: ValueId,
        refund: ValueId,
    },
    // ---- FORM v1b (frozen) ----
    /// The case number (`u32`, declaration order from 0) of the variant value at
    /// `address`, a place of an own, resource, stable or scoped variant type. Its
    /// layout is private (MEM-13); a producer never reads the tag bytes itself.
    Case {
        result: ValueId,
        address: AddressId,
    },
    /// Make the variant place at `address` hold case `case`; its payload fields are
    /// then stored through `CaseField` addresses. Constructing writes the case first
    /// or last, as the producer likes: nothing reads the place until it is complete.
    /// Under a niche the data case writes nothing and an empty case's word overlaps
    /// the payload (crate docs, "Variants").
    SetCase {
        address: AddressId,
        case: u32,
    },
    /// Open a region (MEM-1); `result` is its handle, a value never stored.
    RegionOpen {
        result: ValueId,
    },
    /// Free and refund everything allocated in the region at once (MEM-8).
    RegionClose {
        region: ValueId,
    },
    /// `finish_trim` (MEM-4): lower the retained charge of the region block `block`
    /// to `charge`, refunding the difference to the limit its record leads to
    /// (MEM-20), whatever limit is current. `charge` is at most the block's charge.
    /// Moves nothing and never fails; the region's close refunds the rest.
    Trim {
        block: ValueId,
        region: ValueId,
        entry: ValueId,
        previous: ValueId,
        charge: ValueId,
    },
    // ---- FORM v1a ----
    /// Enter `bound bytes n`: admit `bytes` against the current limit and make a new
    /// limit of that size current (MEM-25). `admitted` is false, `available` the
    /// room, and no limit is entered when the admission is refused; on success
    /// `available` is 0.
    LimitEnter {
        admitted: ValueId,
        available: ValueId,
        bytes: ValueId,
    },
    /// Leave the innermost bound scope: refund its unused part to the parent and
    /// hand its record over (MEM-20). Never fails.
    LimitExit,
    /// Clean the value at `address` by its type's drop recipe (FAIL-8): the
    /// finalizer under its grant, then fields in the recipe's order (reverse
    /// declaration order wherever cleanup can observe it), then the value's own
    /// block. A finalizer failure still cleans the fields and then
    /// takes `fail` (FAIL-12); the cause is already in the chain.
    Drop {
        address: AddressId,
        ty: TypeId,
        fail: Option<BlockId>,
    },
    /// Add a holder to a counted node (MEM-16); past `2^64 - 1` holders is a run stop.
    Share {
        node: ValueId,
        kind: Counted,
    },
    /// Drop a holder; at zero clean the payload of type `ty` with a constant-stack
    /// worklist and refund each node (MEM-16). Never fails and runs no user code: a
    /// shareable payload holds no resource.
    Release {
        node: ValueId,
        kind: Counted,
        ty: TypeId,
    },
    /// Uniqueness test shared by `try_unwrap` and `with_unique`: true exactly
    /// when this is the only holder. It leaves the node and payload in place.
    /// `try_unwrap` separately moves the payload out and frees the node;
    /// `with_unique` lends the payload mutably while keeping the holder.
    TryUnwrap {
        result: ValueId,
        node: ValueId,
        kind: Counted,
    },
    // ---- FORM v1c ----
    /// `mark a, vN, live|empty : ty`: the `count` consecutive slots from `address`,
    /// each a place of `ty` at its size's stride, now hold a value (`live`, after a
    /// put or a move in) or none (`empty`, after a take or a move out). Only core's
    /// slot kernels emit it. It has no run-time effect: engines emit nothing for
    /// it, and the evaluator keeps it as a liveness shadow that stops the run on a
    /// take of an empty slot, a put over a live one, a read of an empty one and a
    /// free of a block with a live one (crate docs, "Slot kernels").
    Mark {
        address: AddressId,
        count: ValueId,
        live: bool,
        ty: PlaceTy,
    },
    /// `unmark a, vN, live|empty : ty`: the inverse of `mark`. The `count` slots from
    /// `address` leave the liveness shadow and is ordinary storage again, and the kernel
    /// states which way it leaves: `live` (a value the storage now holds) or `empty`.
    /// Like `mark` it has no run-time effect; the evaluator stops the run when the
    /// shadow shows the other state, and a slot never marked passes.
    Unmark {
        address: AddressId,
        count: ValueId,
        live: bool,
        ty: PlaceTy,
    },
    /// One MEM-30 source call, loop latch or entry from core into user code.
    /// The attempted step fails before the source operation when exhausted.
    Step {
        fail: Option<BlockId>,
    },
    /// Relocate frame-backed sequence storage to the heap on a move-out,
    /// transferring its existing payer and charge. Other layouts and storage
    /// are already movable. The typed place may be closed from a generic body.
    PromoteFrame {
        carrier: AddressId,
    },
    /// An engine-private byte count. Resolve it from the shared layout recipe
    /// before running code or selecting machine instructions.
    LayoutConst {
        result: ValueId,
        query: LayoutQuery,
    },
    /// The `W` of a compact blob holding an encoding of `ty` (a compact type's
    /// place row, MEM-9): `word`, the blob's header word the body read.
    CompactWidth {
        result: ValueId,
        word: ValueId,
        ty: TypeId,
    },
    /// One vector value operation. The two loads take the address of the first
    /// lane, after the source operation's bounds check for Lanes.
    Simd {
        result: ValueId,
        op: SimdOp,
        first: ValueId,
        second: Option<ValueId>,
        fail: Option<BlockId>,
    },
    /// Store the first count bytes of a vector at the byte place to, unaligned, after
    /// the source operation's bounds check and reservation for those bytes.
    PutLanes {
        to: AddressId,
        vector: ValueId,
        count: ValueId,
    },
    /// A symbolic dependency on a compiler-implemented definition lowered in
    /// this block. Its instructions do the work; this row carries its identity.
    BuiltinUse {
        definition: Box<DefPath>,
    },
    /// Completion of a user loop iteration. This marker has no runtime effect.
    LoopIteration,
    /// Copy `bytes` bytes from the place `from` to the place `to` as if through a
    /// temporary buffer, so the two ranges may overlap (memmove). Plain bytes only;
    /// it moves no ownership. Last, so no stored variant index moves (FORM #112).
    Move {
        to: AddressId,
        from: AddressId,
        bytes: ValueId,
    },
    /// A read hint for the byte `offset` (wrapping) past the pointer `data`. The
    /// address need not lie in any storage: it is not an access, it never fails and
    /// it has no observable effect, so an engine may emit nothing for it.
    Prefetch {
        data: ValueId,
        offset: ValueId,
    },
    /// FAIL-17: the entry of an activation of user code. When the activation's
    /// stack pointer, its whole frame already made, lies below the task's stack
    /// limit, the entry is refused: a `Stack` cause is recorded at the entry and
    /// control continues at `fail`, the cleanup of a failure before the body ran.
    /// [`specialize_stack_leaves`] discharges it for a bounded small leaf.
    StackCheck {
        fail: Option<BlockId>,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum LayoutQuery {
    /// The native stride of the field as held by an own value.
    FieldSize(FieldTy),
    /// The native stride of a declared value as carried in a slot.
    HeldSize(TypeId),
    /// The bytes of a fixed row's body, plus its fixed prefix.
    BlockSize { ty: TypeId, prefix: u64 },
    /// Number of elements that fit in the frame-backed List buffer. A row is
    /// eligible only if the frame holds the first growth of four elements.
    FrameCapacity(FieldTy),
    /// The index of the build's target in [`hirsel_core_layout::BuildTarget::ALL`]. Only a targeted
    /// selection reads it, and retention replaces it before any engine runs (PROG-6).
    Target,
}

/// The smallest `list.fill` span, in bytes, that lowers to `rt.zero_bytes`
/// (crate docs, "Zero fill"); shorter fills keep their store loop.
pub const ZERO_FILL_MIN: u64 = 1 << 16;

/// The primary cause a `Raise` records (FAIL-2). Overflow, Bounds and Division are
/// recorded by the instructions that raise them; Cancelled by the engine operations
/// that observe it.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RaiseCause {
    Unwrap,
    Bounds,
    /// `fail(msg)`: takes the `String` at the address.
    Fail(AddressId),
    /// A refused admission (MEM-21): `Capacity(c)` with `c`'s two `u64` words, the
    /// refused charge and the room left in the limit tried (MEM-22).
    Capacity {
        requested: ValueId,
        available: ValueId,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Callee {
    Direct(FuncId),
    /// A code pointer value, called with the call site's signature.
    Indirect(ValueId),
    /// A PACK-15 typed export adapter pointer, called with `(ctx, result_place, args...) -> u8`.
    PackExport(ValueId),
    /// An engine operation.
    Runtime(RtOp),
}

/// A call argument: a value, or the address of a place passed by address.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Arg {
    Value(ValueId),
    Address(AddressId),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct CallSite {
    pub callee: Callee,
    pub signature: SigId,
    pub args: PoolRange<Arg>,
    pub results: PoolRange<ValueId>,
    /// Where a failure of the callee continues; None propagates it
    /// out of this function with no cleanup here.
    pub fail: Option<BlockId>,
    /// The call is on a path the front knows is rarely taken: the arm of a
    /// growth check that runs only when a sequence or map is full. A hint
    /// with no behaviour; an engine may ignore it.
    pub cold: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Edge {
    pub target: BlockId,
    pub args: PoolRange<ValueId>,
    /// The front knows this edge is rarely taken: it enters the growth path of
    /// a list reserve, which runs only when the list lacks room. A hint with no
    /// behaviour; an engine may ignore it.
    pub cold: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SwitchArm {
    pub value: u64,
    pub edge: EdgeId,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Terminator {
    Jump(EdgeId),
    Branch {
        condition: ValueId,
        yes: EdgeId,
        no: EdgeId,
    },
    /// Arms in order, values distinct; `otherwise` takes every other value.
    Switch {
        value: ValueId,
        arms: PoolRange<SwitchArm>,
        otherwise: EdgeId,
    },
    /// The signature's results, in order.
    Return(PoolRange<ValueId>),
    /// FORM v1a: the point after a call whose signature is `never` (its block's last
    /// instruction), a read of a `Never` binder (FORM #31a), or an instruction that
    /// always fails (a failing narrow's overflowing add). Nothing reaches it.
    Unreachable,
    /// Record a cause in the chain (FAIL-10), then continue at `cleanup`, or
    /// propagate when there is none.
    Raise {
        cause: RaiseCause,
        cleanup: Option<BlockId>,
    },
    /// Leave the function failing; the caller continues at its call's `fail`.
    Propagate,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Block {
    pub params: PoolRange<ValueId>,
    pub insts: PoolRange<Inst>,
    /// The terminator's source, None for generated code.
    pub anchor: Option<Anchor>,
    /// The terminator is a source decision (`docs/coverage.md`, "Sites"): an
    /// `if`, `while` or `for` test, a `?`, a pattern test, a guard, or the
    /// left side of `&&` or `||`. A terminator the front generates inside an
    /// expression keeps its anchor for debug lines and law rows but is not a
    /// decision. Only an anchored branch or switch decides.
    pub decision: bool,
}

/// Where code came from: a byte range relative to the start of an item, so an
/// item moved in its file keeps its body; the driver rebinds items to files at
/// link time (as `hirsel-lir/src/debug.rs` already persists).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Anchor {
    pub item: ItemId,
    pub start: u32,
    pub end: u32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Pools {
    pub values: Vec<ValueId>,
    pub steps: Vec<Step>,
    pub args: Vec<Arg>,
    pub arms: Vec<SwitchArm>,
}

/// One function body. Block 0 is the entry; its parameters are the signature's
/// parameters (a by-address parameter arrives as a pointer value).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Body {
    /// Entry values whose source parameter is an immutable callable. Optional
    /// optimisation information; execution and semantic instance identity ignore it.
    pub callable_parameters: Vec<ValueId>,
    pub values: Vec<Ty>,
    pub slots: Vec<PlaceTy>,
    pub addresses: Vec<AddressInfo>,
    pub blocks: Vec<Block>,
    /// Parallel to `blocks`.
    pub terminators: Vec<Terminator>,
    /// Returns to the dispatcher with the result destination still uninitialized.
    /// Added by returnable lowering after the checked body is assembled.
    #[serde(skip)]
    pub parked_returns: std::collections::BTreeSet<BlockId>,
    pub insts: Vec<Inst>,
    /// Parallel to `insts`; None for generated code (no source line).
    pub inst_anchors: Vec<Option<Anchor>>,
    pub calls: Vec<CallSite>,
    pub edges: Vec<Edge>,
    pub pools: Pools,
    /// The blobs this body roots (MEM-4): each root's type, as a place row, and
    /// the `W` its blob records.
    pub compact_roots: Vec<CompactRoot>,
}

/// One blob root a body creates: `build_in` or `build_stream_in` of `ty`, whose
/// blob records `width` (2, 4 or 8) as its `W`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct CompactRoot {
    pub ty: TypeId,
    pub width: u8,
}

/// How a parameter is passed.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Param {
    Value(Ty),
    /// A pointer to a place of the declared type, owned by the caller, lent for
    /// the whole call under `loan` (crate docs, "Loans").
    Address {
        place: PlaceTy,
        loan: Loan,
    },
}

/// How a by-address parameter's place is lent to the callee (OWN-7..11). The extent
/// is the call: entry to every exit, failure cleanup included.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Loan {
    /// Exclusive: during the call no other argument's place, and no other path the
    /// callee can reach, overlaps it. Its bytes may change.
    Mut,
    /// Frozen: no write anywhere touches its bytes during the call. Other views of
    /// the same place may be passed alongside it.
    View,
    /// The callee owns the value: it consumes the place by reading it into its own
    /// slot or by dropping or moving out of it in place, and neither it nor
    /// anything else writes the place during the call. A copyable value may be
    /// lent from a place other arguments still view. A refusal before the callee's
    /// commit point leaves it the caller's. See the crate docs, "Loans", for what
    /// `noalias` on it claims.
    Take,
}

/// An instantiated signature. `dest` is the declared type of a result returned
/// through a caller-provided destination, passed as a leading pointer parameter.
/// `never` (FORM v1a) is a function whose result type is `Never`: it has no results
/// and no `dest`, its body never returns, and a call of it ends its block, followed
/// by `Unreachable`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Signature {
    pub params: Vec<Param>,
    pub results: Vec<Ty>,
    pub dest: Option<TypeId>,
    /// The parameters (indices into `params`, ascending) a `dest` result is a view
    /// anchored on (OWN-20): the destination borrows their places, so it dangles
    /// once one of them is dropped. Empty for an owned result or no `dest`.
    pub anchors: Vec<u32>,
    pub never: bool,
}

impl Signature {
    /// A signature that returns, with no dest view.
    pub fn new(params: Vec<Param>, results: Vec<Ty>, dest: Option<TypeId>) -> Self {
        let (anchors, never) = (vec![], false);
        Signature {
            params,
            results,
            dest,
            anchors,
            never,
        }
    }
    pub fn has_vectors(&self) -> bool {
        self.results.iter().any(|t| matches!(t, Ty::Vector(_)))
            || self.params.iter().any(|p| {
                matches!(
                    p,
                    Param::Value(Ty::Vector(_))
                        | Param::Address {
                            place: PlaceTy::Value(Ty::Vector(_)),
                            ..
                        },
                )
            })
    }
}

/// One instantiation as a row of its module (see the crate docs, "Instances"): its
/// type arguments are rows of the same module, so the row means nothing apart from
/// the module; [`Module::identity`] is its module-independent identity.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub struct InstanceKey {
    pub definition: DefPath,
    /// Each closed type argument as a row of this module, in parameter order.
    pub arguments: Vec<TypeId>,
    /// Canonical text of the implementation chosen for each constraint, in order.
    pub dictionaries: Vec<String>,
}

/// An instantiation apart from any module: its definition, its ordered dictionaries
/// and the closure hash of each type argument ([`Closure`]).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Identity {
    pub definition: DefPath,
    pub dictionaries: Vec<String>,
    pub closures: Vec<ContentHash>,
}
impl Ord for Identity {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.order_fields().cmp(&other.order_fields())
    }
}

impl PartialOrd for Identity {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Identity {
    fn order_fields(&self) -> (&str, &str, &[String], &str, &[String], &[ContentHash]) {
        let path = &self.definition.0;
        (
            &path.package.name,
            &path.package.version,
            &path.modules,
            &path.name,
            &self.dictionaries,
            &self.closures,
        )
    }

    /// The non-generic definition `definition`.
    pub fn plain(definition: DefPath) -> Self {
        Self {
            definition,
            dictionaries: vec![],
            closures: vec![],
        }
    }
    /// The content identity the link name and caches use: a versioned, length-framed
    /// SHA-256 of the identity's encoding.
    pub fn digest(&self) -> ContentHash {
        let definition = self.definition.to_string();
        let counts =
            [self.dictionaries.len() as u64, self.closures.len() as u64].map(u64::to_le_bytes);
        let parts = [definition.as_bytes(), &counts[0], &counts[1]]
            .into_iter()
            .chain(self.dictionaries.iter().map(String::as_bytes))
            .chain(self.closures.iter().map(|c| &c.0[..]));
        ContentHash::of_parts("hirsel.core-symbol.v1", parts)
    }
    /// The link name: `h` and the 64 hex digits of [`Self::digest`].
    pub fn symbol(&self) -> String {
        symbol(self.digest())
    }
}
mod revision;
pub use revision::*;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Function {
    pub instance: InstanceId,
    pub signature: SigId,
    /// None for a function defined in another module (linked by name).
    pub body: Option<Body>,
    /// This definition has a vector-typed parameter, result, binding or expression.
    pub versioned: bool,
    /// LANG-8 `cold fn`: kept out of line; calls to it are cold sites. A hint only.
    #[serde(default)]
    pub cold: bool,
    /// PACK-15 typed export adapter: C-ABI `(ctx, result_place, lowered_args...) -> u8`.
    #[serde(default)]
    pub pack_export: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Static {
    Bytes {
        align: u32,
        bytes: Vec<u8>,
    },
    Aggregate {
        ty: TypeId,
        value: StaticValue,
    },
    /// A computed constant's slot (LANG-20, PROG-10): the reader names the
    /// constant and its type, never its value. A build binds it to the value
    /// ([`Static::bind`]) before anything reads its bytes.
    Computed {
        ty: FieldTy,
        constant: DefPath,
    },
}

/// Compiler-owned writer bookkeeping, never reachable as source payload storage.
pub const WRITER_STATE_SHAPE: &str = "$hirsel.writer.state";
/// The same bookkeeping with the destination identity in its sixth word.
pub const WRITER_DEST_STATE_SHAPE: &str = "$hirsel.writer.destination-state";

/// One unit of emission.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Module {
    pub items: Vec<DefPath>,
    /// Each declared type's shape (its `name` is its canonical text). `Shape`'s
    /// `TypeRef` and `FuncRef` index this table and `functions`.
    pub types: Vec<Row>,
    pub statics: Vec<Static>,
    pub signatures: Vec<Signature>,
    pub instances: Vec<InstanceKey>,
    pub functions: Vec<Function>,
    /// A native assembly with foreign grants passes caller sites to bodyless
    /// functions. Ordinary bodies keep their own sites. This is a link-time
    /// condition derived from the launch, outside the checked body encoding.
    #[serde(skip)]
    pub external_call_sites: bool,
    /// Emission-only switches (recording observations, `@test` store `Db` teardown).
    #[serde(skip)]
    pub law_observation: bool,
    #[serde(skip)]
    pub store_teardown: bool,
    /// True when emitting a loadable PACK-2 `.hirsel-mod` unit rather than a linked executable.
    #[serde(skip)]
    pub pack_module: bool,
    /// Native code that can exchange resources and failure sites with a loaded
    /// image (loadable modules and embeddable static libraries).
    #[serde(skip)]
    pub track_pack_owners: bool,
    /// Flag body sites from these packages in a coverage build ([`crate::coverage`]).
    #[serde(skip)]
    pub coverage: Option<crate::coverage::Scope>,
    /// In a coverage build of units whose anchors name their unit's sites
    /// (release units), each unit's decisions as its source gives them
    /// ([`crate::coverage::Rebound`]).
    #[serde(skip)]
    pub coverage_rebound: Option<std::sync::Arc<crate::coverage::Rebound>>,
    /// In a coverage build, each body a pass after binding rebuilt with blocks
    /// of its own (a returnable variant or root), by function: for each block
    /// of the body it was built from, the block that ends it
    /// ([`crate::coverage::Moved`]).
    #[serde(skip)]
    pub coverage_moved: crate::coverage::Moved,
    /// Callable code variants' identities, separate from PROG-5 semantic instances:
    /// an optimiser may emit several code bodies for one instance without changing
    /// the identity of its function values.
    pub code_variants: std::collections::BTreeMap<FuncId, ContentHash>,
    /// MEM-30 step-free bodies ([`crate::step_contexts`]): `step_free[f]` runs
    /// `f` while no step bound is current, a time no step can be observed.
    pub step_free: std::collections::BTreeMap<FuncId, StepFree>,
}
/// The body that runs a function while no step bound is current.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct StepFree {
    /// A private code variant of the same instance and signature.
    pub body: FuncId,
    /// Code pointers, finalizers or the launcher may enter the function under a
    /// bound or without one: its symbol selects this body or the checked one by
    /// the current step window, and both bodies share one calling convention.
    pub dispatch: bool,
}
impl Module {
    pub fn passes_caller_site(&self, function: FuncId) -> bool {
        let function = &self.functions[function.index()];
        crate::source::inherits_site(&self.instances[function.instance.index()])
            || (self.law_observation
                && crate::law::callee(&self.instances[function.instance.index()].definition)
                    .is_some())
            || (self.external_call_sites && function.body.is_none())
    }

    /// The identity of function `function`'s code: a code variant's, or its
    /// instance's [`Identity::digest`].
    pub fn code_identity(&self, function: FuncId) -> ContentHash {
        self.code_variants
            .get(&function)
            .copied()
            .unwrap_or_else(|| {
                self.identity(self.functions[function.index()].instance)
                    .digest()
            })
    }
    /// The link name of every function, in function order: `h` and the hex of its
    /// [`Self::code_identity`]. Each row's closure is taken once.
    pub fn link_symbols(&self) -> Vec<String> {
        let mut closures = std::collections::HashMap::<TypeId, ContentHash>::new();
        self.functions
            .iter()
            .enumerate()
            .map(|(i, f)| {
                if let Some(&code) = self.code_variants.get(&FuncId(i as u32)) {
                    return symbol(code);
                }
                let key = &self.instances[f.instance.index()];
                symbol(
                    Identity {
                        definition: key.definition.clone(),
                        dictionaries: key.dictionaries.clone(),
                        closures: key
                            .arguments
                            .iter()
                            .map(|&t| *closures.entry(t).or_insert_with(|| self.closure(t).hash))
                            .collect(),
                    }
                    .digest(),
                )
            })
            .collect()
    }
    /// The module-independent identity of instance row `instance`.
    pub fn identity(&self, instance: InstanceId) -> Identity {
        let key = &self.instances[instance.index()];
        Identity {
            definition: key.definition.clone(),
            dictionaries: key.dictionaries.clone(),
            closures: key
                .arguments
                .iter()
                .map(|&t| self.closure(t).hash)
                .collect(),
        }
    }
    /// The canonical text of row `ty`, for diagnostics only: identities never read it.
    pub fn type_name(&self, ty: TypeId) -> &str {
        &self.types[ty.index()].name
    }
    /// The row names of `key`'s type arguments, for diagnostics and tests.
    pub fn argument_names(&self, key: &InstanceKey) -> Vec<&str> {
        key.arguments.iter().map(|&t| self.type_name(t)).collect()
    }
    /// Instance row `instance` rendered with its arguments' row names, for diagnostics.
    pub fn render_instance(&self, instance: InstanceId) -> String {
        let key = &self.instances[instance.index()];
        let mut out = key.definition.to_string();
        if !key.arguments.is_empty() {
            out.push('[');
            for (i, &t) in key.arguments.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(self.type_name(t));
            }
            out.push(']');
        }
        out
    }
}
