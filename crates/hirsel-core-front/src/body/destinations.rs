//! Destinations: the uninitialized place an aggregate value is made in, offered to
//! the expression that makes it so no layer copies the value into it.
use super::*;

/// What an expression is checked against; every mismatch is LANG-11, at the innermost
/// expression the expected type reached.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Want {
    pub(super) ty: TyId,
    /// An argument for a view parameter: a view of `ty` is also accepted (OWN-7).
    pub(super) view: bool,
    /// The entire argument is a byte literal lent for the call, with no result borrowing it.
    pub(super) borrow_bytes: bool,
    /// Number of success payloads expected by enclosing `?` operators. This
    /// constrains neither Result/Option shape nor any propagated error type.
    pub(super) payload: u32,
}
pub(super) fn expect(ty: TyId) -> Option<Want> {
    Some(Want::new(ty))
}

impl Want {
    pub(super) fn new(ty: TyId) -> Self {
        Self {
            ty,
            view: false,
            borrow_bytes: false,
            payload: 0,
        }
    }

    pub(super) fn borrowing_bytes(self, borrow_bytes: bool) -> Self {
        Self {
            borrow_bytes,
            ..self
        }
    }
}

/// A `bound bytes` or `bound steps` whose body is lowered before its type is known.
/// The expression at `node` that makes an aggregate value of type `T` makes the
/// bound's `Result[T, error]` in `built` and writes `T` into its case 0.
#[derive(Clone, Copy)]
pub(super) struct Wrapping {
    pub(super) node: NodeId,
    pub(super) error: TyId,
    /// The payload type, the result place and its case 0 payload place.
    pub(super) built: Option<(TyId, AddressId, AddressId)>,
}

impl Cx<'_, '_, '_> {
    pub(super) fn expression_destination(&self, n: NodeId) -> Option<AddressId> {
        self.destination
            .filter(|&(node, _, _)| node == n)
            .map(|(_, to, _)| to)
    }

    pub(super) fn fresh_destination_root(&self, n: NodeId) -> Option<SlotId> {
        let (node, mut address, fresh) = self.destination?;
        if node != n || !fresh {
            return None;
        }
        loop {
            address = match self.b.addresses[address.index()].base {
                AddressBase::Slot(slot) => return Some(slot),
                AddressBase::Address(base) => base,
                AddressBase::Value(value) => self.pointer_address(value)?,
            };
        }
    }

    // The enclosing recipe may describe the field as a carrier or holder.
    // Its constructor uses the field value's own declared recipe.
    pub(super) fn field_destination(
        &mut self,
        base: AddressId,
        steps: &[Step],
        ty: TypeId,
        n: NodeId,
    ) -> AddressId {
        let ty = PlaceTy::Declared(ty);
        let projected = self.address(AddressBase::Address(base), steps, ty, n);
        let pointer = self.pointer(projected, n);
        self.address(AddressBase::Value(pointer), &[], ty, n)
    }

    pub(super) fn result_slot(&mut self, ty: PlaceTy, n: NodeId) -> AddressId {
        self.expression_destination(n)
            .filter(|to| self.b.addresses[to.index()].ty == ty)
            .unwrap_or_else(|| self.new_slot(ty, n))
    }

    /// The place the aggregate value of type `ty` (row `id`) made at `n` is written
    /// to: the expression's destination, else the case 0 payload of the result of the
    /// `bound` whose body it is, else a new slot.
    pub(super) fn result_place(&mut self, ty: TyId, id: TypeId, n: NodeId) -> AddressId {
        let place = PlaceTy::Declared(id);
        if let Some(to) = self
            .expression_destination(n)
            .filter(|to| self.b.addresses[to.index()].ty == place)
        {
            return to;
        }
        self.wrapped_payload(ty, id, n)
            .unwrap_or_else(|| self.new_slot(place, n))
    }

    pub(super) fn wrapped_payload(&mut self, ty: TyId, id: TypeId, n: NodeId) -> Option<AddressId> {
        let wrapping = self.wrapping.filter(|w| w.node == n && w.built.is_none())?;
        if self.rep(ty) != Ok(Rep::Place(id)) {
            return None;
        }
        let result = self.p.core_decl("Result")?;
        let result = self.t.mk(TyKind::Adt(result, vec![ty, wrapping.error]));
        let Ok(Rep::Place(result_id)) = self.rep(result) else {
            return None;
        };
        let to = self.new_slot(PlaceTy::Declared(result_id), n);
        let payload = self.field_destination(to, &[Step::CaseField { case: 0, field: 0 }], id, n);
        self.wrapping = Some(Wrapping {
            built: Some((ty, to, payload)),
            ..wrapping
        });
        Some(payload)
    }

    pub(super) fn expr_into(
        &mut self,
        n: NodeId,
        want: Option<Want>,
        to: Option<AddressId>,
    ) -> (TyId, Option<ValueId>) {
        self.expr_into_field(n, want, to, false)
    }

    pub(super) fn expr_into_field(
        &mut self,
        n: NodeId,
        want: Option<Want>,
        to: Option<AddressId>,
        fresh: bool,
    ) -> (TyId, Option<ValueId>) {
        let outer = std::mem::replace(&mut self.destination, to.map(|to| (n, to, fresh)));
        let result = self.expr(n, want);
        self.destination = outer;
        result
    }

    pub(super) fn result_expr(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        let outer = self.node;
        let wrapped = self.wrapping.is_some_and(|w| w.node == outer);
        if wrapped && let Some(w) = self.wrapping.as_mut() {
            w.node = n;
        }
        let result = self.expr_into(n, want, self.expression_destination(outer));
        if wrapped && let Some(w) = self.wrapping.as_mut() {
            w.node = outer;
        }
        result
    }
}
