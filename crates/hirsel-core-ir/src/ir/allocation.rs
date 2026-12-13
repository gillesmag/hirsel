use super::{AddressId, Body, Inst, PlaceTy, TypeId, ValueId};
use hirsel_core_ids::native_import;
use hirsel_core_layout::{Cleanup, FieldTy, RecipeRow, Row, TypeRef, cleanup_class};
use std::sync::Arc;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum AllocKind {
    Own { edge: Arc<FieldTy> },
    Environment { ty: TypeRef },
    Region,
    Resource { grant: u64, ty: TypeRef },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AllocSize {
    Bytes(ValueId),
    Capacity(ValueId),
}

impl AllocSize {
    pub fn value(self) -> ValueId {
        match self {
            Self::Bytes(v) | Self::Capacity(v) => v,
        }
    }
    pub fn value_mut(&mut self) -> &mut ValueId {
        match self {
            Self::Bytes(v) | Self::Capacity(v) => v,
        }
    }
}

impl AllocKind {
    pub fn own(edge: FieldTy) -> Self {
        Self::Own {
            edge: Arc::new(edge),
        }
    }

    pub fn private_resource(&self, shapes: &[Row]) -> bool {
        matches!(self, Self::Resource { ty, .. } if matches!(
            shapes[ty.0 as usize].name.as_str(),
            "core@1/mlkem/DecapKey" | "core@1/mlkem/Workspace"
        ))
    }

    pub fn resource_allocator(&self, shapes: &[Row]) -> Option<(native_import::Symbol, u64)> {
        let Self::Resource { grant, .. } = self else {
            return None;
        };
        let alloc = if self.private_resource(shapes) {
            native_import::hirsel_core_private_resource_alloc
        } else {
            native_import::hirsel_core_resource_alloc
        };
        Some((alloc, *grant))
    }

    pub fn counted(&self) -> Option<Counted> {
        let Self::Own { edge } = self else {
            return None;
        };
        match edge.as_ref() {
            FieldTy::Rc(_) => Some(Counted::Rc),
            FieldTy::Arc(_) => Some(Counted::Arc),
            _ => None,
        }
    }
    pub fn cleanup(&self, shapes: &[Row], recipes: &[RecipeRow]) -> Option<Cleanup> {
        match self {
            AllocKind::Own { edge } => cleanup_class(shapes, recipes, edge),
            AllocKind::Environment { .. } => Some(Cleanup::Fixed),
            AllocKind::Region => None,
            AllocKind::Resource { .. } => Some(Cleanup::Resource),
        }
    }
    pub fn terminal(&self, shapes: &[Row], recipes: &[RecipeRow]) -> bool {
        self.cleanup(shapes, recipes) == Some(Cleanup::Terminal)
    }
}

pub fn sequence_edge(shapes: &[Row], place: PlaceTy) -> Option<&FieldTy> {
    let PlaceTy::Declared(t) = place else {
        return None;
    };
    match &shapes.get(t.index())?.body {
        hirsel_core_layout::Body::Record(fields) => match fields.as_slice() {
            [f] if matches!(f.ty, FieldTy::Seq(_)) => Some(&f.ty),
            _ => None,
        },
        hirsel_core_layout::Body::Variant(_) => None,
    }
}

pub fn closed_edge(shapes: &[Row], place: PlaceTy) -> Option<&FieldTy> {
    let PlaceTy::Declared(t) = place else {
        return None;
    };
    match &shapes.get(t.index())?.body {
        hirsel_core_layout::Body::Record(fields) => match fields.as_slice() {
            [f] if matches!(
                f.ty,
                FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)
            ) =>
            {
                Some(&f.ty)
            }
            _ => None,
        },
        hirsel_core_layout::Body::Variant(_) => None,
    }
}

pub fn cut_row(inst: &Inst) -> Option<TypeId> {
    match *inst {
        Inst::SeqTruncate { ty, .. } => Some(ty),
        _ => None,
    }
}

pub fn carrier_edge(shapes: &[Row], place: PlaceTy) -> Option<&FieldTy> {
    let PlaceTy::Declared(t) = place else {
        return None;
    };
    let hirsel_core_layout::Body::Record(fields) = &shapes.get(t.index())?.body else {
        return None;
    };
    let [f] = fields.as_slice() else {
        return None;
    };
    let mut ty = &f.ty;
    while let FieldTy::View(inner) | FieldTy::Mut(inner) = ty {
        ty = inner;
    }
    matches!(ty, FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)).then_some(ty)
}

pub fn byte_carrier(shapes: &[Row], carrier: TypeId) -> bool {
    matches!(
        sequence_edge(shapes, PlaceTy::Declared(carrier)),
        Some(FieldTy::Seq(element)) if **element == FieldTy::Scalar(hirsel_core_layout::Scalar::U8)
    )
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AllocPlace {
    Current,
    Like(ValueId),
    Region(ValueId),
    LentFrame(AddressId),
    ByteHead,
    ByteTail(ValueId),
    FileBuffer,
    FilePartner(ValueId),
    /// A zero-sized receipt for an elided allocation's current-limit charge
    /// during computed-constant evaluation, with `available` 0. Other runs
    /// return `CONSTANT_CHARGE_SKIPPED` with `available` 1: the body frees the
    /// result only when `available` is 0.
    ConstantCharge,
    PrivateBytes,
}

/// The non-null result of a successful constant-only admission outside computed-constant
/// evaluation. It is never a pointer to storage and must not be freed.
pub const CONSTANT_CHARGE_SKIPPED: u64 = 1;

impl AllocPlace {
    pub fn byte_allocator(self) -> Option<(native_import::Symbol, Option<ValueId>)> {
        Some(match self {
            Self::PrivateBytes => (native_import::hirsel_core_alloc_private_bytes, None),
            Self::ByteHead => (native_import::hirsel_core_alloc_byte_head, None),
            Self::ByteTail(head) => (native_import::hirsel_core_alloc_byte_tail, Some(head)),
            Self::FileBuffer => (native_import::hirsel_core_alloc_file_buffer, None),
            Self::FilePartner(head) => (native_import::hirsel_core_alloc_file_partner, Some(head)),
            _ => return None,
        })
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Counted {
    Rc,
    Arc,
}
