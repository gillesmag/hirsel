//! Pointer pointees (COREIR-POINTER-PROVENANCE §3.1): every `Ty::Ptr(PtId)`
//! indexes `Module::pointees`, stating what the pointer points at.
use super::*;
use hirsel_core_layout::{FieldTy, Handle, PtRef, RefMap, RefVisit, SigRef, TypeRef};

/// Index of a pointee row in `Module::pointees`.
pub type PtId = PtRef;

/// An opaque runtime token kind carried in a `Ty::Ptr` value that CoreIR never walks.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TokenKind {
    Region,
    RegionEntry,
    Writer,
    Dest,
    Context,
    Handle(Handle),
    /// `CONSTANT_CHARGE_SKIPPED` or `FROZEN_STATIC_UNCHARGED` returned by an unbacked alloc.
    NoStorage,
    /// An environment pointer whose captures row a callable's type erased (§3.6).
    Env,
}

/// What a `Ty::Ptr(PtId)` value points at (§3.1).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Pointee {
    /// The start of one live place of that type.
    Place(PlaceTy),
    /// A block allocated for this edge: `Box(t)`, `Rc(t)`, `Arc(t)`, `Shared(t)`,
    /// or `Inline(t)` for a resource or region row's block.
    Node(FieldTy),
    /// A heap environment block for captures row `t` (`field 0` descriptor, `field 1` `t`).
    Env(TypeId),
    /// The storage block of a carrier form: `Seq(e)`, `Columns(t)`, `Map(k, v)`.
    Storage(FieldTy),
    /// The bytes of one static in the current module (body-local; refused in signatures/rows).
    Static(StaticId),
    /// The entry of a function of that signature.
    Function(SigId),
    /// The static descriptor of a function of that signature.
    Descriptor(SigId),
    /// A `Code[F]` handle to a pack entry of that adapter signature.
    Pack(SigId),
    /// A `CodeSlot[F]` handle whose activated entries have that adapter signature.
    PackSlot(SigId),
    /// A resolved PACK-15 entry pointer for that adapter signature.
    PackEntry(SigId),
    /// An opaque runtime token that CoreIR never walks.
    Token(TokenKind),
}

impl Pointee {
    /// Whether this pointee is body-local (`Static`).
    pub const fn is_static(&self) -> bool {
        matches!(self, Self::Static(_))
    }

    /// Whether walking from a `Value` base of this pointee is guarded against null (§10).
    pub const fn is_guarded_origin(&self) -> bool {
        matches!(
            self,
            Self::Place(_)
                | Self::Node(_)
                | Self::Env(_)
                | Self::Static(_)
                | Self::Descriptor(_)
                | Self::Pack(_)
        )
    }

    /// Visit every type, signature and pointee index this pointee directly names.
    pub fn for_each_ref(&self, f: &mut impl RefVisit) {
        match self {
            Self::Place(PlaceTy::Declared(t)) | Self::Env(t) => f.ty(TypeRef(t.0)),
            Self::Place(PlaceTy::Value(Ty::Ptr(pt))) => f.pointee(*pt),
            Self::Place(PlaceTy::Value(_)) | Self::Static(_) | Self::Token(_) => {}
            Self::Node(ft) | Self::Storage(ft) => ft.for_each_ref(f),
            Self::Function(s)
            | Self::Descriptor(s)
            | Self::Pack(s)
            | Self::PackSlot(s)
            | Self::PackEntry(s) => f.sig(SigRef(s.0)),
        }
    }

    /// Rewrite every type, signature and pointee index this pointee directly names.
    pub fn map_refs(&mut self, f: &mut impl RefMap) {
        match self {
            Self::Place(PlaceTy::Declared(t)) | Self::Env(t) => *t = TypeId(f.ty(TypeRef(t.0)).0),
            Self::Place(PlaceTy::Value(Ty::Ptr(pt))) => *pt = f.pointee(*pt),
            Self::Place(PlaceTy::Value(_)) | Self::Static(_) | Self::Token(_) => {}
            Self::Node(ft) | Self::Storage(ft) => ft.map_refs(f),
            Self::Function(s)
            | Self::Descriptor(s)
            | Self::Pack(s)
            | Self::PackSlot(s)
            | Self::PackEntry(s) => *s = SigId(f.sig(SigRef(s.0)).0),
        }
    }
}

/// How [`Inst::Carrier`] forms a 24-byte sequence carrier `{data, len, cap}` (§5.1).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CarrierKind {
    /// `{0, 0, 0}`, or capacity `u64::MAX` when the element stride is 0.
    Empty,
    /// `{block, len, capacity}` from a `Storage(to's form)` pointer.
    Block {
        block: ValueId,
        len: ValueId,
        capacity: ValueId,
    },
    /// `{from.data + lo * stride, hi - lo, hi - lo}` from a `Seq(e)` place `from`.
    Slice {
        from: AddressId,
        lo: ValueId,
        hi: ValueId,
    },
    /// `{from.data + column_offset(t, field, from.cap), from.len, from.len}` from `Columns(t)`.
    Column { from: AddressId, field: u32 },
    /// `{&data, len, 0}` from static `data` with constant element count `len`.
    Static { data: StaticId, len: u64 },
    /// From `Static::Computed` of a `Seq(u8)` row: reads `len = *(u64*)&data`,
    /// writes `{len == 0 ? null : (&data) + 8, len, 0}`.
    StaticComputed { data: StaticId },
    /// From `descriptor: ptr(descriptor s)`: writes `{descriptor + 24, word[1], 0}`.
    DescriptorIdentity { descriptor: ValueId },
    /// From `descriptor: ptr(descriptor s)`: `rev = descriptor + word[2]`,
    /// `len = *(u64*)rev`, writes `{len == 0 ? null : rev + 8, len, 0}`.
    DescriptorRevision { descriptor: ValueId },
    /// Stack-backed local frame storage: `storage` is a whole local plain slot of
    /// at least `FRAME_LIST_BYTES`; writes `{&storage, len, capacity}`.
    Frame {
        storage: AddressId,
        len: ValueId,
        capacity: ValueId,
    },
}
