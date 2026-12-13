use super::{key_glue::KeyOp, *};
use hirsel_core_layout::map_index as idx;

#[derive(Clone, Copy)]
pub(super) struct MapEntry {
    ty: TyId,
    place: TypeId,
    collection: TyId,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn map_value(
        &mut self,
        name: &str,
        types: &[TyId],
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        match name {
            "new" => Some(self.empty_list(result, n)),
            "len" => {
                let entry = self.map_entry(types[0], types[1], n)?;
                Some(self.map_len(vals[0]?, entry, n))
            }
            "push_entry" => Some(self.map_push(types, vals, n)),
            "compact" => {
                let entry = self.map_entry(types[0], types[1], n)?;
                self.map_compact(vals[0]?, entry, n)?;
                Some(None)
            }
            "set_meta" => {
                let collection = self.map_type(types)?;
                let entry = self.map_live_entry(vals[0]?, collection, vals[1]?, n)?;
                let at = self.map_meta_at(entry, n);
                let bit = self.map_u64(idx::LIVE_BIT, n)?;
                let meta = self.map_binary(BinaryOp::BitOr, vals[2]?, bit, n);
                self.map_store(at, meta, n);
                Some(None)
            }
            "advance" => {
                let entry = self.map_entry(types[0], types[1], n)?;
                self.map_advance(vals[0]?, entry, n)?;
                Some(None)
            }
            "strong_empty" | "set_strong_empty" => {
                let (carrier, marker) = (vals[0]?, self.map_u64(idx::STRONG_EMPTY, n)?);
                if name == "strong_empty" {
                    let map_field = FieldTy::Map(
                        Box::new(self.edge_field(types[0], n)?),
                        Box::new(self.edge_field(types[1], n)?),
                    );
                    let storage_ty = self.e.storage_ptr(map_field);
                    let data_ptr = self.read_sequence_word(carrier, 0, storage_ty, n);
                    let data = self.value(Ty::Scalar(Scalar::U64));
                    self.inst(
                        Inst::Convert {
                            result: data,
                            flag: None,
                            operand: data_ptr,
                            mode: ConvertMode::PtrToInt,
                        },
                        n,
                    );
                    Some(Some(self.map_compare(CompareOp::Eq, data, marker, n)))
                } else {
                    let Some(Pointee::Place(place)) =
                        self.e.pointee_of(self.b.values[carrier.index()]).cloned()
                    else {
                        return None;
                    };
                    let to = self.address(AddressBase::Value(carrier), &[], place, n);
                    self.inst(
                        Inst::Carrier {
                            to,
                            kind: hirsel_core_ir::CarrierKind::MapStrongEmpty,
                        },
                        n,
                    );
                    Some(None)
                }
            }
            "mode" | "group_mask" | "set_strong" | "clear_index" | "group_match"
            | "group_empty" | "group_vacant" | "bucket_entry" | "install" | "erase" => {
                Some(self.map_index_value(name, types, vals, n))
            }
            "regrow" => Some(self.map_regrow(types, vals[0]?, vals[1]?, None, n)),
            "try_regrow" => Some(self.map_regrow(types, vals[0]?, vals[1]?, Some(result), n)),
            "with_value" => {
                let collection = self.map_type(types)?;
                let entry = self.map_live_entry(vals[0]?, collection, vals[1]?, n)?;
                let place = self.place_ty(types[1], n)?;
                let at = self.address(AddressBase::Address(entry), &[Step::Field(2)], place, n);
                let pointer = self.pointer(at, n);
                let callable = self.t.mk(TyKind::Fn(
                    vec![(Mode::Mut, types[1])],
                    result,
                    Marks::NONE,
                    Callable::Scoped,
                ));
                Some(self.call_lowered(callable, vals[2]?, &[Some(pointer)], n))
            }
            "take_entry" => {
                let collection = self.map_type(types)?;
                let entry = self.map_live_entry(vals[0]?, collection, vals[1]?, n)?;
                let value =
                    self.map_take_entry_values(vals[0]?, entry, result, types[0], types[1], n)?;
                self.temp(result, Some(value));
                Some(Some(value))
            }
            "swap_value" | "kill" => {
                let collection = self.map_type(types)?;
                let entry = self.map_live_entry(vals[0]?, collection, vals[1]?, n)?;
                let value_ty = self.place_ty(types[1], n)?;
                let value_at =
                    self.address(AddressBase::Address(entry), &[Step::Field(2)], value_ty, n);
                if name == "swap_value" {
                    let pointer = self.pointer(value_at, n);
                    Some(self.replace_value(types[1], Some(pointer), vals[2], n))
                } else {
                    Some(self.map_kill(vals[0]?, entry, value_at, types, n))
                }
            }
            "hash" | "place" | "strong" | "fast_class" | "candidate_equal" => {
                let (op, args) = match name {
                    "place" => (KeyOp::Place, vals),
                    "strong" => (KeyOp::Strong, vals),
                    "candidate_equal" => (KeyOp::CandidateEqual, vals),
                    "fast_class" => (KeyOp::Class, &[][..]),
                    _ => (KeyOp::Hash, vals),
                };
                Some(self.key_operation(op, types[0], args, n))
            }
            "slots" | "capacity" => {
                let word = if name == "slots" {
                    growth::FillWord::Used
                } else {
                    growth::FillWord::Capacity
                };
                Some(Some(self.fill_word(vals[0]?, None, word, n)))
            }
            "slot_meta" | "slot_key" | "slot_value" => {
                let collection = self.map_type(types)?;
                let entry = if name == "slot_meta" {
                    self.map_entry_at(vals[0]?, collection, vals[1]?, n)?
                } else {
                    self.map_live_entry(vals[0]?, collection, vals[1]?, n)?
                };
                let (field, ty) = match name {
                    "slot_meta" => (0, PlaceTy::Value(Ty::Scalar(Scalar::U64))),
                    "slot_key" => (1, self.place_ty(types[0], n)?),
                    _ => (2, self.place_ty(types[1], n)?),
                };
                let at = self.address(AddressBase::Address(entry), &[Step::Field(field)], ty, n);
                Some(match ty {
                    PlaceTy::Value(scalar) => Some(self.read_bits(at, scalar, n)),
                    PlaceTy::Declared(_) => {
                        self.read_carried(at, types[usize::from(name == "slot_value")], n)
                    }
                })
            }
            _ => None,
        }
    }

