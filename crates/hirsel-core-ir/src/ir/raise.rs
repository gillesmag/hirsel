use super::*;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RaiseCause {
    Unwrap(Option<AddressId>),
    Bounds,
    Fail(AddressId),
    Assert {
        text: AddressId,
        left: AddressId,
        right: AddressId,
        op: CompareOp,
    },
    Capacity {
        requested: ValueId,
        available: ValueId,
    },
}

impl RaiseCause {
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
