use super::*;

const HEAD: u64 = 24;

#[derive(Clone, Copy)]
pub(super) enum ElemSize {
    Known(u64),
    Rigid(ValueId),
}

impl Cx<'_, '_, '_> {
    pub(super) fn span_builder_op(
        &mut self,
        name: &str,
        tys: &[TyId],
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let elem = tys[0];
        let known = self.packed_plain_size(elem);
        if known.is_none() && !has_param(&self.t, elem) {
            self.gap(n, "span elements of this type are not built");
            return None;
        }
        let es = match known {
            Some(k) => ElemSize::Known(k),
            None if matches!(name, "with_capacity" | "push") => {
                ElemSize::Rigid(self.layout_size(elem, true, n)?)
            }
            None => ElemSize::Known(0),
        };
        match name {
            "builder" => {
                let id =
                    self.place_row(result, "a built-in result without a place is not built", n)?;
                let to = self.new_slot(PlaceTy::Declared(id), n);
                let blob_row = self.e.blob_buffer_row();
                let blob_field = self.address(
                    AddressBase::Address(to),
                    &[Step::Field(0)],
                    PlaceTy::Declared(blob_row),
                    n,
                );
                self.inst(
                    Inst::Carrier {
                        to: blob_field,
                        kind: hirsel_core_ir::CarrierKind::Empty,
                    },
                    n,
                );
                let region_ty = self.e.token_ptr(IrTokenKind::Region);
                let region_field = self.address(
                    AddressBase::Address(to),
                    &[Step::Field(1)],
                    PlaceTy::Value(region_ty),
                    n,
                );
                self.inst(
                    Inst::Store {
                        address: region_field,
                        value: vals[0]?,
                    },
                    n,
                );
                Some(self.pointer(to, n))
            }
            "with_capacity" => self.span_with_capacity(vals[0]?, vals[1]?, es, result, n),
            "push" => self.span_push(vals[0]?, vals[1], elem, tys.get(1).copied(), es, n),
            "finish" => self.span_finish(vals[0]?, tys.get(1).copied(), result, n),
            _ => {
                self.gap(n, "this span construction operation is not built");
                None
            }
        }
    }

    fn word_step_kind(&self, base: AddressBase, steps: &[Step], offset: u64) -> Option<Vec<Step>> {
        if !offset.is_multiple_of(8) {
            return None;
        }
        let types = &self.e.module.types;
        fn field_word_size(
            types: &[hirsel_core_layout::Row],
            fty: &FieldTy,
            depth: usize,
        ) -> Option<u64> {
            if depth > types.len() {
                return None;
            }
            match fty.projection_type(types) {
                FieldTy::Ptr(_)
                | FieldTy::BorrowMut(_)
                | FieldTy::Scalar(Scalar::U64 | Scalar::I64 | Scalar::F64)
                | FieldTy::Handle(_)
                | FieldTy::Dest
                | FieldTy::Writer
                | FieldTy::Fn(_)
                | FieldTy::Descriptor(_)
                | FieldTy::Code(_)
                | FieldTy::CodeSlot(_)
                | FieldTy::Box(_)
                | FieldTy::Rc(_)
                | FieldTy::Arc(_)
                | FieldTy::Shared(_)
                | FieldTy::RegionRef(_) => Some(8),
                FieldTy::Locator(_)
                | FieldTy::Text
                | FieldTy::FixedSpan(_)
                | FieldTy::SeqSpan(_)
                | FieldTy::IndexedSpan(_) => Some(32),
                FieldTy::FrozenBytes | FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => {
                    Some(24)
                }
                FieldTy::Inline(inner) => {
                    let row = types.get(inner.index())?;
                    if matches!(
                        row.repr,
                        hirsel_core_layout::Repr::Resource | hirsel_core_layout::Repr::Region
                    ) {
                        return Some(8);
                    }
                    let hirsel_core_layout::Body::Record(fields) = &row.body else {
                        return None;
                    };
                    let mut sum = 0u64;
                    for f in fields {
                        sum = sum.checked_add(field_word_size(types, &f.ty, depth + 1)?)?;
                    }
                    Some(sum)
                }
                _ => None,
            }
        }
        fn step_into_field(
            types: &[hirsel_core_layout::Row],
            fty: &FieldTy,
            offset: u64,
            out: &mut Vec<Step>,
            depth: usize,
        ) -> Option<()> {
            if depth > types.len() {
                return None;
            }
            let word = (offset / 8) as u32;
            match fty.projection_type(types) {
                FieldTy::FrozenBytes if word < 3 => {
                    out.push(Step::Field(word));
                    Some(())
                }
                FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) if word < 3 => {
                    let w = match word {
                        0 => SeqWord::Data,
                        1 => SeqWord::Len,
                        2 => SeqWord::Cap,
                        _ => return None,
                    };
                    out.push(Step::Seq(w));
                    Some(())
                }
                FieldTy::RegionRef(_)
                | FieldTy::Ptr(_)
                | FieldTy::BorrowMut(_)
                | FieldTy::Scalar(Scalar::U64 | Scalar::I64 | Scalar::F64)
                | FieldTy::Handle(_)
                | FieldTy::Dest
                | FieldTy::Writer
                | FieldTy::Fn(_)
                | FieldTy::Descriptor(_)
                | FieldTy::Code(_)
                | FieldTy::CodeSlot(_)
                | FieldTy::Box(_)
                | FieldTy::Rc(_)
                | FieldTy::Arc(_)
                | FieldTy::Shared(_)
                    if word == 0 =>
                {
                    Some(())
                }
                FieldTy::Inline(inner) => {
                    step_into_row(types, TypeId(inner.0), offset, out, depth + 1)
                }
                _ => None,
            }
        }
        fn step_into_row(
            types: &[hirsel_core_layout::Row],
            row_id: TypeId,
            offset: u64,
            out: &mut Vec<Step>,
            depth: usize,
        ) -> Option<()> {
            if depth > types.len() {
                return None;
            }
            let row = types.get(row_id.index())?;
            if matches!(
                row.repr,
                hirsel_core_layout::Repr::Resource | hirsel_core_layout::Repr::Region
            ) {
                return (offset == 0).then_some(());
            }
            let hirsel_core_layout::Body::Record(fields) = &row.body else {
                return None;
            };
            if fields.len() == 1 {
                let fty = fields[0].ty.projection_type(types);
                if matches!(
                    fty,
                    FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)
                ) {
                    return step_into_field(types, fty, offset, out, depth + 1);
                }
                out.push(Step::Field(0));
                return step_into_field(types, fty, offset, out, depth + 1);
            }
            let mut off = 0u64;
            for (fi, f) in fields.iter().enumerate() {
                let sz = field_word_size(types, &f.ty, depth + 1)?;
                if offset >= off && offset < off + sz {
                    out.push(Step::Field(fi as u32));
                    return step_into_field(types, &f.ty, offset - off, out, depth + 1);
                }
                off += sz;
            }
            None
        }
        enum Cur<'a> {
            Place(PlaceTy),
            Field(&'a FieldTy),
        }
        let mut cur = match base {
            AddressBase::Address(a) => Cur::Place(self.b.addresses[a.index()].ty),
            AddressBase::Slot(s) => Cur::Place(self.b.slots[s.index()]),
            AddressBase::Value(v) => match self.e.pointee_of(self.b.values[v.index()]) {
                Some(Pointee::Place(p)) => Cur::Place(*p),
                Some(Pointee::Node(FieldTy::Inline(t) | FieldTy::Box(t))) => {
                    Cur::Place(PlaceTy::Declared(TypeId(t.0)))
                }
                Some(Pointee::Static(d)) => match self.e.module.statics.get(d.index()) {
                    Some(hirsel_core_ir::Static::Aggregate { ty, .. }) => {
                        Cur::Place(PlaceTy::Declared(*ty))
                    }
                    Some(hirsel_core_ir::Static::Computed {
                        ty: FieldTy::Inline(t),
                        ..
                    }) => Cur::Place(PlaceTy::Declared(TypeId(t.0))),
                    _ => return None,
                },
                _ => return None,
            },
        };
        for step in steps {
            let Cur::Place(PlaceTy::Declared(t)) = cur else {
                return None;
            };
            let shape = types.get(t.index())?;
            let field = match *step {
                Step::Field(f) => shape.fields(None)?.get(f as usize)?,
                Step::CaseField { case, field: f } => shape.fields(Some(case))?.get(f as usize)?,
                _ => return None,
            };
            let fty = field.ty.projection_type(types);
            cur = match fty {
                FieldTy::Inline(next) => Cur::Place(PlaceTy::Declared(TypeId(next.0))),
                other => Cur::Field(other),
            };
        }
        let mut all = steps.to_vec();
        match cur {
            Cur::Field(f) => {
                step_into_field(types, f, offset, &mut all, 0)?;
                Some(all)
            }
            Cur::Place(PlaceTy::Declared(row_id)) => {
                step_into_row(types, row_id, offset, &mut all, 0)?;
                Some(all)
            }
            Cur::Place(PlaceTy::Value(_)) => None,
        }
    }

    pub(super) fn word_at(
        &mut self,
        base: AddressBase,
        steps: &[Step],
        offset: u64,
        t: Ty,
        n: NodeId,
    ) -> Option<AddressId> {
        if let Some(all) = self.word_step_kind(base, steps, offset) {
            return Some(self.address(base, &all, PlaceTy::Value(t), n));
        }
        let o = self.konst(Ty::Scalar(Scalar::U64), offset, n)?;
        let mut all = steps.to_vec();
        all.push(Step::Byte(o));
        Some(self.address(base, &all, PlaceTy::Value(t), n))
    }
    pub(super) fn put_word(
        &mut self,
        base: AddressBase,
        steps: &[Step],
        offset: u64,
        value: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let t = self.b.values[value.index()];
        let a = self.word_at(base, steps, offset, t, n)?;
        self.inst(Inst::Store { address: a, value }, n);
        Some(())
    }
    pub(super) fn get_word(
        &mut self,
        base: AddressBase,
        offset: u64,
        t: Ty,
        n: NodeId,
    ) -> Option<ValueId> {
        let a = self.word_at(base, &[], offset, t, n)?;
        Some(self.read_bits(a, t, n))
    }
    pub(super) fn word_op(
        &mut self,
        op: BinaryOp,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Binary {
                result,
                op,
                left,
                right,
                fail: None,
            },
            n,
        );
        result
    }
    pub(super) fn test(
        &mut self,
        op: CompareOp,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Compare {
                result,
                op,
                left,
                right,
            },
            n,
        );
        result
    }
    pub(super) fn branch(&mut self, condition: ValueId, yes: BlockId, no: BlockId, n: NodeId) {
        let (ye, ne) = (self.edge(yes, &[]), self.edge(no, &[]));
        self.end(
            Terminator::Branch {
                condition,
                yes: ye,
                no: ne,
            },
            Some(n),
        );
    }

    pub(super) fn blob_size(
        &mut self,
        capacity: ValueId,
        es: ElemSize,
        n: NodeId,
    ) -> Option<(ValueId, ValueId)> {
        let u64t = Ty::Scalar(Scalar::U64);
        let done = self.new_block(&[u64t, u64t]);
        let room = u64::MAX - HEAD - 7;
        let lim = match es {
            ElemSize::Known(k) => self.konst(u64t, room / k.max(1), n)?,
            ElemSize::Rigid(v) => {
                let one = self.konst(u64t, 1, n)?;
                let k = self.word_op(BinaryOp::Max, v, one, n);
                let room = self.konst(u64t, room, n)?;
                self.word_op(BinaryOp::Div, room, k, n)
            }
        };
        let over = self.test(CompareOp::Gt, capacity, lim, n);
        let (big, fits) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(over, big, fits, n);
        self.start(big);
        let max = self.konst(u64t, u64::MAX, n)?;
        self.jump(done, &[max, max], n);
        self.start(fits);
        let size = self.elem_size(es, n)?;
        let bytes = self.word_op(BinaryOp::Mul, capacity, size, n);
        let fifteen = self.konst(u64t, 15, n)?;
        let up = self.word_op(BinaryOp::Add, bytes, fifteen, n);
        let mask = self.konst(u64t, !7, n)?;
        let charge = self.word_op(BinaryOp::BitAnd, up, mask, n);
        let head = self.konst(u64t, HEAD, n)?;
        let total = self.word_op(BinaryOp::Add, bytes, head, n);
        self.jump(done, &[charge, total], n);
        self.start(done);
        let p = self.block_params(done);
        Some((p[0], p[1]))
    }

    pub(super) fn region_blob(
        &mut self,
        region: ValueId,
        capacity: ValueId,
        es: ElemSize,
        n: NodeId,
    ) -> Option<(ValueId, ValueId, ValueId, ValueId)> {
        let (charge, size) = self.blob_size(capacity, es, n)?;
        let blob_ty = self.e.byte_storage_ptr();
        let block = self.value(blob_ty);
        let available = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Alloc {
                result: block,
                available,
                region_entry: None,
                kind: AllocKind::Region,
                place: AllocPlace::Region(region),
                charge,
                overflow: None,
                size: AllocSize::Bytes(size),
                align: 8,
            },
            n,
        );
        Some((block, available, charge, size))
    }

    fn span_with_capacity(
        &mut self,
        region: ValueId,
        count: ValueId,
        es: ElemSize,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.place_row(result, "a built-in result without a place is not built", n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let (block, available, charge, size) = self.region_blob(region, count, es, n)?;
        let blob_ty = self.e.byte_storage_ptr();
        let null = self.konst(blob_ty, 0, n)?;
        let admitted = self.test(CompareOp::Ne, block, null, n);
        self.raise_unless(admitted, charge, available, n);
        let blob_row = self.e.blob_buffer_row();
        let blob_field = self.address(
            AddressBase::Address(to),
            &[Step::Field(0)],
            PlaceTy::Declared(blob_row),
            n,
        );
        self.inst(
            Inst::Carrier {
                to: blob_field,
                kind: hirsel_core_ir::CarrierKind::Block {
                    block,
                    len: size,
                    capacity: size,
                },
            },
            n,
        );
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let w = self.konst(Ty::Scalar(Scalar::U64), 8, n)?;
        for (offset, v) in [(0, count), (8, w), (16, zero)] {
            self.blob_put_u64(blob_field, offset, v, n)?;
        }
        let region_ty = self.e.token_ptr(IrTokenKind::Region);
        let region_field = self.address(
            AddressBase::Address(to),
            &[Step::Field(1)],
            PlaceTy::Value(region_ty),
            n,
        );
        self.inst(
            Inst::Store {
                address: region_field,
                value: region,
            },
            n,
        );
        Some(self.pointer(to, n))
    }

    fn span_push(
        &mut self,
        b: ValueId,
        x: Option<ValueId>,
        elem: TyId,
        region_arg: Option<TyId>,
        es: ElemSize,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let blob_ty = self.e.byte_storage_ptr();
        let region_ty = self.e.token_ptr(IrTokenKind::Region);
        let blob_row = self.e.blob_buffer_row();
        let Some(Pointee::Place(builder_place)) =
            self.e.pointee_of(self.b.values[b.index()]).cloned()
        else {
            return None;
        };
        let builder_root = self.address(AddressBase::Value(b), &[], builder_place, n);
        let blob_field = self.address(
            AddressBase::Address(builder_root),
            &[Step::Field(0)],
            PlaceTy::Declared(blob_row),
            n,
        );
        let region = match region_arg {
            Some(rt) => self.lexical_region(rt, n)?,
            None => {
                let region_field = self.address(
                    AddressBase::Address(builder_root),
                    &[Step::Field(1)],
                    PlaceTy::Value(region_ty),
                    n,
                );
                self.read_bits(region_field, region_ty, n)
            }
        };
        let null = self.konst(blob_ty, 0, n)?;
        let zero = self.konst(u64t, 0, n)?;
        let cur_len = self.blob_len(blob_field, n);
        let empty = self.test(CompareOp::Eq, cur_len, zero, n);
        let sized = self.new_block(&[u64t, u64t]);
        let (none, some) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(empty, none, some, n);
        self.start(none);
        self.jump(sized, &[zero, zero], n);
        self.start(some);
        let cap = self.blob_get_u64(blob_field, 0, n)?;
        let count = self.blob_get_u64(blob_field, 16, n)?;
        self.jump(sized, &[cap, count], n);
        self.start(sized);
        let p = self.block_params(sized);
        let (cap, count) = (p[0], p[1]);
        let put = self.new_block(&[]);
        let full = self.test(CompareOp::Eq, count, cap, n);
        let (grow, room) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(full, grow, room, n);
        self.start(room);
        self.jump(put, &[], n);
        self.start(grow);
        let two = self.konst(u64t, 2, n)?;
        let doubled = self.word_op(BinaryOp::Mul, cap, two, n);
        let four = self.konst(u64t, 4, n)?;
        let new_cap = self.word_op(BinaryOp::Max, doubled, four, n);
        let (fresh_block, available, charge, fresh_size) =
            self.region_blob(region, new_cap, es, n)?;
        let admitted = self.test(CompareOp::Ne, fresh_block, null, n);
        self.raise_unless(admitted, charge, available, n);
        let fresh = self.new_slot(PlaceTy::Declared(blob_row), n);
        self.inst(
            Inst::Carrier {
                to: fresh,
                kind: hirsel_core_ir::CarrierKind::Block {
                    block: fresh_block,
                    len: fresh_size,
                    capacity: fresh_size,
                },
            },
            n,
        );
        let w = self.konst(u64t, 8, n)?;
        for (offset, v) in [(0, new_cap), (8, w), (16, count)] {
            self.blob_put_u64(fresh, offset, v, n)?;
        }
        let has = self.test(CompareOp::Ne, count, zero, n);
        let (copy, after) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(has, copy, after, n);
        self.start(copy);
        let size = self.elem_size(es, n)?;
        let bytes = self.word_op(BinaryOp::Mul, count, size, n);
        let head = self.konst(u64t, HEAD, n)?;
        let from = self.blob_range_at(blob_field, head, bytes, n)?;
        let into = self.blob_range_at(fresh, head, bytes, n)?;
        self.inst(
            Inst::Copy {
                to: into,
                from,
                len: hirsel_core_ir::CopyLen::Bytes(bytes),
                transfer: Transfer::Plain,
            },
            n,
        );
        self.jump(after, &[], n);
        self.start(after);
        self.inst(
            Inst::Copy {
                to: blob_field,
                from: fresh,
                len: hirsel_core_ir::CopyLen::Whole,
                transfer: Transfer::Move,
            },
            n,
        );
        self.jump(put, &[], n);
        self.start(put);
        let count = self.blob_get_u64(blob_field, 16, n)?;
        let size = self.elem_size(es, n)?;
        let bytes = self.word_op(BinaryOp::Mul, count, size, n);
        let head = self.konst(u64t, HEAD, n)?;
        let at = self.word_op(BinaryOp::Add, bytes, head, n);
        let r = self.rep_at(elem, n)?;
        match es {
            ElemSize::Known(_) => self.encode_plain(blob_field, at, elem, r, x?, n)?,
            ElemSize::Rigid(_) => self.encode_rigid(blob_field, at, elem, x?, n)?,
        }
        let one = self.konst(u64t, 1, n)?;
        let next = self.word_op(BinaryOp::Add, count, one, n);
        self.blob_put_u64(blob_field, 16, next, n)?;
        None
    }

    fn elem_size(&mut self, es: ElemSize, n: NodeId) -> Option<ValueId> {
        match es {
            ElemSize::Known(k) => self.konst(Ty::Scalar(Scalar::U64), k, n),
            ElemSize::Rigid(v) => Some(v),
        }
    }
    fn encode_rigid(
        &mut self,
        blob: AddressId,
        at: ValueId,
        elem: TyId,
        x: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let (id, function, _) = self.key_function(key_glue::KeyOp::Encode, elem, n)?;
        let from = self.address(AddressBase::Value(x), &[], PlaceTy::Declared(id), n);
        let signature = self.e.source_signature(function);
        let args = PoolRange::push(
            &mut self.b.pools.args,
            [Arg::Address(from), Arg::Address(blob), Arg::Value(at)],
        );
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Direct(function),
            signature,
            args,
            results,
            fail: None,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        Some(())
    }

    pub(super) fn encode_plain(
        &mut self,
        blob: AddressId,
        at: ValueId,
        ty: TyId,
        r: Rep,
        x: ValueId,
        n: NodeId,
    ) -> Option<()> {
        match (self.t.kind(ty).clone(), r) {
            (TyKind::Unit, _) => Some(()),
            (_, Rep::Scalar(t)) => {
                let a = self.byte_at(blob, at, PlaceTy::Value(t), n)?;
                self.inst(
                    Inst::Store {
                        address: a,
                        value: x,
                    },
                    n,
                );
                Some(())
            }
            (_, Rep::Place(id)) => {
                let whole = self.address(AddressBase::Value(x), &[], PlaceTy::Declared(id), n);
                if let Some(cases) = self.private_variant_cases(ty) {
                    let size = self.packed_plain_size(ty)?;
                    let tag = self.value(Ty::Scalar(Scalar::U32));
                    self.inst(
                        Inst::Case {
                            result: tag,
                            address: whole,
                        },
                        n,
                    );
                    let done = self.new_block(&[]);
                    for case in 0..cases as u32 {
                        let next = if case + 1 < cases as u32 {
                            let value = self.konst(Ty::Scalar(Scalar::U32), u64::from(case), n)?;
                            let yes = self.test(CompareOp::Eq, tag, value, n);
                            let body = self.new_block(&[]);
                            let next = self.new_block(&[]);
                            self.branch(yes, body, next, n);
                            self.start(body);
                            Some(next)
                        } else {
                            None
                        };
                        let stored_tag = self.konst(Ty::Scalar(Scalar::U64), u64::from(case), n)?;
                        let dest =
                            self.byte_at(blob, at, PlaceTy::Value(Ty::Scalar(Scalar::U64)), n)?;
                        self.inst(
                            Inst::Store {
                                address: dest,
                                value: stored_tag,
                            },
                            n,
                        );
                        let mut offset = 8u64;
                        for (i, field) in
                            self.compact_fields(ty, Some(case))?.into_iter().enumerate()
                        {
                            let rep = self.rep_at(field, n)?;
                            if let Some(place) = rep.stored() {
                                let from = self.address(
                                    AddressBase::Address(whole),
                                    &[Step::CaseField {
                                        case,
                                        field: i as u32,
                                    }],
                                    place,
                                    n,
                                );
                                let value = match rep {
                                    Rep::Scalar(t) => self.read_bits(from, t, n),
                                    _ => self.pointer(from, n),
                                };
                                let off = self.add_k(at, offset, n)?;
                                self.encode_plain(blob, off, field, rep, value, n)?;
                            }
                            offset += self.packed_plain_size(field)?;
                        }
                        if offset < size {
                            let u64t = Ty::Scalar(Scalar::U64);
                            let start = self.add_k(at, offset, n)?;
                            let end = self.add_k(at, size, n)?;
                            let zero = self.konst(Ty::Scalar(Scalar::U8), 0, n)?;
                            let head = self.new_block(&[u64t]);
                            let body = self.new_block(&[]);
                            let after = self.new_block(&[]);
                            self.jump(head, &[start], n);
                            self.start(head);
                            let off = self.block_params(head)[0];
                            let more = self.test(CompareOp::Lt, off, end, n);
                            self.branch(more, body, after, n);
                            self.start(body);
                            let dest =
                                self.byte_at(blob, off, PlaceTy::Value(Ty::Scalar(Scalar::U8)), n)?;
                            self.inst(
                                Inst::Store {
                                    address: dest,
                                    value: zero,
                                },
                                n,
                            );
                            let next = self.add_k(off, 1, n)?;
                            self.jump(head, &[next], n);
                            self.start(after);
                        }
                        self.jump(done, &[], n);
                        if let Some(next) = next {
                            self.start(next);
                        }
                    }
                    self.start(done);
                    return Some(());
                }
                if let TyKind::Array(elem, count) = *self.t.kind(ty) {
                    let u64t = Ty::Scalar(Scalar::U64);
                    let stride = self.packed_plain_size(elem)?;
                    let stride = self.konst(u64t, stride, n)?;
                    let limit = self.konst(u64t, count, n)?;
                    let zero = self.konst(u64t, 0, n)?;
                    let head = self.new_block(&[u64t, u64t]);
                    let body = self.new_block(&[]);
                    let done = self.new_block(&[]);
                    self.jump(head, &[zero, at], n);
                    self.start(head);
                    let params = self.block_params(head);
                    let (index, off) = (params[0], params[1]);
                    let more = self.test(CompareOp::Lt, index, limit, n);
                    self.branch(more, body, done, n);
                    self.start(body);
                    let rep = self.rep_at(elem, n)?;
                    if let Some(place) = rep.stored() {
                        let from = self.address(
                            AddressBase::Address(whole),
                            &[Step::Field(0), Step::Element(index)],
                            place,
                            n,
                        );
                        let value = match rep {
                            Rep::Scalar(t) => self.read_bits(from, t, n),
                            _ => self.pointer(from, n),
                        };
                        self.encode_plain(blob, off, elem, rep, value, n)?;
                    }
                    let next = self.add_k(index, 1, n)?;
                    let after = self.add(off, stride, n);
                    self.jump(head, &[next, after], n);
                    self.start(done);
                    return Some(());
                }
                let count = self.plain_fields(ty)?;
                let mut offset = 0;
                for i in 0..count {
                    let field = self.field_ty(ty, i)?;
                    let fr = self.rep_at(field, n)?;
                    let place = self.place_ty(field, n)?;
                    let from =
                        self.address(AddressBase::Address(whole), &[Step::Field(i)], place, n);
                    let v = match fr {
                        Rep::None => continue,
                        Rep::Scalar(t) => self.read_bits(from, t, n),
                        Rep::Place(_) => self.pointer(from, n),
                    };
                    let k = self.konst(Ty::Scalar(Scalar::U64), offset, n)?;
                    let fat = self.word_op(BinaryOp::Add, at, k, n);
                    self.encode_plain(blob, fat, field, fr, v, n)?;
                    offset += self.packed_plain_size(field)?;
                }
                Some(())
            }
            _ => None,
        }
    }

    fn span_finish(
        &mut self,
        b: ValueId,
        region_ty: Option<TyId>,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.place_row(result, "a built-in result without a place is not built", n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let blob_row = self.e.blob_buffer_row();
        let Some(Pointee::Place(builder_place)) =
            self.e.pointee_of(self.b.values[b.index()]).cloned()
        else {
            return None;
        };
        let builder_root = self.address(AddressBase::Value(b), &[], builder_place, n);
        let blob_field = self.address(
            AddressBase::Address(builder_root),
            &[Step::Field(0)],
            PlaceTy::Declared(blob_row),
            n,
        );
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let cur_len = self.blob_len(blob_field, n);
        let empty = self.test(CompareOp::Eq, cur_len, zero, n);
        let done = self.new_block(&[]);
        let (none, some) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(empty, none, some, n);
        self.start(none);
        let mut bytes = vec![0u8; HEAD as usize];
        bytes[0] = 8;
        bytes[8] = 8;
        let d = self.e.static_bytes(&bytes);
        self.inst(
            Inst::Carrier {
                to,
                kind: hirsel_core_ir::CarrierKind::StaticLocator { data: d, at: 0 },
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(some);
        let region = match region_ty {
            Some(rt) => self.lexical_region(rt, n)?,
            None => {
                let region_ptr = self.e.token_ptr(IrTokenKind::Region);
                let region_field = self.address(
                    AddressBase::Address(builder_root),
                    &[Step::Field(1)],
                    PlaceTy::Value(region_ptr),
                    n,
                );
                self.read_bits(region_field, region_ptr, n)
            }
        };
        let region_param = self.region_param(region)?;
        let signature = self.e.sig(Signature {
            params: vec![
                Param::Address {
                    place: PlaceTy::Declared(blob_row),
                    loan: Loan::Take,
                },
                region_param,
            ],
            results: vec![],
            dest: Some(id),
            never: false,
            anchors: hirsel_core_ir::writer_lookup_anchors().to_vec(),
        });
        let args = PoolRange::push(
            &mut self.b.pools.args,
            [
                Arg::Address(to),
                Arg::Address(blob_field),
                Arg::Value(region),
            ],
        );
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let fail = self.fail_to(n);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Runtime(hirsel_core_ir::RtOp::FreezeSpan {
                input: blob_row,
                output: id,
            }),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        self.jump(done, &[], n);
        self.start(done);
        Some(self.pointer(to, n))
    }
}
