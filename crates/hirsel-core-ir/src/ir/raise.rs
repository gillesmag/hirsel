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
    /// A refused admission (MEM-21): `Capacity(c)` with `c`'s two `u64` words, the
    /// refused charge and the room left in the limit tried (MEM-22).
    Capacity {
        requested: ValueId,
        available: ValueId,
    },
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
