use super::super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(in crate::body) fn held_new(
        &mut self,
        item: TyId,
        value: Option<ValueId>,
        hash: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let size = self.layout_size(item, true, n)?;
        let base = self.konst(Ty::Scalar(Scalar::U64), 32, n)?;
        let one = self.konst(Ty::Scalar(Scalar::U64), 1, n)?;
        let requested = self.runtime_charge(one, size, base, n)?;
        let (row, input) = self.runtime_place(item, value, n)?;
        let [node, available, ..] = self.runtime_row(
            hirsel_core_ir::RtOp::HeldNew { item: row },
            &[Arg::Address(input), Arg::Value(hash), Arg::Value(requested)],
            n,
        )?;
        let ok = self.runtime_nonzero(self.b.values[node.index()], node, n)?;
        self.runtime_admitted(result, ok, [requested, available], n, |cx, to| {
            cx.consume(value, n);
            let node_ty = cx.b.values[node.index()];
            cx.runtime_store(to, &[Step::Field(0)], node_ty, node, n);
        })
    }

    pub(in crate::body) fn held_take(
        &mut self,
        item: TyId,
        value: ValueId,
        hash: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let row = self.runtime_type(item, n)?;
        let output = self.new_slot(PlaceTy::Declared(row), n);
        let handle = self.runtime_handle(value, n);
        let [ok, ..] = self.runtime_row(
            hirsel_core_ir::RtOp::HeldTake { item: row },
            &[Arg::Value(handle), Arg::Value(hash), Arg::Address(output)],
            n,
        )?;
        self.consume(Some(value), n);
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                let v = cx.runtime_read(output, ty, n);
                cx.runtime_case_payload(to, 0, ty, v, n);
            },
            |cx, to, error| {
                let pair = cx
                    .runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], error, n)
                    .unwrap();
                let TyKind::Tuple(parts) = cx.t.kind(error).clone() else {
                    unreachable!(
                        "the held-runtime error payload is the tuple from its checked result type"
                    )
                };
                if let Some(tag) = cx.runtime_field(pair, &[Step::Field(0)], parts[0], n) {
                    cx.inst(
                        Inst::SetCase {
                            address: tag,
                            case: 0,
                        },
                        n,
                    );
                }
                let held = cx
                    .runtime_field(pair, &[Step::Field(1)], parts[1], n)
                    .unwrap();
                let handle_ty = cx.b.values[handle.index()];
                cx.runtime_store(held, &[Step::Field(0)], handle_ty, handle, n);
            },
        )
    }

    pub(in crate::body) fn static_string(
        &mut self,
        data: &[u8],
        ty: TyId,
        owned: bool,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let id = self.runtime_type(ty, n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let u64t = Ty::Scalar(Scalar::U64);
        let kind = if data.is_empty() {
            hirsel_core_ir::CarrierKind::Empty
        } else {
            let length = self.konst(u64t, data.len() as u64, n)?;
            let d = self.e.static_bytes(data);
            if owned {
                let v_ty = self.e.static_ptr(d);
                let v = self.value(v_ty);
                self.inst(Inst::ReadStatic { result: v, data: d }, n);
                let [ptr, capacity, ..] = self.runtime_row(
                    hirsel_core_ir::RtOp::StaticString,
                    &[Arg::Value(v), Arg::Value(length)],
                    n,
                )?;
                hirsel_core_ir::CarrierKind::Block {
                    block: ptr,
                    len: length,
                    capacity,
                }
            } else {
                hirsel_core_ir::CarrierKind::Static {
                    data: d,
                    len: data.len() as u64,
                }
            }
        };
        self.inst(Inst::Carrier { to, kind }, n);
        Some(self.pointer(to, n))
    }

    pub(in crate::body) fn static_frozen(
        &mut self,
        from: AddressId,
        to: AddressId,
        n: NodeId,
    ) -> Option<()> {
        let u = Ty::Scalar(Scalar::U64);
        let storage_ty = self.e.byte_storage_ptr();
        let data_at = self.address(
            AddressBase::Address(from),
            &[Step::Seq(SeqWord::Data)],
            PlaceTy::Value(storage_ty),
            n,
        );
        let data = self.read_bits(data_at, storage_ty, n);
        let len_at = self.address(
            AddressBase::Address(from),
            &[Step::Seq(SeqWord::Len)],
            PlaceTy::Value(u),
            n,
        );
        let length = self.read_bits(len_at, u, n);
        let [data, meta, ..] = self.runtime_row(
            hirsel_core_ir::RtOp::StaticFrozen,
            &[Arg::Value(data), Arg::Value(length)],
            n,
        )?;
        for (index, (value, word_ty)) in [(data, storage_ty), (meta, u), (length, u)]
            .into_iter()
            .enumerate()
        {
            let at = self.byte_word(AddressBase::Address(to), index as u64, word_ty, n)?;
            self.inst(Inst::Store { address: at, value }, n);
        }
        Some(())
    }

    pub(in crate::body) fn record_resource_origin(
        &mut self,
        rid: TypeId,
        block: ValueId,
        n: NodeId,
    ) {
        self.runtime_row(
            hirsel_core_ir::RtOp::ResourceOrigin { item: rid },
            &[Arg::Value(block)],
            n,
        );
    }
}
