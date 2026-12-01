use super::*;

/// The primary cause a `Raise` records (FAIL-2). Overflow, Bounds and Division are
/// recorded by the instructions that raise them; Cancelled by the engine operations
/// that observe it.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RaiseCause {
    /// `None` for an option. A result carries the still-live `Error` operand.
    Unwrap(Option<AddressId>),
    Bounds,
    /// `fail(msg)`: takes the `String` at the address.
    Fail(AddressId),
    /// A failed `assert(l OP r)`: `Fail` of the static `String` at `text`
    /// (`"assert"`), whose PROG-3 line adds the still-live operands at `left` and
    /// `right`, both of one type (TESTING-2).
    Assert {
        text: AddressId,
        left: AddressId,
        right: AddressId,
        op: CompareOp,
    },
    /// A refused admission (MEM-21): `Capacity(c)` with `c`'s two `u64` words, the
    /// refused charge and the room left in the limit tried (MEM-22).
    Capacity {
        requested: ValueId,
        available: ValueId,
    },
}

impl RaiseCause {
    /// The places the raise reads.
    pub fn addresses(self) -> impl Iterator<Item = AddressId> {
        let (one, operands) = match self {
            Self::Fail(a) | Self::Unwrap(Some(a)) => (Some(a), None),
            Self::Assert {
                text, left, right, ..
            } => (Some(text), Some([left, right])),
            Self::Unwrap(None) | Self::Bounds | Self::Capacity { .. } => (None, None),
        };
        one.into_iter().chain(operands.into_iter().flatten())
    }

    /// Each place the raise reads, to rename it.
    pub fn addresses_mut(&mut self, mut f: impl FnMut(&mut AddressId)) {
        match self {
            Self::Fail(a) | Self::Unwrap(Some(a)) => f(a),
            Self::Assert {
                text, left, right, ..
            } => {
                f(text);
                f(left);
                f(right);
            }
            Self::Unwrap(None) | Self::Bounds | Self::Capacity { .. } => {}
        }
    }
}

/// The renderer's number for an `assert` comparison: `== != < <= > >=` from 0.
pub fn assert_op(op: CompareOp) -> u8 {
    match op {
        CompareOp::Eq => 0,
        CompareOp::Ne => 1,
        CompareOp::Lt => 2,
        CompareOp::Le => 3,
        CompareOp::Gt => 4,
        CompareOp::Ge => 5,
    }
}

/// The text program both operands of a failed `assert` share.
pub fn assert_program(
    operand: AddressId,
    body: &Body,
    shapes: &[hirsel_core_layout::Row],
    recipes: &[hirsel_core_layout::RecipeRow],
    physical: hirsel_core_layout::PhysicalLayout,
) -> Vec<u8> {
    use hirsel_core_layout::{FieldTy, show::Show};
    let ty = match body.addresses[operand.index()].ty {
        PlaceTy::Declared(ty) => FieldTy::Inline(TypeRef(ty.0)),
        PlaceTy::Value(Ty::Scalar(scalar)) => FieldTy::Scalar(scalar),
        PlaceTy::Value(ty) => unreachable!("checked assert operand {ty:?}"),
    };
    Show::operand(shapes, recipes, &ty, physical).abort_program(physical)
}

pub fn unwrap_program(
    address: Option<AddressId>,
    body: &Body,
    shapes: &[hirsel_core_layout::Row],
    recipes: &[hirsel_core_layout::RecipeRow],
    physical: hirsel_core_layout::PhysicalLayout,
) -> Vec<u8> {
    use hirsel_core_layout::show::Show;
    let show = match address {
        Some(address) => Show::unwrap_error(
            shapes,
            recipes,
            TypeRef(unwrap_result_type(body, address).0),
            physical,
        ),
        None => Show::none(),
    };
    show.abort_program(physical)
}

pub fn unwrap_result_type(body: &Body, address: AddressId) -> TypeId {
    let PlaceTy::Declared(ty) = body.addresses[address.index()].ty else {
        unreachable!("checked unwrap operand")
    };
    ty
}
