use super::*;
use hirsel_core_layout::{FieldTy, Handle, PtRef, RefMap, RefVisit, SigRef, TypeRef};

pub type PtId = PtRef;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TokenKind {
    Region,
    RegionEntry,
    Writer,
    Dest,
    Context,
    Handle(Handle),
    NoStorage,
    Env,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Pointee {
    Place(PlaceTy),
    Node(FieldTy),
    Env(TypeId),
    Storage(FieldTy),
    Static(StaticId),
    Function(SigId),
    Descriptor(SigId),
    Pack(SigId),
    PackSlot(SigId),
    PackEntry(SigId),
    Token(TokenKind),
    Writer(FieldTy),
}

impl Pointee {
    pub const fn is_static(&self) -> bool {
        matches!(self, Self::Static(_))
    }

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

    pub fn for_each_ref(&self, f: &mut impl RefVisit) {
        match self {
            Self::Place(PlaceTy::Declared(t)) | Self::Env(t) => f.ty(TypeRef(t.0)),
            Self::Place(PlaceTy::Value(Ty::Ptr(pt))) => f.pointee(*pt),
            Self::Place(PlaceTy::Value(_)) | Self::Static(_) | Self::Token(_) => {}
            Self::Node(ft) | Self::Storage(ft) | Self::Writer(ft) => ft.for_each_ref(f),
            Self::Function(s)
            | Self::Descriptor(s)
            | Self::Pack(s)
            | Self::PackSlot(s)
            | Self::PackEntry(s) => f.sig(SigRef(s.0)),
        }
    }

    pub fn map_refs(&mut self, f: &mut impl RefMap) {
        match self {
            Self::Place(PlaceTy::Declared(t)) | Self::Env(t) => *t = TypeId(f.ty(TypeRef(t.0)).0),
            Self::Place(PlaceTy::Value(Ty::Ptr(pt))) => *pt = f.pointee(*pt),
            Self::Place(PlaceTy::Value(_)) | Self::Static(_) | Self::Token(_) => {}
            Self::Node(ft) | Self::Storage(ft) | Self::Writer(ft) => ft.map_refs(f),
            Self::Function(s)
            | Self::Descriptor(s)
            | Self::Pack(s)
            | Self::PackSlot(s)
            | Self::PackEntry(s) => *s = SigId(f.sig(SigRef(s.0)).0),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CarrierKind {
    Empty,
    Block {
        block: ValueId,
        len: ValueId,
        capacity: ValueId,
    },
    Slice {
        from: AddressId,
        lo: ValueId,
        hi: ValueId,
    },
    Column {
        from: AddressId,
        field: u32,
    },
    Static {
        data: StaticId,
        len: u64,
    },
    StaticComputed {
        data: StaticId,
    },
    DescriptorIdentity {
        descriptor: ValueId,
    },
    DescriptorRevision {
        descriptor: ValueId,
    },
    Frame {
        storage: AddressId,
        len: ValueId,
        capacity: ValueId,
    },
    MapStrongEmpty,
    MapGroups {
        from: AddressId,
    },
    FrozenView {
        from: AddressId,
    },
    LocatorWindow {
        from: AddressId,
    },
    StaticLocator {
        data: StaticId,
        at: u64,
    },
}