    pub(super) fn map_take_entry_values(
        &mut self,
        header: ValueId,
        entry: AddressId,
        result: TyId,
        key_ty: TyId,
        value_ty: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let to = self.slot(result, None, n)?;
        for (field, ty) in [(0, key_ty), (1, value_ty)] {
            let rep = match self.rep(ty) {
                Ok(rep) => rep,
                Err(what) => {
                    self.gap(n, what);
                    return None;
                }
            };
            let Some(place) = rep.stored() else {
                continue;
            };
            let from = self.address(
                AddressBase::Address(entry),
                &[Step::Field(field as u32 + 1)],
                place,
                n,
            );
            let value = self.read_carried_rep(from, rep, n);
            let dest = self.address(
                AddressBase::Address(to),
                &[Step::Field(field as u32)],
                place,
                n,
            );
            self.install(dest, rep, value, n);
        }
        let u = Ty::Scalar(Scalar::U64);
        let zero = self.konst(u, 0, n)?;
        let state = self.map_meta_at(entry, n);
        self.map_store(state, zero, n);
        let layout = self.map_entry(key_ty, value_ty, n)?;
        let live_at = self.map_live_at(header, layout, n)?;
        let live = self.read_bits(live_at, u, n);
        let one = self.konst(u, 1, n)?;
        let remaining = self.map_binary(BinaryOp::Sub, live, one, n);
        self.inst(
            Inst::Store {
                address: live_at,
                value: remaining,
            },
            n,
        );
        Some(self.pointer(to, n))
    }

    fn map_push(&mut self, types: &[TyId], vals: &[Option<ValueId>], n: NodeId) -> Option<ValueId> {
        let header = vals[0]?;
        let entry = self.map_entry(types[0], types[1], n)?;
        let record = self.new_slot(PlaceTy::Declared(entry.place), n);
        let at = self.map_meta_at(record, n);
        let bit = self.map_u64(idx::LIVE_BIT, n)?;
        let meta = self.map_binary(BinaryOp::BitOr, vals[1]?, bit, n);
        self.map_store(at, meta, n);
        for (i, value) in [vals[2], vals[3]].into_iter().enumerate() {
            let rep = match self.rep(types[i]) {
                Ok(rep) => rep,
                Err(what) => {
                    self.gap(n, what);
                    return None;
                }
            };
            if let Some(place) = rep.stored() {
                let field = i as u32 + 1;
                let at = self.address(
                    AddressBase::Address(record),
                    &[Step::Field(field)],
                    place,
                    n,
                );
                self.install(at, rep, value, n);
            }
        }
        self.map_push_record(header, record, n)?;
        None
    }

    fn map_push_record(&mut self, header: ValueId, from: AddressId, n: NodeId) -> Option<()> {
        let u = Ty::Scalar(Scalar::U64);
        let slots = self.read_sequence_word(header, 8, u, n);
        let cap = self.read_sequence_word(header, 16, u, n);
        let room = self.map_compare(CompareOp::Lt, slots, cap, n);
        self.require_invariant(room, n);
        let carrier = self.map_root(header, n)?;
        self.inst(Inst::SeqPush { carrier, from }, n);
        Some(())
    }

    fn map_meta_at(&mut self, entry: AddressId, n: NodeId) -> AddressId {
        let u = Ty::Scalar(Scalar::U64);
        self.address(
            AddressBase::Address(entry),
            &[Step::Field(0)],
            PlaceTy::Value(u),
            n,
        )
    }

