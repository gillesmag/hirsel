use super::*;

impl Cx<'_, '_, '_> {
    /// Tuples use the same place representation as records. Retain their argument
    /// workspace with the other call workspaces across expressions.
    pub(in crate::body) fn tuple(
        &mut self,
        n: NodeId,
        want: Option<Want>,
    ) -> (TyId, Option<ValueId>) {
        let mut scratch = self.call_scratch.pop().unwrap_or_default();
        scratch.vals.clear();
        scratch.tys.clear();
        let fields = self.kids(n);
        let mut slot = None;
        let mut field_places = Vec::new();
        let can_place_fields = self.expression_destination(n).is_none() || !self.may_return(n);
        for (i, &field) in fields.iter().enumerate() {
            let expected = want.and_then(|w| match self.t.kind(w.ty) {
                TyKind::Tuple(xs) if w.payload == 0 => xs.get(i).copied(),
                _ => None,
            });
            let place = if can_place_fields
                && self.live()
                && let Some(ty) = expected
                && let Ok(Rep::Place(field_ty)) = self.rep(ty)
                && let Some(want) = want
                && matches!(self.t.kind(want.ty), TyKind::Tuple(xs) if xs.len() == fields.len())
                && let Ok(Rep::Place(id)) = self.rep(want.ty)
            {
                let to = *slot.get_or_insert_with(|| self.result_slot(PlaceTy::Declared(id), n));
                let address = self.field_destination(to, &[Step::Field(i as u32)], field_ty, field);
                field_places.push((i, address));
                Some(address)
            } else {
                None
            };
            let fresh = self.expression_destination(n).is_none();
            let (ty, value) = self.expr_into_field(field, expected.and_then(expect), place, fresh);
            let ty = self.outside_vector(field, ty, "a tuple element");
            scratch.tys.push(ty);
            scratch.vals.push(value);
            self.anchor_field(n, anchors::Component::Field(i as u32), field);
        }
        // A refused component has no aggregate layout. Propagate the refusal
        // without publishing an error-shaped tuple or an emission gap.
        if scratch.tys.contains(&ERROR) {
            self.call_scratch.push(scratch);
            return (ERROR, None);
        }
        let ty = self.t.mk(TyKind::Tuple(scratch.tys.clone()));
        if self.argument_discovery.is_some() && has_hole(&self.t, ty) {
            self.call_scratch.push(scratch);
            return (ty, None);
        }
        let value = match self.rep(ty) {
            Ok(Rep::Place(id)) if self.live() => {
                let slot = slot.unwrap_or_else(|| self.result_slot(PlaceTy::Declared(id), n));
                let mut field_places = field_places.into_iter().peekable();
                for (i, (&ty, &value)) in scratch.tys.iter().zip(&scratch.vals).enumerate() {
                    match self.rep(ty) {
                        Ok(Rep::None) => {}
                        Ok(rep) => {
                            let place = rep.stored().unwrap();
                            let address =
                                if field_places.peek().is_some_and(|(field, _)| *field == i) {
                                    field_places.next().unwrap().1
                                } else {
                                    self.address(
                                        AddressBase::Address(slot),
                                        &[Step::Field(i as u32)],
                                        place,
                                        n,
                                    )
                                };
                            self.install(address, rep, value, n);
                        }
                        Err(what) => self.gap(n, what),
                    }
                }
                let value = self.pointer(slot, n);
                for (i, &child) in scratch.vals.iter().enumerate() {
                    self.descriptor_component(
                        Some(value),
                        anchors::Component::Field(i as u32),
                        child,
                    );
                }
                self.temp(ty, Some(value));
                Some(value)
            }
            Err(what) => {
                self.gap(n, what);
                None
            }
            _ => None,
        };
        self.call_scratch.push(scratch);
        (ty, value)
    }
}
