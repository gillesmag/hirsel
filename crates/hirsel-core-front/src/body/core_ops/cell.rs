use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CellOp {
    New,
    Get,
    Replace,
    With,
    IntoInner,
}

impl Cx<'_, '_, '_> {
    pub(super) fn runtime_cell(
        &mut self,
        op: CellOp,
        types: &[TyId],
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let item = types[0];
        match op {
            CellOp::New => return self.runtime_new_owner(None, item, vals[0], result, n),
            CellOp::IntoInner => return self.runtime_unbox(item, vals[0]?, n),
            CellOp::Get | CellOp::Replace | CellOp::With => {}
        }
        let id = self.runtime_type(item, n)?;
        let node = self.runtime_handle(vals[0]?, n);
        let payload = self.owner_payload(node, id, false, n)?;
        match op {
            CellOp::Get => self.cell_out(item, payload, n),
            CellOp::Replace => {
                let old = self.cell_out(item, payload, n);
                let rep = self.rep_at(item, n)?;
                self.consume(vals[1], n);
                let at = match rep {
                    Rep::Scalar(_) => {
                        let place = rep.stored()?;
                        self.address(AddressBase::Address(payload), &[Step::Field(0)], place, n)
                    }
                    _ => payload,
                };
                self.install(at, rep, vals[1], n);
                old
            }
            CellOp::With => {
                let (a, r) = (types[1], types[2]);
                let pointer = self.pointer(payload, n);
                let params = vec![(Mode::Mut, item), (Mode::Take, a)];
                let callable = self
                    .t
                    .mk(TyKind::Fn(params, r, Marks::NONE, Callable::Plain));
                let entry = if self.core_callback(n) {
                    crate::body::closures::Entry::Core
                } else {
                    crate::body::closures::Entry::Step
                };
                self.call_lowered_entry(callable, vals[2]?, &[Some(pointer), vals[1]], n, entry)
            }
            CellOp::New | CellOp::IntoInner => unreachable!(
                "cell construction and destruction returned before the borrowed-cell dispatch"
            ),
        }
    }

    fn core_callback(&self, n: NodeId) -> bool {
        let Some(&f) = self.kids(n).get(3) else {
            return false;
        };
        matches!(self.call_target(f), Some(&Target::Definition(id))
            if matches!(self.p.by_definition[id.0 as usize],
                Some(Def::Fn(f)) if self.p.fns[f as usize].path.package_is("core", "1")))
    }

    fn cell_out(&mut self, item: TyId, payload: AddressId, n: NodeId) -> Option<ValueId> {
        let rep = self.rep_at(item, n)?;
        let value = self.runtime_read(payload, item, n);
        match rep {
            Rep::Place(id) => {
                let to = self.new_slot(PlaceTy::Declared(id), n);
                self.install(to, rep, value, n);
                let value = self.pointer(to, n);
                self.temp(item, Some(value));
                Some(value)
            }
            _ => value,
        }
    }
}