    fn map_regrow(
        &mut self,
        types: &[TyId],
        header: ValueId,
        cap: ValueId,
        result: Option<TyId>,
        n: NodeId,
    ) -> Option<ValueId> {
        let entry = self.map_entry(types[0], types[1], n)?;
        let u = Ty::Scalar(Scalar::U64);
        let storage_ty = self.carrier_storage_ptr(header);
        let old_data = self.read_sequence_word(header, 0, storage_ty, n);
        let old_cap = self.read_sequence_word(header, 16, u, n);

        let key = self.layout_size(types[0], true, n)?;
        let value = self.layout_size(types[1], true, n)?;
        let extra = self.map_u64(hirsel_core_layout::charge::MAP_ENTRY_EXTRA, n)?;
        let (payload, _) = self.list_arith(ArithOp::Add, ArithMode::Saturating, key, value, n);
        let (logical, _) = self.list_arith(ArithOp::Add, ArithMode::Saturating, payload, extra, n);
        let mut plan = self.list_plan_with_logical(entry.ty, logical, cap, None, n)?;
        plan.edge = FieldTy::Map(
            Box::new(self.edge_field(types[0], n)?),
            Box::new(self.edge_field(types[1], n)?),
        );
        let bound = self.map_u64(idx::MAX_CAPACITY, n)?;
        let over_bound = self.map_compare(CompareOp::Gt, cap, bound, n);
        plan.overflow = self.list_bool(BinaryOp::BitOr, plan.overflow, over_bound, n);
        let bounded = self.map_binary(BinaryOp::Min, cap, bound, n);
        let groups = self.map_group_count(bounded, n)?;
        let wide = self.map_index_width(cap, n)?;
        let stride = self.map_group_stride(wide, n)?;

        let zero = self.map_u64(0, n)?;
        let empty = self.map_compare(CompareOp::Eq, old_cap, zero, n);
        let first = self.new_block(&[]);
        let growth = self.new_block(&[]);
        let allocated = self.new_block(&[storage_ty, u, Ty::Scalar(Scalar::Bool)]);
        self.map_branch(empty, first, growth, n);
        self.start(first);
        let mark_ptr = self.read_sequence_word(header, 0, storage_ty, n);
        let mark = self.value(u);
        self.inst(
            Inst::Convert {
                result: mark,
                flag: None,
                operand: mark_ptr,
                mode: ConvertMode::PtrToInt,
            },
            n,
        );
        let strong_empty = self.map_u64(idx::STRONG_EMPTY, n)?;
        let was_strong = self.map_compare(CompareOp::Eq, mark, strong_empty, n);
        let class = self.key_operation(key_glue::KeyOp::Class, types[0], &[], n)?;
        let zero_class = self.konst(Ty::Scalar(Scalar::U8), 0, n)?;
        let composite = self.map_compare(CompareOp::Eq, class, zero_class, n);
        let strong = self.list_bool(BinaryOp::BitOr, was_strong, composite, n);
        let (block, available) = self.list_allocate(&plan, AllocPlace::Current, n);
        self.jump(allocated, &[block, available, strong], n);
        self.start(growth);
        let strong = self.map_mode_bit(header, idx::STRONG, n)?;
        let (block, available) = self.list_allocate(&plan, AllocPlace::Like(old_data), n);
        self.jump(allocated, &[block, available, strong], n);
        self.start(allocated);
        let incoming = self.block_params(allocated);
        let (block, available, strong) = (incoming[0], incoming[1], incoming[2]);
        let null = self.konst(storage_ty, 0, n)?;
        let ok = self.map_compare(CompareOp::Ne, block, null, n);
        let charge = plan.charge;
        let strong_bit = self.map_u64(idx::STRONG, n)?;
        let wide_bit = self.map_u64(idx::WIDE, n)?;
        let strong_word = self.map_pick_u64(strong, strong_bit, zero, n);
        let wide_word = self.map_pick_u64(wide, wide_bit, zero, n);
        let mode = self.map_binary(BinaryOp::BitOr, strong_word, wide_word, n);
        let allocate =
            |cx: &mut Self| cx.map_relocate(header, entry, block, cap, [groups, stride, mode], n);
        let Some(result) = result else {
            self.raise_unless(ok, charge, available, n);
            allocate(self)?;
            return None;
        };
        self.runtime_result(
            result,
            ok,
            n,
            |cx, _, _| {
                let _ = allocate(cx);
            },
            |cx, to, capacity| {
                if let Some(place) = cx.place_ty(capacity, n) {
                    let at = cx.address(
                        AddressBase::Address(to),
                        &[Step::CaseField { case: 1, field: 0 }],
                        place,
                        n,
                    );
                    cx.runtime_capacity(at, charge, available, n);
                }
            },
        )
    }

