use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Want {
    pub(super) ty: TyId,
    pub(super) view: bool,
    pub(super) borrow_bytes: bool,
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

#[derive(Clone, Copy)]
pub(super) struct Wrapping {
    pub(super) node: NodeId,
    pub(super) error: TyId,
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

    pub(super) fn copy_bytes_to(
        &mut self,
        to: AddressId,
        from: ValueId,
        id: TypeId,
        transfer: Transfer,
        n: NodeId,
    ) {
        if self.pointer_address(from) == Some(to) {
            return;
        }
        let info = &self.b.addresses[to.index()];
        let to = match (transfer, info.base, info.steps.len, info.ty) {
            (Transfer::Lend, AddressBase::Value(p), 0, ty) => match self.pointer_address(p) {
                Some(place) => {
                    let pointer = self.pointer(place, n);
                    self.address(AddressBase::Value(pointer), &[], ty, n)
                }
                None => to,
            },
            _ => to,
        };
        let from_place = match self.e.pointee_of(self.b.values[from.index()]) {
            Some(Pointee::Place(p)) => *p,
            _ => PlaceTy::Declared(id),
        };
        let from = self.address(AddressBase::Value(from), &[], from_place, n);
        self.inst(
            Inst::Copy {
                to,
                from,
                len: hirsel_core_ir::CopyLen::Whole,
                transfer,
            },
            n,
        );
    }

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
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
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
