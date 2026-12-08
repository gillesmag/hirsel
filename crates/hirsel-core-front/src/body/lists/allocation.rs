use super::*;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn list_with_capacity(
        &mut self,
        item: TyId,
        count: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        self.list_with_capacity_at(item, count, result, AllocPlace::Current, 8, n)
    }

    pub(in crate::body) fn paired_bytes(
        &mut self,
        file: bool,
        head: ValueId,
        count: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let item = scalar(Scalar::U8);
        let carrier = self.list_carrier(item, n)?;
        let cap = self.carrier_word(head, carrier, SeqWord::Cap, n);
        let data = self.carrier_word(head, carrier, SeqWord::Data, n);
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let storage_ty = self.b.values[data.index()];
        let null = self.konst(storage_ty, 0, n)?;
        let owns = self.list_compare(CompareOp::Ne, cap, zero, n);
        let key = self.list_choose(owns, data, null, n);
        let (place, align) = if file {
            (AllocPlace::FilePartner(key), 4096)
        } else {
            (AllocPlace::ByteTail(key), 8)
        };
        self.list_with_capacity_at(item, count, result, place, align, n)
    }

    /// Admit the exact public capacity before the caller installs private bytes.
    /// The empty carrier owns no allocation. On refusal neither variant owns bytes.
    pub(in crate::body) fn private_buffer(
        &mut self,
        count: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let bytes = scalar(Scalar::U8);
        let list = self.list_carrier(bytes, n)?;
        let result_id = self.place_row(result, "private buffer result has no place", n)?;
        let cap = self.prelude("Capacity", n)?;
        let cap = self.t.mk(TyKind::Adt(cap, vec![]));
        let capacity = self.place_row(cap, "capacity has no place", n)?;
        let to = self.result_slot(PlaceTy::Declared(result_id), n);
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let storage = self.e.byte_storage_ptr();
        let null = self.konst(storage, 0, n)?;
        let empty = self.list_compare(CompareOp::Eq, count, zero, n);
        let allocate = self.new_block(&[]);
        let made = self.new_block(&[storage]);
        let done = self.new_block(&[]);
        let yes = self.edge(made, &[null]);
        let no = self.edge(allocate, &[]);
        self.end(
            Terminator::Branch {
                condition: empty,
                yes,
                no,
            },
            Some(n),
        );
        self.start(allocate);
        let plan = self.list_plan(bytes, count, None, n)?;
        let (block, room) = self.list_allocate(&plan, AllocPlace::PrivateBytes, n);
        let ok = self.list_compare(CompareOp::Ne, block, null, n);
        let refused = self.new_block(&[]);
        let yes = self.edge(made, &[block]);
        let no = self.edge(refused, &[]);
        self.end(
            Terminator::Branch {
                condition: ok,
                yes,
                no,
            },
            Some(n),
        );
        self.start(refused);
        self.list_refused(to, capacity, plan.charge, room, n);
        self.jump(done, &[], n);
        self.start(made);
        let data = self.block_params(made)[0];
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        let output = self.address(
            AddressBase::Address(to),
            &[Step::CaseField { case: 0, field: 0 }],
            PlaceTy::Declared(list),
            n,
        );
        self.list_allocated(output, list, data, count, zero, n);
        self.jump(done, &[], n);
        self.start(done);
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }

    pub(in crate::body) fn list_allocate(
        &mut self,
        plan: &ListPlan,
        place: AllocPlace,
        n: NodeId,
    ) -> (ValueId, ValueId) {
        self.list_allocate_aligned(plan, place, 8, n)
    }

    pub(super) fn list_allocate_aligned(
        &mut self,
        plan: &ListPlan,
        place: AllocPlace,
        align: u64,
        n: NodeId,
    ) -> (ValueId, ValueId) {
        let kind = AllocKind::own(plan.edge.clone());
        let alloc_ty = self.e.alloc_ptr(&kind, None);
        let block = self.value(alloc_ty);
        let available = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Alloc {
                result: block,
                available,
                region_entry: None,
                kind,
                place,
                charge: plan.charge,
                overflow: Some(plan.overflow),
                size: AllocSize::Capacity(plan.capacity),
                align,
            },
            n,
        );
        (block, available)
    }
}