    fn map_relocate(
        &mut self,
        header: ValueId,
        entry: MapEntry,
        block: ValueId,
        cap: ValueId,
        [groups, group_stride, mode]: [ValueId; 3],
        n: NodeId,
    ) -> Option<()> {
        let u = Ty::Scalar(Scalar::U64);
        let header_ty = self.b.values[header.index()];
        let Some(Pointee::Place(header_place)) = self.e.pointee_of(header_ty).cloned() else {
            return None;
        };
        let PlaceTy::Declared(header_row) = header_place else {
            return None;
        };
        let old = self.new_slot(header_place, n);
        let root = self.map_root(header, n)?;
        self.inst(
            Inst::Copy {
                to: old,
                from: root,
                len: hirsel_core_ir::CopyLen::Whole,
                transfer: hirsel_core_ir::Transfer::Move,
            },
            n,
        );
        let zero = self.konst(u, 0, n)?;
        let one = self.konst(u, 1, n)?;
        let root = self.map_root(header, n)?;
        self.inst(
            Inst::Carrier {
                to: root,
                kind: hirsel_core_ir::CarrierKind::Block {
                    block,
                    len: zero,
                    capacity: cap,
                },
            },
            n,
        );
        let old_header = self.pointer(old, n);
        let slots = self.read_sequence_word(old_header, 8, u, n);
        let head = self.new_block(&[u]);
        let body = self.new_block(&[]);
        let moved = self.new_block(&[]);
        self.jump(head, &[zero], n);
        self.start(head);
        let i = self.block_params(head)[0];
        let next = self.map_binary(BinaryOp::Add, i, one, n);
        let more = self.map_compare(CompareOp::Lt, i, slots, n);
        self.map_branch(more, body, moved, n);
        self.start(body);
        let source = self.map_entry_at(old_header, entry.collection, i, n)?;
        let at = self.map_meta_at(source, n);
        let state = self.read_bits(at, u, n);
        let active = self.map_compare(CompareOp::Ne, state, zero, n);
        let keep = self.new_block(&[]);
        let skip = self.new_block(&[]);
        self.map_branch(active, keep, skip, n);
        self.start(keep);
        self.map_push_record(header, source, n)?;
        let at = self.map_meta_at(source, n);
        self.map_store(at, zero, n);
        self.jump(head, &[next], n);
        self.start(skip);
        self.jump(head, &[next], n);
        self.start(moved);
        let live = self.read_sequence_word(header, 8, u, n);
        let live_at = self.map_live_at(header, entry, n)?;
        self.map_store(live_at, live, n);
        let group_mask = self.map_binary(BinaryOp::Sub, groups, one, n);
        let at = self.map_header_at(header, idx::GROUP_MASK, n)?;
        self.map_store(at, group_mask, n);
        let at = self.map_header_at(header, idx::MODE, n)?;
        self.map_store(at, mode, n);
        let at = self.map_header_at(header, 24, n)?;
        self.map_store(at, zero, n);
        let groups_view = self.map_groups_carrier(header, n)?;
        self.map_clear(header, groups_view, groups, group_stride, n)?;
        self.emit_drop(AddressBase::Address(old), header_row, n);
        Some(())
    }

    fn map_compact(&mut self, header: ValueId, entry: MapEntry, n: NodeId) -> Option<()> {
        let u = Ty::Scalar(Scalar::U64);
        let slots = self.read_sequence_word(header, 8, u, n);
        let zero = self.konst(u, 0, n)?;
        let one = self.konst(u, 1, n)?;
        let head = self.new_block(&[u, u]);
        let body = self.new_block(&[]);
        let packed = self.new_block(&[]);
        self.jump(head, &[zero, zero], n);
        self.start(head);
        let ps = self.block_params(head);
        let (i, live) = (ps[0], ps[1]);
        let next_i = self.map_binary(BinaryOp::Add, i, one, n);
        let more = self.map_compare(CompareOp::Lt, i, slots, n);
        self.map_branch(more, body, packed, n);
        self.start(body);
        let source = self.map_entry_at(header, entry.collection, i, n)?;
        let at = self.map_meta_at(source, n);
        let state = self.read_bits(at, u, n);
        let active = self.map_compare(CompareOp::Ne, state, zero, n);
        let keep = self.new_block(&[]);
        let skip = self.new_block(&[]);
        self.map_branch(active, keep, skip, n);
        self.start(keep);
        let next_live = self.map_binary(BinaryOp::Add, live, one, n);
        let moved = self.new_block(&[]);
        let unchanged = self.map_compare(CompareOp::Eq, i, live, n);
        let after = self.new_block(&[]);
        self.map_branch(unchanged, after, moved, n);
        self.start(moved);
        let to = self.map_entry_at(header, entry.collection, live, n)?;
        let from = self.map_entry_at(header, entry.collection, i, n)?;
        self.inst(Inst::Exchange { a: to, b: from }, n);
        self.jump(after, &[], n);
        self.start(after);
        self.jump(head, &[next_i, next_live], n);
        self.start(skip);
        self.jump(head, &[next_i, live], n);
        self.start(packed);
        let fits = self.map_compare(CompareOp::Le, live, slots, n);
        self.require_invariant(fits, n);
        let carrier = self.map_root(header, n)?;
        self.inst(
            Inst::SeqTruncate {
                carrier,
                to: live,
                ty: entry.place,
                fail: None,
            },
            n,
        );
        let live_at = self.map_live_at(header, entry, n)?;
        self.map_store(live_at, live, n);
        Some(())
    }

    fn map_branch(&mut self, condition: ValueId, yes: BlockId, no: BlockId, n: NodeId) {
        let yes = self.edge(yes, &[]);
        let no = self.edge(no, &[]);
        self.end(Terminator::Branch { condition, yes, no }, Some(n));
    }

