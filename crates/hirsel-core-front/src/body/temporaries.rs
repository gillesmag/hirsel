use super::*;

#[derive(Clone, Copy, Default)]
pub(super) struct Reached {
    storage: Option<AddressId>,
    held: Option<u32>,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn new_slot(&mut self, ty: PlaceTy, n: NodeId) -> AddressId {
        self.out.counts.places += 1;
        let (storage, steps): (_, &[Step]) = match ty {
            PlaceTy::Value(Ty::Ptr(pt))
                if self.e.module.pointees[pt.index()] == Pointee::Token(IrTokenKind::Region) =>
            {
                let row = crate::layout::region_alias_row(
                    &mut self.e.module.types,
                    &mut self.e.types,
                    pt,
                );
                (PlaceTy::Declared(row), &[Step::Field(0)])
            }
            _ => (ty, &[]),
        };
        self.b.slots.push(storage);
        let slot = SlotId(self.b.slots.len() as u32 - 1);
        self.inst(Inst::StorageLive { slot }, n);
        self.address(AddressBase::Slot(slot), steps, ty, n)
    }
    pub(super) fn copy_argument(&mut self, at: At, call: u32, n: NodeId) {
        self.scalar_argument(call, at.ty, |cx| cx.use_place(at, Use::Value, n));
    }
    pub(super) fn scalar_argument<R>(
        &mut self,
        call: u32,
        ty: TyId,
        eval: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let scalar =
            self.copies(ty) && !self.is_view(ty) && matches!(self.rep(ty), Ok(Rep::Scalar(_)));
        if scalar {
            self.scalar_calls.push(call);
        }
        let r = eval(self);
        if scalar {
            self.scalar_calls.pop();
        }
        r
    }
    pub(super) fn argument_into(
        &mut self,
        call: u32,
        e: NodeId,
        w: Want,
        place: Option<AddressId>,
    ) -> (TyId, Option<ValueId>) {
        if place.is_some() {
            return self.expr_into(e, Some(w), place);
        }
        self.scalar_argument(call, w.ty, |cx| cx.expr_into(e, Some(w), None))
    }
    pub(super) fn scalar_kept_views(&mut self, from: usize, call: u32, anchors: &[u32]) {
        if self.scalar_calls.is_empty() {
            return;
        }
        for r in from..self.freezes.len() {
            let f = self.freezes[r];
            if matches!(f.hold, Hold::CallView(c, i) if c == call && anchors.contains(&i)) {
                let site = self.span(f.site);
                self.check_holds_skipping(f.place, Act::Read, site, |j, _| j == r);
            }
        }
    }
    pub(super) fn check_read_holds(&mut self, p: Place, crosses: bool, n: NodeId) -> bool {
        if !crosses || self.scalar_calls.is_empty() {
            return self.check_holds(p, Act::Read, n);
        }
        let calls = std::mem::take(&mut self.scalar_calls);
        let site = self.span(n);
        let ok = self.check_holds_skipping(
            p,
            Act::Read,
            site,
            |_, freeze| matches!(freeze.hold, Hold::CallMut(c, i) if i != u32::MAX && calls.contains(&c)),
        );
        self.scalar_calls = calls;
        ok
    }
    #[inline(always)]
    pub(super) fn temporary_storage(&self, t: cleanup::Temp) -> Option<AddressId> {
        if t.reached == 0 {
            None
        } else {
            self.reached_temps[t.reached as usize - 1].storage
        }
    }
    #[inline(always)]
    pub(super) fn temporary_held(&self, t: cleanup::Temp, statement: bool) -> bool {
        t.reached != 0
            && self.reached_temps[t.reached as usize - 1]
                .held
                .is_some_and(|d| statement || d < self.depth)
    }
    fn reached_temporary(&mut self, i: usize) -> usize {
        let cleanup::Owner::Temp(t) = self.owners[i] else {
            unreachable!("a reached owner is temporary")
        };
        if t.reached != 0 {
            return t.reached as usize - 1;
        }
        let id = self.reached_temps.len();
        self.reached_temps.push(Reached::default());
        if let cleanup::Owner::Temp(t) = &mut self.owners[i] {
            t.reached = id as u32 + 1;
        }
        id
    }
    pub(super) fn hold_reached(&mut self, fact: anchors::Fact) {
        if fact == 0 {
            return;
        }
        let start = self.retained_owners.len();
        self.retain_anchor_owners(fact);
        for k in start..self.retained_owners.len() {
            let i = self.retained_owners[k];
            let id = self.reached_temporary(i);
            let held = &mut self.reached_temps[id].held;
            *held = Some(held.map_or(self.depth, |d| d.min(self.depth)));
        }
        self.retained_owners.truncate(start);
        self.epoch += 1;
    }
    pub(super) fn end_value_owners(
        &mut self,
        mark: usize,
        value: Option<ValueId>,
        ty: TyId,
        n: NodeId,
    ) {
        if self.owners.len() == mark {
            return;
        }
        let fact = self.anchors.last;
        let reach = if fact != 0 && self.type_kind(ty) == Kind::Scoped {
            fact
        } else {
            0
        };
        if reach == 0 {
            self.end_owners(mark, value, false, n);
            return;
        }
        let start = self.retained_owners.len();
        self.retain_anchor_owners(reach);
        for k in start..self.retained_owners.len() {
            let i = self.retained_owners[k];
            if i >= mark {
                self.spill_temporary(i, n);
            }
        }
        self.retained_owners.truncate(start);
        self.end_reached_owners::<true>(mark, value, false, reach, n);
    }
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn entry_slot(&mut self, ty: PlaceTy, _n: NodeId) -> AddressId {
        self.b.slots.push(ty);
        let slot = SlotId(self.b.slots.len() as u32 - 1);
        self.entry_setup.push(Inst::StorageLive { slot });
        self.b.addresses.push(AddressInfo {
            base: AddressBase::Slot(slot),
            steps: PoolRange::EMPTY,
            ty,
        });
        let address = AddressId(self.b.addresses.len() as u32 - 1);
        self.entry_setup.push(Inst::Address {
            address,
            fail: None,
        });
        address
    }
    pub(super) fn entry_const(&mut self, t: Ty, bits: u64) -> ValueId {
        let result = self.value(t);
        self.entry_setup.push(Inst::Const { result, bits });
        result
    }
    pub(super) fn entry_address(
        &mut self,
        base: AddressBase,
        steps: &[Step],
        ty: PlaceTy,
    ) -> AddressId {
        debug_assert!(!steps.iter().any(|s| matches!(s, Step::Element(_))));
        let steps = PoolRange::push(&mut self.b.pools.steps, steps.iter().copied());
        self.b.addresses.push(AddressInfo { base, steps, ty });
        let address = AddressId(self.b.addresses.len() as u32 - 1);
        self.entry_setup.push(Inst::Address {
            address,
            fail: None,
        });
        address
    }
    pub(super) fn root_place(&mut self, address: AddressId, ty: TyId, n: NodeId) -> AddressId {
        if let Some(place @ PlaceTy::Declared(_)) = self.place_ty(ty, n) {
            let pointer = self.pointer(address, n);
            self.address(AddressBase::Value(pointer), &[], place, n)
        } else {
            address
        }
    }
    pub(super) fn entry_place(
        &mut self,
        base: AddressBase,
        steps: &[Step],
        ty: PlaceTy,
    ) -> AddressId {
        let address = self.entry_address(base, steps, ty);
        if !matches!(ty, PlaceTy::Declared(_)) {
            return address;
        }
        let ptr_ty = self.e.place_ptr(ty);
        let result = self.value(ptr_ty);
        self.entry_setup.push(Inst::Pointer { result, address });
        self.note_pointer(result, address);
        self.entry_address(AddressBase::Value(result), &[], ty)
    }
    fn own_slot(&self, t: cleanup::Temp) -> Option<SlotId> {
        let info = &self.b.addresses[self.pointer_address(t.value)?.index()];
        match info.base {
            AddressBase::Slot(slot) if info.steps.len == 0 => Some(slot),
            _ => None,
        }
    }
    fn lasting_storage(&mut self, t: cleanup::Temp, n: NodeId) -> (AddressId, bool) {
        match self.own_slot(t) {
            Some(slot) => {
                self.entry_setup.push(Inst::StorageLive { slot });
                let at = self.entry_address(AddressBase::Slot(slot), &[], PlaceTy::Declared(t.id));
                (at, true)
            }
            None => (self.entry_slot(PlaceTy::Declared(t.id), n), false),
        }
    }
    pub(super) fn spill_temporary(&mut self, i: usize, n: NodeId) {
        let cleanup::Owner::Temp(t) = self.owners[i] else {
            return;
        };
        if self.temporary_storage(t).is_some() || !self.live() {
            return;
        }
        let (storage, stays) = self.lasting_storage(t, n);
        let flag = self.entry_slot(PlaceTy::Value(Ty::Scalar(Scalar::Bool)), n);
        let off = self.value(Ty::Scalar(Scalar::Bool));
        self.entry_setup.push(Inst::Const {
            result: off,
            bits: 0,
        });
        self.entry_setup.push(Inst::Store {
            address: flag,
            value: off,
        });
        if !stays {
            let from = self.address(AddressBase::Value(t.value), &[], PlaceTy::Declared(t.id), n);
            self.inst(
                Inst::Copy {
                    to: storage,
                    from,
                    len: hirsel_core_ir::CopyLen::Whole,
                    transfer: Transfer::Move,
                },
                n,
            );
        }
        let on = self.konst(Ty::Scalar(Scalar::Bool), 1, n).unwrap();
        self.inst(
            Inst::Store {
                address: flag,
                value: on,
            },
            n,
        );
        let reached = self.reached_temporary(i);
        self.reached_temps[reached].storage = Some(storage);
        if let cleanup::Owner::Temp(t) = &mut self.owners[i] {
            t.flag = Some(flag);
            t.avail = Avail::Maybe;
        }
        self.epoch += 1;
    }
    pub(super) fn carry_temporary(&mut self, i: usize, n: NodeId) -> Option<cleanup::Owner> {
        let cleanup::Owner::Temp(t) = self.owners[i] else {
            return None;
        };
        if !self.live() || !matches!(t.avail, Avail::Live | Avail::Maybe) {
            return None;
        }
        if self.temporary_storage(t).is_some() {
            return Some(cleanup::Owner::Temp(t));
        }
        let (storage, _) = self.lasting_storage(t, n);
        let flag = self.entry_slot(PlaceTy::Value(Ty::Scalar(Scalar::Bool)), n);
        let off = self.value(Ty::Scalar(Scalar::Bool));
        self.entry_setup.push(Inst::Const {
            result: off,
            bits: 0,
        });
        self.entry_setup.push(Inst::Store {
            address: flag,
            value: off,
        });
        self.reached_temps.push(Reached {
            storage: Some(storage),
            held: None,
        });
        let carried = cleanup::Temp {
            flag: Some(flag),
            avail: Avail::Maybe,
            reached: self.reached_temps.len() as u32,
            ..t
        };
        self.carry_into(i, carried, n);
        Some(cleanup::Owner::Temp(carried))
    }
    pub(super) fn carry_into(&mut self, i: usize, to: cleanup::Temp, n: NodeId) {
        let cleanup::Owner::Temp(t) = self.owners[i] else {
            return;
        };
        let (Some(storage), Some(flag)) = (self.temporary_storage(to), to.flag) else {
            return;
        };
        if !self.live() {
            return;
        }
        let on = match (t.avail, t.flag) {
            (Avail::Live, _) => self.konst(Ty::Scalar(Scalar::Bool), 1, n),
            (Avail::Maybe, Some(f)) => {
                let on = self.value(Ty::Scalar(Scalar::Bool));
                self.inst(
                    Inst::Read {
                        result: on,
                        address: f,
                        mode: ReadMode::Bits,
                    },
                    n,
                );
                Some(on)
            }
            _ => None,
        };
        let Some(on) = on else { return };
        let stays = match self.temporary_storage(t) {
            Some(at) => at == storage,
            None => self.own_slot(t).is_some_and(|slot| {
                let info = &self.b.addresses[storage.index()];
                info.steps.len == 0 && matches!(info.base, AddressBase::Slot(s) if s == slot)
            }),
        };
        if !stays {
            let from = match self.temporary_storage(t) {
                Some(at) => at,
                None => self.address(AddressBase::Value(t.value), &[], PlaceTy::Declared(t.id), n),
            };
            self.inst(
                Inst::Copy {
                    to: storage,
                    from,
                    len: hirsel_core_ir::CopyLen::Whole,
                    transfer: Transfer::Move,
                },
                n,
            );
        }
        if t.flag != Some(flag) {
            self.inst(
                Inst::Store {
                    address: flag,
                    value: on,
                },
                n,
            );
        }
    }
    pub(super) fn snapshot(&mut self, from: ValueId, id: TypeId, n: NodeId) -> ValueId {
        let to = self.new_slot(PlaceTy::Declared(id), n);
        self.copy_to(to, from, id, n);
        self.snapshot_of(from, to, n)
    }
    pub(super) fn lent_snapshot(&mut self, from: ValueId, id: TypeId, n: NodeId) -> ValueId {
        let to = self.new_slot(PlaceTy::Declared(id), n);
        self.copy_lent(to, from, id, n);
        self.snapshot_of(from, to, n)
    }
    /// An owning callee held in storage is called in place; copying it out would
    /// move a field out of a local that cleanup drops whole, or move a slot out of
    /// itself so a second loop iteration would use it moved.
    pub(super) fn callee_place(&mut self, at: At, n: NodeId) -> Option<ValueId> {
        let stored =
            at.place.len > 0 || matches!(self.var(at.place.slot).binding, Binding::Slot(_));
        let owning = stored
            && !self.is_view(at.ty)
            && matches!(self.rep(at.ty), Ok(Rep::Place(id)) if self.e.needs_drop(id));
        if owning {
            self.place_ptr(at, n)
        } else {
            self.emit_place(at, n)
        }
    }
    fn snapshot_of(&mut self, from: ValueId, to: AddressId, n: NodeId) -> ValueId {
        let value = self.pointer(to, n);
        if let Some(id) = self.descriptors.of(Some(from)) {
            self.descriptors.values.insert(value, id);
        }
        value
    }
    pub(super) fn temporary_base(&mut self, n: NodeId) -> (TyId, Option<ValueId>) {
        let mut step = n;
        while self.kind(step) == NodeKind::Group {
            step = self.kids(step)[0];
        }
        if matches!(self.kind(step), NodeKind::Projection | NodeKind::Index) {
            self.stepped_temporary = Some(step);
        }
        let result = self.expr(n, None);
        self.stepped_temporary = None;
        result
    }
    pub(super) fn temporary_index(&mut self, n: NodeId) -> (TyId, Option<ValueId>) {
        let stepped = self.stepped_temporary.take() == Some(n);
        let c = self.kids(n);
        let (mut ty, mut value) = self.temporary_base(c[0]);
        while let Some(payload) = self.holder_payload(ty) {
            let (next, next_value) = self
                .payload_view_value(ty, value, payload, n)
                .expect("a holder reads its payload");
            ty = next;
            value = next_value;
        }
        let (collection, _) = self.indexed_type(ty);
        let Ok(elem) = self.index_element(collection, n) else {
            return (ERROR, None);
        };
        let index = self.index_operand(c[1]);
        let viewed = !self.copies(elem);
        let ty = if viewed {
            self.t.mk(TyKind::View(elem))
        } else {
            elem
        };
        let result = (|| {
            let pointer = value?;
            let index = index?;
            let place = self.place_ty(collection, n)?;
            let element = self.place_ty(elem, n)?;
            let base = self.address(AddressBase::Value(pointer), &[], place, n);
            let at = self.index_address(base, collection, index, element, n)?;
            match self.rep_at(elem, n)? {
                Rep::None => None,
                Rep::Scalar(t) => Some(self.read_bits(at, t, n)),
                Rep::Place(_) if viewed || stepped => Some(self.pointer(at, n)),
                Rep::Place(id) => {
                    let pointer = self.pointer(at, n);
                    Some(self.snapshot(pointer, id, n))
                }
            }
        })();
        (ty, result)
    }
}