    fn map_group_count(&mut self, cap: ValueId, n: NodeId) -> Option<ValueId> {
        let u = Ty::Scalar(Scalar::U64);
        let min_cap = self.map_u64(idx::GROUP_WIDTH as u64 / 2, n)?;
        let cap = self.map_binary(BinaryOp::Max, cap, min_cap, n);
        let twice = self.map_binary(BinaryOp::Add, cap, cap, n);
        let one = self.map_u64(1, n)?;
        let last = self.map_binary(BinaryOp::Sub, twice, one, n);
        let leading = self.value(u);
        self.inst(
            Inst::ScalarUnary {
                result: leading,
                op: hirsel_core_ir::ScalarUnaryOp::LeadingZeros,
                operand: last,
            },
            n,
        );
        let width = self.map_u64(60, n)?;
        let bits = self.map_binary(BinaryOp::Sub, width, leading, n);
        Some(self.map_binary(BinaryOp::Shl, one, bits, n))
    }

    fn map_kill(
        &mut self,
        header: ValueId,
        entry: AddressId,
        value_at: AddressId,
        types: &[TyId],
        n: NodeId,
    ) -> Option<ValueId> {
        let rep = match self.rep(types[1]) {
            Ok(rep) => rep,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        let value = self.read_carried_rep(value_at, rep, n);
        let saved = self.slot(types[1], value, n)?;
        let value = self.read_carried_rep(saved, rep, n);
        self.temp(types[1], value);
        let key_ty = self.place_ty(types[0], n)?;
        let key = self.address(AddressBase::Address(entry), &[Step::Field(1)], key_ty, n);
        self.drop_map_key(key, types[0], n);
        let u = Ty::Scalar(Scalar::U64);
        let zero = self.konst(u, 0, n)?;
        let state = self.map_meta_at(entry, n);
        self.map_store(state, zero, n);
        let layout = self.map_entry(types[0], types[1], n)?;
        let live_at = self.map_live_at(header, layout, n)?;
        let live = self.read_bits(live_at, u, n);
        let one = self.konst(u, 1, n)?;
        let remaining = self.map_binary(BinaryOp::Sub, live, one, n);
        self.inst(
            Inst::Store {
                address: live_at,
                value: remaining,
            },
            n,
        );
        value
    }
    fn map_root(&mut self, header: ValueId, n: NodeId) -> Option<AddressId> {
        let Some(Pointee::Place(place)) = self.e.pointee_of(self.b.values[header.index()]).cloned()
        else {
            return None;
        };
        Some(self.address(AddressBase::Value(header), &[], place, n))
    }

    fn map_groups_carrier(&mut self, carrier: ValueId, n: NodeId) -> Option<AddressId> {
        let from = self.map_root(carrier, n)?;
        let blob_row = self.e.blob_carrier_row();
        let to = self.new_slot(PlaceTy::Declared(blob_row), n);
        self.inst(
            Inst::Carrier {
                to,
                kind: hirsel_core_ir::CarrierKind::MapGroups { from },
            },
            n,
        );
        Some(to)
    }

    fn map_group_at(
        &mut self,
        header: ValueId,
        view: AddressId,
        offset: ValueId,
        scalar: Scalar,
        n: NodeId,
    ) -> Option<AddressId> {
        let len = self.blob_len(view, n);
        let size = self.map_u64(scalar.size(), n)?;
        let (end, over) = self.list_arith(ArithOp::Add, ArithMode::Checked, offset, size, n);
        let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, n)?;
        let fits = self.map_compare(CompareOp::Le, end, len, n);
        let ok = self.list_bool(BinaryOp::BitAnd, no_over, fits, n);
        self.require_invariant(ok, n);
        let root = self.map_root(header, n)?;
        Some(self.address(
            AddressBase::Address(root),
            &[Step::Deref, Step::Field(2), Step::Byte(offset)],
            PlaceTy::Value(Ty::Scalar(scalar)),
            n,
        ))
    }

    fn map_live_at(&mut self, header: ValueId, _entry: MapEntry, n: NodeId) -> Option<AddressId> {
        self.map_header_at(header, 0, n)
    }
    fn map_type(&mut self, types: &[TyId]) -> Option<TyId> {
        Some(self.map_entry(types[0], types[1], self.header)?.collection)
    }
    fn map_compare(&mut self, op: CompareOp, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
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
    fn map_binary(&mut self, op: BinaryOp, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
        let arithmetic = match op {
            BinaryOp::Add => Some(ArithOp::Add),
            BinaryOp::Sub => Some(ArithOp::Sub),
            _ => None,
        };
        if let Some(op) = arithmetic {
            return self.list_arith(op, ArithMode::Wrapping, left, right, n).0;
        }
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
    fn map_cast(&mut self, to: Ty, operand: ValueId, mode: ConvertMode, n: NodeId) -> ValueId {
        let result = self.value(to);
        self.inst(
            Inst::Convert {
                result,
                flag: None,
                operand,
                mode,
            },
            n,
        );
        result
    }

    fn map_u64(&mut self, bits: u64, n: NodeId) -> Option<ValueId> {
        self.konst(Ty::Scalar(Scalar::U64), bits, n)
    }

    fn map_store(&mut self, address: AddressId, value: ValueId, n: NodeId) {
        self.inst(Inst::Store { address, value }, n);
    }

    fn map_header_at(&mut self, carrier: ValueId, bytes: u64, n: NodeId) -> Option<AddressId> {
        let u = Ty::Scalar(Scalar::U64);
        let cap = self.read_sequence_word(carrier, 16, u, n);
        let zero = self.map_u64(0, n)?;
        let allocated = self.map_compare(CompareOp::Ne, cap, zero, n);
        self.require_invariant(allocated, n);
        let root = self.map_root(carrier, n)?;
        let word = self.map_u64(bytes / 8, n)?;
        Some(self.address(
            AddressBase::Address(root),
            &[Step::Deref, Step::Field(1), Step::Index(word)],
            PlaceTy::Value(u),
            n,
        ))
    }

    fn map_header_word(&mut self, carrier: ValueId, bytes: u64, n: NodeId) -> Option<ValueId> {
        let address = self.map_header_at(carrier, bytes, n)?;
        Some(self.read_bits(address, Ty::Scalar(Scalar::U64), n))
    }

    fn map_mode_bit(&mut self, carrier: ValueId, bit: u64, n: NodeId) -> Option<ValueId> {
        let mode = self.map_header_word(carrier, idx::MODE, n)?;
        let bit = self.map_u64(bit, n)?;
        let mode = self.map_binary(BinaryOp::BitAnd, mode, bit, n);
        let zero = self.map_u64(0, n)?;
        Some(self.map_compare(CompareOp::Ne, mode, zero, n))
    }

    fn map_index_width(&mut self, cap: ValueId, n: NodeId) -> Option<ValueId> {
        let narrow_max = self.map_u64(idx::WIDE_CAPACITY, n)?;
        Some(self.map_compare(CompareOp::Gt, cap, narrow_max, n))
    }

    fn map_pick_u64(&mut self, flag: ValueId, yes: ValueId, no: ValueId, n: NodeId) -> ValueId {
        let yes_edge = self.new_block(&[]);
        let no_edge = self.new_block(&[]);
        let join = self.new_block(&[Ty::Scalar(Scalar::U64)]);
        self.map_branch(flag, yes_edge, no_edge, n);
        self.start(yes_edge);
        self.jump(join, &[yes], n);
        self.start(no_edge);
        self.jump(join, &[no], n);
        self.start(join);
        self.block_params(join)[0]
    }

    fn map_group_stride(&mut self, wide: ValueId, n: NodeId) -> Option<ValueId> {
        let wide_bytes = self.map_u64(idx::WIDE_GROUP_BYTES, n)?;
        let narrow_bytes = self.map_u64(idx::NARROW_GROUP_BYTES, n)?;
        Some(self.map_pick_u64(wide, wide_bytes, narrow_bytes, n))
    }

    fn map_group_offset(&mut self, group: ValueId, stride: ValueId, n: NodeId) -> ValueId {
        self.list_arith(ArithOp::Mul, ArithMode::Wrapping, group, stride, n)
            .0
    }

    fn map_control_mask(
        &mut self,
        groups: AddressId,
        group_off: ValueId,
        tag: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        use hirsel_core_ir::{SimdOp, Vector};

        let sixteen = self.map_u64(16, n)?;
        let g_len = self.blob_len(groups, n);
        let (end, over) = self.list_arith(ArithOp::Add, ArithMode::Checked, group_off, sixteen, n);
        let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, n)?;
        let fits = self.map_compare(CompareOp::Le, end, g_len, n);
        let ok = self.list_bool(BinaryOp::BitAnd, no_over, fits, n);
        self.require_invariant(ok, n);
        let addr = self.address(
            AddressBase::Address(groups),
            &[Step::Deref, Step::Byte(group_off)],
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        let group = self.pointer(addr, n);
        let shape = Ty::Vector(Vector::U8x16);
        let control = self.value(shape);
        self.inst(
            Inst::Simd {
                result: control,
                op: SimdOp::Lanes,
                first: group,
                second: None,
                fail: None,
            },
            n,
        );
        let first = if let Some(tag) = tag {
            let expected = self.value(shape);
            self.inst(
                Inst::Simd {
                    result: expected,
                    op: SimdOp::Splat,
                    first: tag,
                    second: None,
                    fail: None,
                },
                n,
            );
            let matched = self.value(shape);
            self.inst(
                Inst::Simd {
                    result: matched,
                    op: SimdOp::Eq,
                    first: control,
                    second: Some(expected),
                    fail: None,
                },
                n,
            );
            matched
        } else {
            control
        };
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Simd {
                result,
                op: SimdOp::Bitmask,
                first,
                second: None,
                fail: None,
            },
            n,
        );
        Some(result)
    }

    fn map_bucket(
        &mut self,
        carrier: ValueId,
        bucket: ValueId,
        n: NodeId,
    ) -> Option<(AddressId, ValueId, ValueId, ValueId)> {
        let wide = self.map_mode_bit(carrier, idx::WIDE, n)?;
        let stride = self.map_group_stride(wide, n)?;
        let four = self.map_u64(4, n)?;
        let low = self.map_u64(idx::GROUP_WIDTH as u64 - 1, n)?;
        let group = self.map_binary(BinaryOp::Shr, bucket, four, n);
        let lane = self.map_binary(BinaryOp::BitAnd, bucket, low, n);
        let group_off = self.map_group_offset(group, stride, n);
        let groups = self.map_groups_carrier(carrier, n)?;
        Some((groups, group_off, lane, wide))
    }

    fn map_bucket_entry(
        &mut self,
        header: ValueId,
        (groups, group_off, lane, wide): (AddressId, ValueId, ValueId, ValueId),
        store: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        let word = Ty::Scalar(Scalar::U64);
        let large = self.new_block(&[]);
        let small = self.new_block(&[]);
        let types = [word];
        let join = self.new_block(if store.is_some() { &[] } else { &types });
        self.map_branch(wide, large, small, n);
        for (block, scalar) in [(large, Scalar::U64), (small, Scalar::U32)] {
            self.start(block);
            let ty = Ty::Scalar(scalar);
            let bytes = self.map_u64(scalar.size(), n)?;
            let width = self.map_u64(idx::GROUP_WIDTH as u64, n)?;
            let (index, _) = self.list_arith(ArithOp::Mul, ArithMode::Wrapping, lane, bytes, n);
            let delta = self.map_binary(BinaryOp::Add, width, index, n);
            let offset = self.map_binary(BinaryOp::Add, group_off, delta, n);
            if let Some(value) = store {
                let at = self.map_group_at(header, groups, offset, scalar, n)?;
                let value = if ty == word {
                    value
                } else {
                    self.map_cast(ty, value, ConvertMode::Truncate, n)
                };
                self.map_store(at, value, n);
                self.jump(join, &[], n);
            } else {
                let at = self.byte_at(groups, offset, PlaceTy::Value(ty), n)?;
                let value = self.read_bits(at, ty, n);
                let value = if ty == word {
                    value
                } else {
                    self.map_cast(word, value, ConvertMode::Widen, n)
                };
                self.jump(join, &[value], n);
            }
        }
        self.start(join);
        self.block_params(join).first().copied()
    }

    fn map_advance(&mut self, carrier: ValueId, entry: MapEntry, n: NodeId) -> Option<()> {
        let u = Ty::Scalar(Scalar::U64);
        let one = self.map_u64(1, n)?;
        let at = self.map_live_at(carrier, entry, n)?;
        let live = self.read_bits(at, u, n);
        let live = self.map_binary(BinaryOp::Add, live, one, n);
        self.map_store(at, live, n);
        Some(())
    }

    fn map_clear(
        &mut self,
        header: ValueId,
        groups_view: AddressId,
        groups: ValueId,
        stride: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let u = Ty::Scalar(Scalar::U64);
        let zero = self.map_u64(0, n)?;
        let one = self.map_u64(1, n)?;
        let eight = self.map_u64(8, n)?;
        let empty = self.map_u64(u64::MAX, n)?;
        let head = self.new_block(&[u]);
        let body = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.jump(head, &[zero], n);
        self.start(head);
        let index = self.block_params(head)[0];
        let more = self.map_compare(CompareOp::Lt, index, groups, n);
        self.map_branch(more, body, done, n);
        self.start(body);
        let group_off = self.map_group_offset(index, stride, n);
        let first = self.map_group_at(header, groups_view, group_off, Scalar::U64, n)?;
        let second_off = self.map_binary(BinaryOp::Add, group_off, eight, n);
        let second = self.map_group_at(header, groups_view, second_off, Scalar::U64, n)?;
        self.map_store(first, empty, n);
        self.map_store(second, empty, n);
        let next = self.map_binary(BinaryOp::Add, index, one, n);
        self.jump(head, &[next], n);
        self.start(done);
        Some(())
    }

    fn map_index_value(
        &mut self,
        name: &str,
        types: &[TyId],
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = vals[0]?;
        let entry = self.map_entry(types[0], types[1], n)?;
        match name {
            "mode" => self.map_mode_bit(carrier, idx::STRONG, n),
            "group_mask" => self.map_header_word(carrier, idx::GROUP_MASK, n),
            "set_strong" => {
                let mode_at = self.map_header_at(carrier, idx::MODE, n)?;
                let mode = self.read_bits(mode_at, Ty::Scalar(Scalar::U64), n);
                let bit = self.map_u64(idx::STRONG, n)?;
                let mode = self.map_binary(BinaryOp::BitOr, mode, bit, n);
                self.map_store(mode_at, mode, n);
                None
            }
            "group_match" | "group_empty" | "group_vacant" => {
                let wide = self.map_mode_bit(carrier, idx::WIDE, n)?;
                let stride = self.map_group_stride(wide, n)?;
                let group_off = self.map_group_offset(vals[1]?, stride, n);
                let groups = self.map_groups_carrier(carrier, n)?;
                let byte = Ty::Scalar(Scalar::U8);
                let tag = match name {
                    "group_match" => Some(self.map_cast(byte, vals[2]?, ConvertMode::Truncate, n)),
                    "group_empty" => Some(self.konst(byte, u64::from(idx::EMPTY), n)?),
                    _ => None,
                };
                self.map_control_mask(groups, group_off, tag, n)
            }
            "clear_index" => {
                let mask = self.map_header_word(carrier, idx::GROUP_MASK, n)?;
                let one = self.map_u64(1, n)?;
                let groups = self.map_binary(BinaryOp::Add, mask, one, n);
                let wide = self.map_mode_bit(carrier, idx::WIDE, n)?;
                let stride = self.map_group_stride(wide, n)?;
                let groups_view = self.map_groups_carrier(carrier, n)?;
                self.map_clear(carrier, groups_view, groups, stride, n)?;
                None
            }
            "bucket_entry" | "install" | "erase" => {
                let bucket = self.map_bucket(carrier, vals[1]?, n)?;
                let (groups, group_off, lane, _) = bucket;
                if name == "bucket_entry" {
                    return self.map_bucket_entry(carrier, bucket, None, n);
                }
                let byte = Ty::Scalar(Scalar::U8);
                let control_off = self.map_binary(BinaryOp::Add, group_off, lane, n);
                let control = self.map_group_at(carrier, groups, control_off, Scalar::U8, n)?;
                if name == "install" {
                    let p = vals[2]?;
                    let i = vals[3]?;
                    let shift = self.map_u64(u64::from(idx::TAG_SHIFT), n)?;
                    let tag = self.map_binary(BinaryOp::Shr, p, shift, n);
                    let tag = self.map_cast(byte, tag, ConvertMode::Truncate, n);
                    let _ = self.map_bucket_entry(carrier, bucket, Some(i), n);
                    self.map_store(control, tag, n);
                } else {
                    let empty = self.map_u64(u64::from(idx::EMPTY), n)?;
                    let deleted = self.map_u64(u64::from(idx::DELETED), n)?;
                    let zero = self.map_u64(0, n)?;
                    let tag = self.map_cast(byte, empty, ConvertMode::Truncate, n);
                    let mask = self.map_control_mask(groups, group_off, Some(tag), n)?;
                    let has_empty = self.map_compare(CompareOp::Ne, mask, zero, n);
                    let tag = self.map_pick_u64(has_empty, empty, deleted, n);
                    let tag = self.map_cast(byte, tag, ConvertMode::Truncate, n);
                    self.map_store(control, tag, n);
                }
                None
            }
            _ => unreachable!("Map index operation"),
        }
    }

    fn map_entry(&mut self, key: TyId, value: TyId, n: NodeId) -> Option<MapEntry> {
        if let Some(entry) = self.map_entries.get(&(key, value)) {
            return Some(*entry);
        }
        let ty = self
            .t
            .mk(TyKind::Tuple(vec![scalar(Scalar::U64), key, value]));
        let place = self.place_row(ty, "a map entry without a place is not built", n)?;
        let collection = self.prelude("Map", n)?;
        let collection = self.t.mk(TyKind::Adt(collection, vec![key, value]));
        let entry = MapEntry {
            ty,
            place,
            collection,
        };
        self.map_entries.insert((key, value), entry);
        Some(entry)
    }

    pub(super) fn map_live_entry(
        &mut self,
        header: ValueId,
        collection: TyId,
        index: ValueId,
        n: NodeId,
    ) -> Option<AddressId> {
        let entry = self.map_entry_at(header, collection, index, n)?;
        let u = Ty::Scalar(Scalar::U64);
        let at = self.map_meta_at(entry, n);
        let meta = self.read_bits(at, u, n);
        let zero = self.konst(u, 0, n)?;
        let live = self.map_compare(CompareOp::Ne, meta, zero, n);
        self.require_invariant(live, n);
        Some(entry)
    }

    pub(super) fn map_entry_at(
        &mut self,
        header: ValueId,
        collection: TyId,
        index: ValueId,
        n: NodeId,
    ) -> Option<AddressId> {
        let TyKind::Adt(_, args) = self.t.kind(collection) else {
            self.gap(n, "a map that is not a declared type is not built");
            return None;
        };
        let entry = self.map_entry(args[0], args[1], n)?;
        let slots = self.read_sequence_word(header, 8, Ty::Scalar(Scalar::U64), n);
        let in_slots = self.map_compare(CompareOp::Lt, index, slots, n);
        self.require_invariant(in_slots, n);
        let root = self.map_root(header, n)?;
        Some(self.address(
            AddressBase::Address(root),
            &[Step::Deref, Step::Field(0), Step::Index(index)],
            PlaceTy::Declared(entry.place),
            n,
        ))
    }

    fn map_len(&mut self, header: ValueId, _entry: MapEntry, n: NodeId) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let capacity = self.read_sequence_word(header, 16, u64t, n);
        let zero = self.konst(u64t, 0, n)?;
        let empty = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Compare {
                result: empty,
                op: CompareOp::Eq,
                left: capacity,
                right: zero,
            },
            n,
        );
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let done = self.new_block(&[u64t]);
        let ye = self.edge(yes, &[]);
        let ne = self.edge(no, &[]);
        self.end(
            Terminator::Branch {
                condition: empty,
                yes: ye,
                no: ne,
            },
            Some(n),
        );
        self.start(yes);
        self.jump(done, &[zero], n);
        self.start(no);
        let live = self.map_header_word(header, 0, n)?;
        self.jump(done, &[live], n);
        self.start(done);
        Some(self.block_params(done)[0])
    }
}
