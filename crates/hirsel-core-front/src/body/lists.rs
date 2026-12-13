mod allocation;
mod append;
mod element;
mod fill;
mod slice;
mod swaps;
mod within;
mod words;
pub(super) mod work_steps;
mod xxh3;
use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_ir::{ArithMode, ArithOp};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    Bounded,
    Reserve,
    Fill,
}

#[derive(Clone, Copy)]
pub(super) enum ListStorage {
    Empty,
    Stored,
    Dynamic(ValueId),
}

enum ListGrowth {
    Raise,
    ReturnCapacity(AddressId, TypeId, Option<ValueId>),
    Call { grow: usize, single: bool },
}

#[derive(Clone)]
pub(super) struct ListPlan {
    pub(super) edge: FieldTy,
    pub(super) charge: ValueId,
    pub(super) overflow: ValueId,
    pub(super) capacity: ValueId,
    pub(super) logical: ValueId,
    pub(super) stride: ValueId,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn list_storage(&mut self, item: TyId, n: NodeId) -> Option<ListStorage> {
        match self.rep(item) {
            Ok(Rep::None) => Some(ListStorage::Empty),
            Ok(Rep::Scalar(_)) => Some(ListStorage::Stored),
            Ok(Rep::Place(id)) if !self.e.generic_names.contains_key(&id) => {
                Some(if self.e.size(id) == 0 {
                    ListStorage::Empty
                } else {
                    ListStorage::Stored
                })
            }
            Ok(Rep::Place(_)) => {
                let stride = self.layout_size(item, false, n)?;
                let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
                Some(ListStorage::Dynamic(self.list_compare(
                    CompareOp::Eq,
                    stride,
                    zero,
                    n,
                )))
            }
            Err(what) => {
                self.gap(n, what);
                None
            }
        }
    }
    pub(super) fn list_storage_static(&mut self, item: TyId) -> Option<bool> {
        match self.rep(item) {
            Ok(Rep::None) => Some(false),
            Ok(Rep::Scalar(_)) => Some(true),
            Ok(Rep::Place(id)) if !self.e.generic_names.contains_key(&id) => {
                Some(self.e.size(id) != 0)
            }
            _ => None,
        }
    }
    fn list_choose(
        &mut self,
        on: ValueId,
        yes_value: ValueId,
        no_value: ValueId,
        n: NodeId,
    ) -> ValueId {
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let done = self.new_block(&[self.b.values[yes_value.index()]]);
        self.list_branch(on, yes, no, n);
        self.start(yes);
        self.jump(done, &[yes_value], n);
        self.start(no);
        self.jump(done, &[no_value], n);
        self.start(done);
        self.b.blocks[done.index()]
            .params
            .get(&self.b.pools.values)
            .unwrap()[0]
    }
    pub(super) fn list_new(&mut self, _item: TyId, result: TyId, n: NodeId) -> Option<ValueId> {
        self.empty_list(result, n)
    }
    pub(super) fn list_refused(
        &mut self,
        to: AddressId,
        cap_id: TypeId,
        charge: ValueId,
        available: ValueId,
        n: NodeId,
    ) {
        self.inst(
            Inst::SetCase {
                address: to,
                case: 1,
            },
            n,
        );
        let cap = self.address(
            AddressBase::Address(to),
            &[Step::CaseField { case: 1, field: 0 }],
            PlaceTy::Declared(cap_id),
            n,
        );
        for (i, value) in [charge, available].into_iter().enumerate() {
            let at = self.address(
                AddressBase::Address(cap),
                &[Step::Field(i as u32)],
                PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                n,
            );
            self.inst(Inst::Store { address: at, value }, n);
        }
    }
    fn list_count_overflow(&mut self, item: TyId, refused: BlockId, n: NodeId) -> Option<()> {
        let max = self.konst(Ty::Scalar(Scalar::U64), u64::MAX, n)?;
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let overflow = self.konst(Ty::Scalar(Scalar::Bool), 1, n)?;
        let plan = ListPlan {
            edge: FieldTy::Seq(Box::new(self.edge_field(item, n)?)),
            charge: max,
            overflow,
            capacity: zero,
            logical: zero,
            stride: zero,
        };
        let (_, available) = self.list_allocate(&plan, AllocPlace::Current, n);
        self.jump(refused, &[max, available], n);
        Some(())
    }

    pub(super) fn list_compare_bytes(
        &mut self,
        a: ValueId,
        b: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let id = match self.rep(result) {
            Ok(Rep::Place(id)) => id,
            Ok(_) => return None,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        let carrier = self.list_carrier(scalar(Scalar::U8), n)?;
        let mut args = Vec::with_capacity(4);
        for header in [a, b] {
            args.push(Arg::Value(self.carrier_word(
                header,
                carrier,
                SeqWord::Data,
                n,
            )));
            args.push(Arg::Value(self.carrier_word(
                header,
                carrier,
                SeqWord::Len,
                n,
            )));
        }
        let (Arg::Value(left), Arg::Value(right)) = (args[1], args[3]) else {
            unreachable!("the step operands contain two scalar lengths")
        };
        let (both, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, left, right, n);
        self.charge_work(table::COPY, both, n)?;
        let order = self.runtime_row(hirsel_core_ir::RtOp::CompareBytes, &args, n)?[0];
        let zero = self.konst(Ty::Scalar(Scalar::I8), 0, n)?;
        self.order_of(order, zero, id, result, n)
    }

    pub(super) fn order_of(
        &mut self,
        left: ValueId,
        right: ValueId,
        id: TypeId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let to = self.result_slot(PlaceTy::Declared(id), n);
        // Order is `Less | Equal | Greater`, cases 0, 1 and 2. Equal is written before the
        // branch, so the slot's first write dominates both overwrites and the read.
        self.inst(
            Inst::SetCase {
                address: to,
                case: 1,
            },
            n,
        );
        let (less, not_less) = (self.new_block(&[]), self.new_block(&[]));
        let greater = self.new_block(&[]);
        let done = self.new_block(&[]);
        let below = self.list_compare(CompareOp::Lt, left, right, n);
        self.list_branch(below, less, not_less, n);
        self.start(not_less);
        let above = self.list_compare(CompareOp::Gt, left, right, n);
        self.list_branch(above, greater, done, n);
        for (block, case) in [(less, 0), (greater, 2)] {
            self.start(block);
            self.inst(Inst::SetCase { address: to, case }, n);
            self.jump(done, &[], n);
        }
        self.start(done);
        let p = self.pointer(to, n);
        self.temp(result, Some(p));
        Some(p)
    }

    pub(super) fn inline_word(
        &mut self,
        array: TyId,
        data: Option<ValueId>,
        at: ValueId,
        result: TyId,
        big_endian: bool,
        n: NodeId,
    ) -> Option<ValueId> {
        let scalar = self.inline_word_range(array, at, result, n)?;
        Some(self.read_word(data?, at, scalar, big_endian, n))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn inline_set_word(
        &mut self,
        array: TyId,
        data: Option<ValueId>,
        at: ValueId,
        word: ValueId,
        input: TyId,
        big_endian: bool,
        n: NodeId,
    ) -> Option<()> {
        let scalar = self.inline_word_range(array, at, input, n)?;
        self.write_word(data?, at, word, scalar, big_endian, n);
        Some(())
    }

    fn write_word(
        &mut self,
        data: ValueId,
        at: ValueId,
        word: ValueId,
        scalar: Scalar,
        big_endian: bool,
        n: NodeId,
    ) {
        let ty = Ty::Scalar(scalar);
        let address = self.address(
            AddressBase::Value(data),
            &[Step::Byte(at)],
            PlaceTy::Value(ty),
            n,
        );
        let value = self.word_order(word, ty, big_endian, n);
        self.inst(Inst::Store { address, value }, n);
    }

    pub(super) fn list_set_word(
        &mut self,
        header: ValueId,
        at: ValueId,
        word: ValueId,
        input: TyId,
        big_endian: bool,
        n: NodeId,
    ) -> Option<()> {
        if !self.live() {
            return None;
        }
        let width = self.word_scalar(input, n)?;
        let carrier = self.list_carrier(scalar(Scalar::U8), n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        self.require_word_range(at, len, width, n)?;
        let ty = Ty::Scalar(width);
        let address = self.carrier_deref_byte(header, carrier, at, PlaceTy::Value(ty), n);
        let value = self.word_order(word, ty, big_endian, n);
        self.inst(Inst::Store { address, value }, n);
        Some(())
    }

    pub(super) fn list_put_word(
        &mut self,
        header: ValueId,
        word: ValueId,
        input: TyId,
        big_endian: bool,
        n: NodeId,
    ) -> Option<()> {
        let word_scalar = self.word_scalar(input, n)?;
        let ty = Ty::Scalar(word_scalar);
        let Some(carrier) = self.list_carrier(scalar(Scalar::U8), n) else {
            self.gap(n, "put_word without the Bytes carrier row is not built");
            return None;
        };
        let width = self.konst(Ty::Scalar(Scalar::U64), word_scalar.size(), n)?;
        self.list_reserve(scalar(Scalar::U8), header, width, Ask::Bounded, n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let (end, over) = self.list_arith(ArithOp::Add, ArithMode::Checked, len, width, n);
        let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, n)?;
        let within = self.list_compare(CompareOp::Le, end, cap, n);
        let ok = self.list_bool(BinaryOp::BitAnd, no_over, within, n);
        self.require_invariant(ok, n);
        let at = self.carrier_deref_byte(header, carrier, len, PlaceTy::Value(ty), n);
        let word = self.word_order(word, ty, big_endian, n);
        self.inst(
            Inst::Store {
                address: at,
                value: word,
            },
            n,
        );
        self.set_carrier_word(header, carrier, SeqWord::Len, end, n);
        Some(())
    }

    pub(super) fn list_arith(
        &mut self,
        op: ArithOp,
        mode: ArithMode,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> (ValueId, Option<ValueId>) {
        let result = self.value(Ty::Scalar(Scalar::U64));
        let flag = (mode == ArithMode::Checked).then(|| self.value(Ty::Scalar(Scalar::Bool)));
        self.inst(
            Inst::IntArith {
                result,
                flag,
                op,
                mode,
                left,
                right,
            },
            n,
        );
        (result, flag)
    }

    pub(super) fn list_with_capacity_at(
        &mut self,
        item: TyId,
        count: ValueId,
        result: TyId,
        place: AllocPlace,
        align: u64,
        n: NodeId,
    ) -> Option<ValueId> {
        let list_id = match self.rep(result) {
            Ok(Rep::Place(id)) => id,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
            _ => return None,
        };
        let to = self.result_slot(PlaceTy::Declared(list_id), n);
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let edge = FieldTy::Seq(Box::new(self.edge_field(item, n)?));
        let storage_ty = self.e.storage_ptr(edge);
        let null = self.konst(storage_ty, 0, n)?;
        let storage = self.list_storage(item, n)?;
        if matches!(storage, ListStorage::Empty) {
            self.inst(
                Inst::Carrier {
                    to,
                    kind: hirsel_core_ir::CarrierKind::Empty,
                },
                n,
            );
            let value = self.pointer(to, n);
            self.temp(result, Some(value));
            return Some(value);
        }
        let empty = self.list_compare(CompareOp::Eq, count, zero, n);
        let empty = if let ListStorage::Dynamic(on) = storage {
            self.list_bool(BinaryOp::BitOr, empty, on, n)
        } else {
            empty
        };
        let yes = self.new_block(&[]);
        let allocate = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.list_branch(empty, yes, allocate, n);
        self.start(yes);
        self.inst(
            Inst::Carrier {
                to,
                kind: hirsel_core_ir::CarrierKind::Empty,
            },
            n,
        );
        self.jump(done, &[], n);

        self.start(allocate);
        let plan = self.list_plan(item, count, None, n)?;
        let (block, available) = self.list_allocate_aligned(&plan, place, align, n);
        let admitted = self.list_compare(CompareOp::Ne, block, null, n);
        self.raise_unless(admitted, plan.charge, available, n);
        self.inst(
            Inst::Carrier {
                to,
                kind: hirsel_core_ir::CarrierKind::Block {
                    block,
                    len: zero,
                    capacity: count,
                },
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(done);
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }

    pub(super) fn list_bool(
        &mut self,
        op: BinaryOp,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::Bool));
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
    pub(super) fn list_compare(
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
    pub(super) fn list_branch(&mut self, condition: ValueId, yes: BlockId, no: BlockId, n: NodeId) {
        let yes = self.edge(yes, &[]);
        let no = self.edge(no, &[]);
        self.end(Terminator::Branch { condition, yes, no }, Some(n));
    }
    fn list_max(&mut self, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Binary {
                result,
                op: BinaryOp::Max,
                left,
                right,
                fail: None,
            },
            n,
        );
        result
    }
    pub(super) fn list_plan(
        &mut self,
        item: TyId,
        count: ValueId,
        extra: Option<ValueId>,
        n: NodeId,
    ) -> Option<ListPlan> {
        let logical = self.layout_size(item, true, n)?;
        self.list_plan_with_logical(item, logical, count, extra, n)
    }

    pub(super) fn list_plan_with_logical(
        &mut self,
        item: TyId,
        logical: ValueId,
        count: ValueId,
        extra: Option<ValueId>,
        n: NodeId,
    ) -> Option<ListPlan> {
        let stride = self.layout_size(item, false, n)?;
        let (raw_charge, mul_overflow) =
            self.list_arith(ArithOp::Mul, ArithMode::Checked, count, logical, n);
        let seven = self.konst(Ty::Scalar(Scalar::U64), 7, n)?;
        let (rounded, add_overflow) =
            self.list_arith(ArithOp::Add, ArithMode::Checked, raw_charge, seven, n);
        let mask = self.konst(Ty::Scalar(Scalar::U64), !7, n)?;
        let rounded_charge = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Binary {
                result: rounded_charge,
                op: BinaryOp::BitAnd,
                left: rounded,
                right: mask,
                fail: None,
            },
            n,
        );
        let overflow = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Binary {
                result: overflow,
                op: BinaryOp::BitOr,
                left: mul_overflow?,
                right: add_overflow?,
                fail: None,
            },
            n,
        );
        let overflow = match extra {
            Some(extra) => self.list_bool(BinaryOp::BitOr, overflow, extra, n),
            None => overflow,
        };
        let max = self.konst(Ty::Scalar(Scalar::U64), u64::MAX, n)?;
        let over = self.new_block(&[]);
        let fits = self.new_block(&[]);
        let charged = self.new_block(&[Ty::Scalar(Scalar::U64)]);
        let oe = self.edge(over, &[]);
        let fe = self.edge(fits, &[]);
        self.end(
            Terminator::Branch {
                condition: overflow,
                yes: oe,
                no: fe,
            },
            Some(n),
        );
        self.start(over);
        self.jump(charged, &[max], n);
        self.start(fits);
        self.jump(charged, &[rounded_charge], n);
        self.start(charged);
        let charge = self.b.blocks[charged.index()]
            .params
            .get(&self.b.pools.values)
            .unwrap()[0];
        let edge = FieldTy::Seq(Box::new(self.edge_field(item, n)?));
        Some(ListPlan {
            edge,
            charge,
            overflow,
            capacity: count,
            logical,
            stride,
        })
    }
    pub(super) fn list_reserve(
        &mut self,
        item: TyId,
        header: ValueId,
        additional: ValueId,
        ask: Ask,
        n: NodeId,
    ) -> Option<()> {
        self.list_room(item, header, additional, ask, ListGrowth::Raise, n)
    }

    pub(super) fn list_reserve_shared(
        &mut self,
        item: TyId,
        header: ValueId,
        additional: ValueId,
        ask: Ask,
        n: NodeId,
    ) -> Option<()> {
        let path = &self.p.fns[self.definition].path;
        let in_growth = path.is_core("list.grow") || path.is_core("list.grow_by");
        let growth = if in_growth || self.frame_list(header).is_some() {
            ListGrowth::Raise
        } else {
            let single = ask == Ask::Reserve && self.growth.recent_one == Some(additional);
            let helper = if single {
                crate::CoreHelper::ListGrow
            } else {
                crate::CoreHelper::ListGrowBy
            };
            self.p
                .core_helper(helper)
                .map_or(ListGrowth::Raise, |grow| ListGrowth::Call { grow, single })
        };
        self.list_room(item, header, additional, ask, growth, n)
    }

    pub(super) fn list_try_reserve(
        &mut self,
        item: TyId,
        header: ValueId,
        additional: ValueId,
        hint: Option<ValueId>,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = match self.rep(result) {
            Ok(Rep::Place(id)) => id,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
            _ => return None,
        };
        let cap_ty = self.prelude("Capacity", n)?;
        let cap_ty = self.t.mk(TyKind::Adt(cap_ty, vec![]));
        let cap_id = self.place_row(cap_ty, "a capacity without a place is not built", n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        self.list_room(
            item,
            header,
            additional,
            Ask::Reserve,
            ListGrowth::ReturnCapacity(to, cap_id, hint),
            n,
        )?;
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }

    fn list_room(
        &mut self,
        item: TyId,
        header: ValueId,
        additional: ValueId,
        ask: Ask,
        mode: ListGrowth,
        n: NodeId,
    ) -> Option<()> {
        let carrier = self.list_carrier(item, n)?;
        let unwrappable =
            ask == Ask::Bounded && matches!(self.list_storage_static(item), Some(true));
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let old_cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let (needed, len_over) =
            self.list_arith(ArithOp::Add, ArithMode::Checked, len, additional, n);
        let len_over = len_over?;
        let lacks_room = self.list_compare(CompareOp::Gt, needed, old_cap, n);
        let grow = if unwrappable {
            lacks_room
        } else {
            self.list_bool(BinaryOp::BitOr, lacks_room, len_over, n)
        };
        let growth = self.new_block(&[]);
        let success = self.new_block(&[]);
        let yes = self.edge(growth, &[]);
        self.b.edges[yes.index()].cold = ask != Ask::Fill;
        let no = self.edge(success, &[]);
        self.end(
            Terminator::Branch {
                condition: grow,
                yes,
                no,
            },
            Some(n),
        );
        self.start(growth);
        if let ListGrowth::Call { grow, single } = mode {
            let initial = if ask == Ask::Fill {
                let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
                let allocated = self.list_compare(CompareOp::Ne, old_cap, zero, n);
                let existing = self.new_block(&[]);
                let initial = self.new_block(&[]);
                self.list_branch(allocated, existing, initial, n);
                self.start(existing);
                Some(initial)
            } else {
                None
            };
            let args = [Some(header), Some(additional)];
            self.true_arm(true, |cx| {
                cx.emit_call(grow, &[item], &args[..if single { 1 } else { 2 }], UNIT, n)
            });
            self.jump(success, &[], n);
            let Some(initial) = initial else {
                self.start(success);
                return Some(());
            };
            self.start(initial);
        }
        let u64t = Ty::Scalar(Scalar::U64);
        let refused = self.new_block(&[u64t, u64t]);
        let storage = self.list_storage(item, n)?;
        match storage {
            ListStorage::Stored => {}
            ListStorage::Empty => self.list_count_overflow(item, refused, n)?,
            ListStorage::Dynamic(on) => {
                let zero_sized = self.new_block(&[]);
                let stored = self.new_block(&[]);
                self.list_branch(on, zero_sized, stored, n);
                self.start(zero_sized);
                self.list_count_overflow(item, refused, n)?;
                self.start(stored);
            }
        }
        if !matches!(storage, ListStorage::Empty) {
            let hint = match mode {
                ListGrowth::ReturnCapacity(_, _, hint) => hint,
                _ => None,
            };
            self.list_grow(
                item,
                header,
                carrier,
                [len, old_cap, needed],
                len_over,
                hint,
                [success, refused],
                n,
            )?;
        }
        self.start(refused);
        let [requested, available] = self.block_params(refused)[..] else {
            unreachable!("the refusal block takes the charge and the room")
        };
        let ListGrowth::ReturnCapacity(to, cap_id, _) = mode else {
            self.raise_capacity(requested, available, n);
            self.start(success);
            return Some(());
        };
        let done = self.new_block(&[]);
        self.list_refused(to, cap_id, requested, available, n);
        self.jump(done, &[], n);
        self.start(success);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(done);
        Some(())
    }

    #[allow(clippy::too_many_arguments)]
    fn list_grow(
        &mut self,
        item: TyId,
        header: ValueId,
        carrier: TypeId,
        [len, old_cap, needed]: [ValueId; 3],
        len_over: ValueId,
        hint: Option<ValueId>,
        [success, refused]: [BlockId; 2],
        n: NodeId,
    ) -> Option<()> {
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let two = self.konst(Ty::Scalar(Scalar::U64), 2, n)?;
        let four = self.konst(Ty::Scalar(Scalar::U64), 4, n)?;
        let (double, cap_over) = self.list_arith(ArithOp::Mul, ArithMode::Checked, old_cap, two, n);
        let count_over = self.list_bool(BinaryOp::BitOr, len_over, cap_over?, n);
        let new_cap = self.list_max(needed, four, n);
        let new_cap = self.list_max(new_cap, double, n);
        let plan = self.list_plan(item, new_cap, Some(count_over), n)?;
        let owned = self.list_compare(CompareOp::Ne, old_cap, zero, n);
        let current = self.new_block(&[]);
        let like = self.new_block(&[]);
        let storage_ty = self.e.storage_ptr(plan.edge.clone());
        let null = self.konst(storage_ty, 0, n)?;
        let (moved, _) = self.list_arith(ArithOp::Mul, ArithMode::Wrapping, len, plan.stride, n);
        match self.frame_list(header) {
            Some(f) => self.frame_growth(
                f,
                header,
                carrier,
                &plan,
                [new_cap, len, moved],
                owned,
                [like, current],
                success,
                refused,
                n,
            )?,
            None => self.list_branch(owned, like, current, n),
        }
        self.start(current);
        let mut initial = plan.clone();
        if let Some(hint) = hint {
            let limit = self.konst(Ty::Scalar(Scalar::U64), 64, n)?;
            let bounded = self.value(Ty::Scalar(Scalar::U64));
            self.inst(
                Inst::Binary {
                    result: bounded,
                    op: BinaryOp::Min,
                    left: hint,
                    right: limit,
                    fail: None,
                },
                n,
            );
            initial.capacity = self.list_max(initial.capacity, bounded, n);
        }
        let (block, available) = self.list_allocate(&initial, AllocPlace::Current, n);
        let ok = self.list_compare(CompareOp::Ne, block, null, n);
        let copy = self.new_block(&[]);
        let refused_here = self.new_block(&[]);
        self.list_branch(ok, copy, refused_here, n);
        self.start(refused_here);
        self.jump(refused, &[plan.charge, available], n);
        self.start(copy);
        let fits_new = self.list_compare(CompareOp::Le, len, new_cap, n);
        let fits_new = if hint.is_some() {
            let fits_alloc = self.list_compare(CompareOp::Le, new_cap, initial.capacity, n);
            self.list_bool(BinaryOp::BitAnd, fits_new, fits_alloc, n)
        } else {
            fits_new
        };
        self.require_invariant(fits_new, n);
        let new_c = self.new_slot(PlaceTy::Declared(carrier), n);
        self.inst(
            Inst::Carrier {
                to: new_c,
                kind: hirsel_core_ir::CarrierKind::Block {
                    block,
                    len,
                    capacity: new_cap,
                },
            },
            n,
        );
        let nonempty = self.list_compare(CompareOp::Ne, len, zero, n);
        let copy_data = self.new_block(&[]);
        let commit = self.new_block(&[]);
        self.list_branch(nonempty, copy_data, commit, n);
        self.start(copy_data);
        if let Some(elem_place) = self.rep_at(item, n)?.stored() {
            let from = self.carrier_deref_index(header, carrier, zero, elem_place, n);
            let to_data = self.address(
                AddressBase::Address(new_c),
                &[Step::Deref, Step::Index(zero)],
                elem_place,
                n,
            );
            self.inst(
                Inst::Copy {
                    to: to_data,
                    from,
                    len: hirsel_core_ir::CopyLen::Elements(len),
                    transfer: Transfer::Move,
                },
                n,
            );
        }
        self.jump(commit, &[], n);
        self.start(commit);
        if item == scalar(Scalar::U8) || self.e.generic_names.contains_key(&carrier) {
            let capacity = self.read_sequence_word(header, 16, Ty::Scalar(Scalar::U64), n);
            self.runtime_row(
                hirsel_core_ir::RtOp::ReleaseStaticBytes,
                &[Arg::Value(capacity)],
                n,
            )?;
        }
        let header_addr = self.seq_carrier_root(header, carrier, n);
        self.move_carrier(header_addr, new_c, n);
        self.jump(success, &[], n);
        self.start(like);
        let list = self.prelude("List", n)?;
        let list = self.t.mk(TyKind::Adt(list, vec![item]));
        let list_id = self.place_row(list, "a list without a place is not built", n)?;
        let carrier = self.address(
            AddressBase::Value(header),
            &[],
            PlaceTy::Declared(list_id),
            n,
        );
        let (charge, _) =
            self.list_arith(ArithOp::Mul, ArithMode::Wrapping, old_cap, plan.logical, n);
        let seven = self.konst(Ty::Scalar(Scalar::U64), 7, n)?;
        let (rounded, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, charge, seven, n);
        let mask = self.konst(Ty::Scalar(Scalar::U64), !7, n)?;
        let refund = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Binary {
                result: refund,
                op: BinaryOp::BitAnd,
                left: rounded,
                right: mask,
                fail: None,
            },
            n,
        );
        let storage_ty = self.e.storage_ptr(plan.edge.clone());
        let block = self.value(storage_ty);
        let available = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Grow {
                result: block,
                available,
                carrier,
                charge: plan.charge,
                overflow: Some(plan.overflow),
                align: 8,
                capacity: new_cap,
                moved,
                refund,
            },
            n,
        );
        let grown = self.list_compare(CompareOp::Ne, block, null, n);
        let refused_here = self.new_block(&[]);
        self.list_branch(grown, success, refused_here, n);
        self.start(refused_here);
        self.jump(refused, &[plan.charge, available], n);
        Some(())
    }

    pub(super) fn list_push_destination(
        &mut self,
        item: TyId,
        header: ValueId,
        n: NodeId,
    ) -> Option<(ValueId, AddressId, AddressId)> {
        let ty = self.nonempty_aggregate(item)?;
        let carrier = self.list_carrier(item, n)?;
        if self.closed_row(item, carrier).is_some() {
            return None;
        }
        let full = self.full_test(header, carrier, n);
        let (slot, local) = self.choose_spare_slot(ty, full, n, |cx| {
            let len = cx.carrier_word(header, carrier, SeqWord::Len, n);
            let cap = cx.carrier_word(header, carrier, SeqWord::Cap, n);
            let has_room = cx.list_compare(CompareOp::Lt, len, cap, n);
            cx.require_invariant(has_room, n);
            let element = cx.list_element(item, header, len, n)?;
            cx.pointer_address(element)
        })?;
        Some((full, slot, local))
    }

    pub(super) fn nonempty_aggregate(&mut self, item: TyId) -> Option<TypeId> {
        let Ok(Rep::Place(ty)) = self.rep(item) else {
            return None;
        };
        (self.live() && !self.e.generic_names.contains_key(&ty) && self.e.size(ty) != 0)
            .then_some(ty)
    }

    /// The place an element is evaluated into: a local place when `full`, else
    /// the spare slot. Returns that place and the local one. The local place is
    /// live on both arms: the store after `grow` reads it on the full arm alone,
    /// a correlation a path-blind check cannot see, so the slot it reads is live
    /// on every path that reaches the store and slot sharing may not reuse it.
    pub(super) fn choose_spare_slot(
        &mut self,
        ty: TypeId,
        full: ValueId,
        n: NodeId,
        spare_slot: impl FnOnce(&mut Self) -> Option<AddressId>,
    ) -> Option<(AddressId, AddressId)> {
        let local = self.new_block(&[]);
        let spare = self.new_block(&[]);
        let decl_ty = self.e.decl_ptr(ty);
        let chosen = self.new_block(&[decl_ty]);
        let place = PlaceTy::Declared(ty);
        let local_at = self.new_slot(place, n);
        self.list_branch(full, local, spare, n);
        self.start(local);
        let pointer = self.pointer(local_at, n);
        self.jump(chosen, &[pointer], n);
        self.start(spare);
        let at = spare_slot(self)?;
        let pointer = self.pointer(at, n);
        self.jump(chosen, &[pointer], n);
        self.start(chosen);
        let pointer = self.block_params(chosen)[0];
        Some((
            self.address(AddressBase::Value(pointer), &[], place, n),
            local_at,
        ))
    }

    pub(super) fn list_push(
        &mut self,
        item: TyId,
        header: ValueId,
        value: Option<ValueId>,
        n: NodeId,
        destination: Option<(ValueId, Option<AddressId>)>,
    ) -> Option<ValueId> {
        let Some(carrier) = self.list_carrier(item, n) else {
            self.gap(n, "a push onto a List without its carrier row is not built");
            return None;
        };
        let rep = self.rep_at(item, n)?;
        let Some(grow) = self.p.core_helper(crate::CoreHelper::ListGrow) else {
            self.gap(n, "push without core's list.grow is not built");
            return None;
        };
        let (full, local) =
            destination.unwrap_or_else(|| (self.full_test(header, carrier, n), None));
        let direct = local.is_some();
        let (grow_block, store) = (self.new_block(&[]), self.new_block(&[]));
        let publish = if direct { self.new_block(&[]) } else { store };
        let cold = self.is_full_test(Some(full));
        let yes = self.edge(grow_block, &[]);
        self.b.edges[yes.index()].cold = cold;
        let no = self.edge(publish, &[]);
        self.end(
            Terminator::Branch {
                condition: full,
                yes,
                no,
            },
            Some(n),
        );
        self.start(grow_block);
        // A frame list grows here: `grow`'s body would free its frame bytes. A
        // refusal raises with the element still the caller's, so cleanup drops it.
        if self.frame_list(header).is_some() {
            let one = self.konst(Ty::Scalar(Scalar::U64), 1, n)?;
            self.list_reserve(item, header, one, Ask::Bounded, n)?;
        } else {
            self.true_arm(cold, |cx| {
                cx.emit_call(grow, &[item], &[Some(header)], UNIT, n);
                Some(())
            })?;
        }
        self.jump(store, &[], n);
        self.start(store);
        let element = match local {
            Some(at) => Some(self.pointer(at, n)),
            None => value,
        };
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let has_room = self.list_compare(CompareOp::Lt, len, cap, n);
        self.require_invariant(has_room, n);
        if let Some(place) = rep.stored() {
            if let Some(from) = self.pushed_from(item, carrier, element, n) {
                let root = self.seq_carrier_root(header, carrier, n);
                if !direct {
                    self.consume(value, n);
                }
                self.inst(
                    Inst::SeqPush {
                        carrier: root,
                        from,
                    },
                    n,
                );
                if direct {
                    self.jump(publish, &[], n);
                    self.start(publish);
                    self.consume(value, n);
                }
                return None;
            }
            match self.list_storage(item, n)? {
                ListStorage::Empty => {
                    self.consume(value, n);
                }
                ListStorage::Stored => {
                    let at = self.carrier_deref_index(header, carrier, len, place, n);
                    self.install(at, rep, element, n);
                }
                ListStorage::Dynamic(on) => {
                    let zero_sized = self.new_block(&[]);
                    let stored = self.new_block(&[]);
                    let installed = self.new_block(&[]);
                    self.list_branch(on, zero_sized, stored, n);
                    self.start(zero_sized);
                    self.jump(installed, &[], n);
                    self.start(stored);
                    let at = self.carrier_deref_index(header, carrier, len, place, n);
                    self.install(at, rep, element, n);
                    self.jump(installed, &[], n);
                    self.start(installed);
                }
            }
        }
        let len = if direct {
            self.jump(publish, &[], n);
            self.start(publish);
            self.consume(value, n);
            let len = self.carrier_word(header, carrier, SeqWord::Len, n);
            let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
            let has_room = self.list_compare(CompareOp::Lt, len, cap, n);
            self.require_invariant(has_room, n);
            len
        } else {
            len
        };
        let one = self.konst(Ty::Scalar(Scalar::U64), 1, n)?;
        let (new_len, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, len, one, n);
        self.set_carrier_word(header, carrier, SeqWord::Len, new_len, n);
        None
    }

    pub(super) fn list_copy_from_slice(
        &mut self,
        item: TyId,
        dst: ValueId,
        at: ValueId,
        src: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let carrier = self.list_carrier(item, n)?;
        let len = self.carrier_word(dst, carrier, SeqWord::Len, n);
        let count = self.carrier_word(src, carrier, SeqWord::Len, n);
        self.require_copy_range(at, count, len, n);
        self.copy_plain_range(item, Some(carrier), dst, at, src, None, count, n)
    }

    pub(super) fn list_copy_within(
        &mut self,
        item: TyId,
        header: ValueId,
        src: ValueId,
        dst: ValueId,
        count: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let carrier = self.list_carrier(item, n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        self.require_copy_range(src, count, len, n);
        self.require_copy_range(dst, count, len, n);
        self.copy_plain_range(
            item,
            Some(carrier),
            header,
            dst,
            header,
            Some(src),
            count,
            n,
        )
    }

    pub(super) fn list_fill_slice(
        &mut self,
        item: TyId,
        header: ValueId,
        at: ValueId,
        count: ValueId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<()> {
        let carrier = self.list_carrier(item, n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let (end, over) = self.list_arith(ArithOp::Add, ArithMode::Checked, at, count, n);
        let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, n)?;
        let fits = self.list_compare(CompareOp::Le, end, len, n);
        let valid = self.list_bool(BinaryOp::BitAnd, no_over, fits, n);
        self.list_require_element(valid, n);
        let rep = match self.rep(item) {
            Ok(rep) => rep,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        let Some(place) = rep.stored() else {
            return Some(());
        };
        let u64_ = Ty::Scalar(Scalar::U64);
        let stride = self.layout_size(item, false, n)?;
        self.charge_elements(table::COPY, item, count, n)?;
        let zero = self.konst(u64_, 0, n)?;
        let one = self.konst(u64_, 1, n)?;
        let empty = self.list_compare(CompareOp::Eq, stride, zero, n);
        let setup = self.new_block(&[]);
        let test = self.new_block(&[u64_]);
        let store = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.list_branch(empty, done, setup, n);
        self.start(setup);
        self.jump(test, &[at], n);
        self.start(test);
        let index = self.block_params(test)[0];
        let more = self.list_compare(CompareOp::Lt, index, end, n);
        self.list_branch(more, store, done, n);
        self.start(store);
        let target = self.carrier_deref_index(header, carrier, index, place, n);
        self.install(target, rep, value, n);
        let (next, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, index, one, n);
        self.jump(test, &[next], n);
        self.start(done);
        Some(())
    }

    pub(super) fn inline_copy_from_slice(
        &mut self,
        array: TyId,
        dst: Option<ValueId>,
        at: ValueId,
        src: Option<ValueId>,
        count: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let TyKind::Array(item, len) = *self.t.kind(array) else {
            return None;
        };
        let bound = self.konst(Ty::Scalar(Scalar::U64), len, n)?;
        self.require_copy_range(at, count, bound, n);
        if len != 0 && self.list_storage_static(item) != Some(false) {
            self.copy_plain_range(item, None, dst?, at, src?, None, count, n)?;
        }
        Some(())
    }

    pub(super) fn inline_copy_within(
        &mut self,
        array: TyId,
        data: Option<ValueId>,
        src: ValueId,
        dst: ValueId,
        count: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let TyKind::Array(item, len) = *self.t.kind(array) else {
            return None;
        };
        let bound = self.konst(Ty::Scalar(Scalar::U64), len, n)?;
        self.require_copy_range(src, count, bound, n);
        self.require_copy_range(dst, count, bound, n);
        if len != 0 && self.list_storage_static(item) != Some(false) {
            let data = data?;
            self.copy_plain_range(item, None, data, dst, data, Some(src), count, n)?;
        }
        Some(())
    }

    pub(super) fn crc_update(
        &mut self,
        op: hirsel_core_ir::RtOp,
        width: Scalar,
        crc: ValueId,
        header: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64_ = Ty::Scalar(Scalar::U64);
        let len = self.read_sequence_word(header, 8, u64_, n);
        let work = match op {
            hirsel_core_ir::RtOp::Crc32 => table::CRC32,
            hirsel_core_ir::RtOp::Crc32c => table::CRC32C,
            _ => table::CRC64,
        };
        self.charge_work(work, len, n)?;
        let zero = self.konst(u64_, 0, n)?;
        let nonempty = self.list_compare(CompareOp::Ne, len, zero, n);
        let update = self.new_block(&[]);
        let done = self.new_block(&[Ty::Scalar(width)]);
        let (yes, no) = (self.edge(update, &[]), self.edge(done, &[crc]));
        self.end(
            Terminator::Branch {
                condition: nonempty,
                yes,
                no,
            },
            Some(n),
        );
        self.start(update);
        let byte_storage = self.e.byte_storage_ptr();
        let data = self.read_sequence_word(header, 0, byte_storage, n);
        let next =
            self.runtime_row(op, &[Arg::Value(crc), Arg::Value(data), Arg::Value(len)], n)?[0];
        self.jump(done, &[next], n);
        self.start(done);
        Some(self.block_params(done)[0])
    }

    pub(super) fn sha1_blocks(
        &mut self,
        state: ValueId,
        header: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = self.list_carrier(scalar(Scalar::U8), n)?;
        let byte_storage = self.e.byte_storage_ptr();
        let data = self.read_sequence_word(header, 0, byte_storage, n);
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        self.charge_work(table::SHA1, len, n)?;
        self.runtime_row(
            hirsel_core_ir::RtOp::Sha1Blocks,
            &[Arg::Value(state), Arg::Value(data), Arg::Value(len)],
            n,
        )?;
        None
    }

    pub(super) fn sha_blocks(
        &mut self,
        op: hirsel_core_ir::RtOp,
        state: ValueId,
        header: ValueId,
        at: ValueId,
        count: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64_ = Ty::Scalar(Scalar::U64);
        let carrier = self.list_carrier(scalar(Scalar::U8), n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let block_size = match op {
            hirsel_core_ir::RtOp::Sha1Compress | hirsel_core_ir::RtOp::Sha256Blocks => 64,
            hirsel_core_ir::RtOp::Sha512Blocks => 128,
            _ => unreachable!("hash blocks dispatch only SHA compression"),
        };
        let block = self.konst(u64_, block_size, n)?;
        let (bytes, overflow) = self.list_arith(ArithOp::Mul, ArithMode::Checked, count, block, n);
        let no_overflow = self.emit_unary(UnaryOp::Not, BOOL, overflow, n)?;
        let within = self.list_compare(CompareOp::Le, at, len, n);
        let (room, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, len, at, n);
        let fits = self.list_compare(CompareOp::Le, bytes, room, n);
        let valid = self.list_bool(BinaryOp::BitAnd, within, fits, n);
        let valid = self.list_bool(BinaryOp::BitAnd, no_overflow, valid, n);
        self.list_require_element(valid, n);
        let work = match op {
            hirsel_core_ir::RtOp::Sha1Compress => table::SHA1,
            hirsel_core_ir::RtOp::Sha256Blocks => table::SHA256,
            _ => table::SHA512,
        };
        self.charge_work(work, bytes, n)?;
        let zero = self.konst(u64_, 0, n)?;
        let compressing = self.list_compare(CompareOp::Ne, count, zero, n);
        let compress = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.list_branch(compressing, compress, done, n);
        self.start(compress);
        let in_len = self.list_compare(CompareOp::Lt, at, len, n);
        self.require_invariant(in_len, n);
        let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
        let from = self.carrier_deref_byte(header, carrier, at, byte, n);
        let from = self.pointer(from, n);
        self.runtime_row(
            op,
            &[Arg::Value(state), Arg::Value(from), Arg::Value(count)],
            n,
        )?;
        self.jump(done, &[], n);
        self.start(done);
        None
    }

    pub(super) fn sha_block(
        &mut self,
        op: hirsel_core_ir::RtOp,
        state: ValueId,
        data: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let one = self.konst(Ty::Scalar(Scalar::U64), 1, n)?;
        self.runtime_row(
            op,
            &[Arg::Value(state), Arg::Value(data), Arg::Value(one)],
            n,
        )?;
        None
    }

    fn require_copy_range(&mut self, at: ValueId, count: ValueId, len: ValueId, n: NodeId) {
        let within = self.list_compare(CompareOp::Le, at, len, n);
        let (room, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, len, at, n);
        let fits = self.list_compare(CompareOp::Le, count, room, n);
        let valid = self.list_bool(BinaryOp::BitAnd, within, fits, n);
        self.list_require_element(valid, n);
    }

    #[allow(clippy::too_many_arguments)]
    fn copy_plain_range(
        &mut self,
        item: TyId,
        carrier: Option<TypeId>,
        dst: ValueId,
        at: ValueId,
        src: ValueId,
        within: Option<ValueId>,
        count: ValueId,
        n: NodeId,
    ) -> Option<()> {
        self.charge_elements(table::COPY, item, count, n)?;
        let Some(elem_place) = self.rep_at(item, n)?.stored() else {
            return Some(());
        };
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let copying = self.list_compare(CompareOp::Ne, count, zero, n);
        let copy = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.list_branch(copying, copy, done, n);
        self.start(copy);
        let (to, from) = match carrier {
            Some(c) => (
                self.carrier_deref_index(dst, c, at, elem_place, n),
                self.carrier_deref_index(src, c, within.unwrap_or(zero), elem_place, n),
            ),
            None => (
                self.address(AddressBase::Value(dst), &[Step::Index(at)], elem_place, n),
                self.address(
                    AddressBase::Value(src),
                    &[Step::Index(within.unwrap_or(zero))],
                    elem_place,
                    n,
                ),
            ),
        };
        if within.is_some() {
            self.inst(
                Inst::Move {
                    to,
                    from,
                    len: hirsel_core_ir::CopyLen::Elements(count),
                },
                n,
            );
        } else {
            self.inst(
                Inst::Copy {
                    to,
                    from,
                    len: hirsel_core_ir::CopyLen::Elements(count),
                    transfer: Transfer::Plain,
                },
                n,
            );
        }
        self.jump(done, &[], n);
        self.start(done);
        Some(())
    }

    pub(super) fn list_pop(
        &mut self,
        item: TyId,
        header: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = self.list_carrier(item, n)?;
        let id = match self.rep(result) {
            Ok(Rep::Place(id)) => id,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
            _ => return None,
        };
        let rep = match self.rep(item) {
            Ok(rep) => rep,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        let out = self.new_slot(PlaceTy::Declared(id), n);
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let present = self.list_compare(CompareOp::Ne, len, zero, n);
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.list_branch(present, yes, no, n);
        self.start(no);
        self.inst(
            Inst::SetCase {
                address: out,
                case: 0,
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(yes);
        let one = self.konst(Ty::Scalar(Scalar::U64), 1, n)?;
        let (last, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, len, one, n);
        self.inst(
            Inst::SetCase {
                address: out,
                case: 1,
            },
            n,
        );
        let closed = rep.stored().and(self.closed_row(item, carrier));
        if let (Some(place), Some(_)) = (rep.stored(), closed) {
            let to = self.address(
                AddressBase::Address(out),
                &[Step::CaseField { case: 1, field: 0 }],
                place,
                n,
            );
            let root = self.seq_carrier_root(header, carrier, n);
            self.inst(Inst::SeqPop { carrier: root, to }, n);
        } else if let Some(place) = rep.stored() {
            let element = self.list_element(item, header, last, n)?;
            let value = match rep {
                Rep::Scalar(ty) => {
                    let at = self.address(AddressBase::Value(element), &[], place, n);
                    self.read_bits(at, ty, n)
                }
                _ => element,
            };
            let to = self.address(
                AddressBase::Address(out),
                &[Step::CaseField { case: 1, field: 0 }],
                place,
                n,
            );
            self.install(to, rep, Some(value), n);
        }
        if closed.is_none() {
            self.set_carrier_word(header, carrier, SeqWord::Len, last, n);
        }
        self.jump(done, &[], n);
        self.start(done);
        let value = self.pointer(out, n);
        self.temp(result, Some(value));
        Some(value)
    }

    pub(super) fn list_clear(&mut self, item: TyId, header: ValueId, n: NodeId) {
        let Some(carrier) = self.list_carrier(item, n) else {
            return;
        };
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n).unwrap();
        self.cut_list(item, header, carrier, zero, n);
    }

    fn cut_list(&mut self, item: TyId, header: ValueId, carrier: TypeId, to: ValueId, n: NodeId) {
        match self.closed_row(item, carrier) {
            Some(row) => {
                let root = self.seq_carrier_root(header, carrier, n);
                self.emit_truncate(root, to, row, n);
            }
            None => self.set_carrier_word(header, carrier, SeqWord::Len, to, n),
        }
    }

    pub(super) fn closed_row(&mut self, item: TyId, carrier: TypeId) -> Option<TypeId> {
        let row = self.drop_id(item)?;
        let edge = hirsel_core_ir::carrier_edge(&self.e.module.types, PlaceTy::Declared(carrier))?;
        matches!(edge, hirsel_core_layout::FieldTy::Seq(_)).then_some(row)
    }

    pub(super) fn seq_push_value(
        &mut self,
        item: TyId,
        header: ValueId,
        carrier: TypeId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> bool {
        let Some(from) = self.pushed_from(item, carrier, value, n) else {
            return false;
        };
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let has_room = self.list_compare(CompareOp::Lt, len, cap, n);
        self.require_invariant(has_room, n);
        let root = self.seq_carrier_root(header, carrier, n);
        self.consume(value, n);
        self.inst(
            Inst::SeqPush {
                carrier: root,
                from,
            },
            n,
        );
        true
    }

    fn pushed_from(
        &mut self,
        item: TyId,
        carrier: TypeId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<AddressId> {
        let row = self.closed_row(item, carrier)?;
        let value = value?;
        let place = match self.e.pointee_of(self.b.values[value.index()]) {
            Some(Pointee::Place(p)) => *p,
            _ => PlaceTy::Declared(row),
        };
        (place == PlaceTy::Declared(row))
            .then(|| self.address(AddressBase::Value(value), &[], place, n))
    }

    pub(super) fn reverse_owned(
        &mut self,
        header: ValueId,
        carrier: TypeId,
        row: TypeId,
        n: NodeId,
    ) -> Option<()> {
        let word = Ty::Scalar(Scalar::U64);
        let zero = self.konst(word, 0, n)?;
        let one = self.konst(word, 1, n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let head = self.new_block(&[word, word]);
        let body = self.new_block(&[]);
        let out = self.new_block(&[]);
        self.jump(head, &[zero, len], n);
        self.start(head);
        let [lo, hi] = self.block_params(head)[..] else {
            unreachable!("the reversal head takes two indices")
        };
        let (last, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, hi, one, n);
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let before = self.list_compare(CompareOp::Lt, lo, last, n);
        let within = self.list_compare(CompareOp::Lt, last, len, n);
        let more = self.list_bool(BinaryOp::BitAnd, before, within, n);
        self.list_branch(more, body, out, n);
        self.start(body);
        let place = PlaceTy::Declared(row);
        let a = self.carrier_deref_index(header, carrier, lo, place, n);
        let b = self.carrier_deref_index(header, carrier, last, place, n);
        self.inst(Inst::Exchange { a, b }, n);
        let (next, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, lo, one, n);
        self.jump(head, &[next, last], n);
        self.start(out);
        Some(())
    }

    pub(super) fn list_truncate(&mut self, item: TyId, header: ValueId, keep: ValueId, n: NodeId) {
        let Some(carrier) = self.list_carrier(item, n) else {
            return;
        };
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let shorter = self.list_compare(CompareOp::Lt, keep, len, n);
        let cut = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.list_branch(shorter, cut, done, n);
        self.start(cut);
        self.cut_list(item, header, carrier, keep, n);
        self.jump(done, &[], n);
        self.start(done);
    }

    pub(super) fn list_replacement(
        &mut self,
        item: TyId,
        header: ValueId,
        index: ValueId,
        n: NodeId,
    ) -> Option<patterns::SlotReplacement> {
        let ty = self.nonempty_aggregate(item)?;
        let carrier = self.list_carrier(item, n)?;
        if self.closed_row(item, carrier).is_some() {
            return None;
        }
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let present = self.list_compare(CompareOp::Lt, index, len, n);
        let place = PlaceTy::Declared(ty);
        let saved = self.new_slot(place, n);
        let valid = self.new_block(&[]);
        let invalid = self.new_block(&[]);
        let decl_ty = self.e.decl_ptr(ty);
        let chosen = self.new_block(&[decl_ty]);
        self.list_branch(present, valid, invalid, n);
        self.start(valid);
        let pointer = self.list_element(item, header, index, n)?;
        self.copy_to(saved, pointer, ty, n);
        self.jump(chosen, &[pointer], n);
        self.start(invalid);
        let local = self.new_slot(place, n);
        let pointer = self.pointer(local, n);
        self.jump(chosen, &[pointer], n);
        self.start(chosen);
        let pointer = self.block_params(chosen)[0];
        let replacement = patterns::SlotReplacement {
            slot: self.address(AddressBase::Value(pointer), &[], place, n),
            previous: self.pointer(saved, n),
            present,
            ty,
        };
        self.restore_on_exit(replacement);
        Some(replacement)
    }

    pub(super) fn finish_list_replacement(
        &mut self,
        item: TyId,
        replacement: patterns::SlotReplacement,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        self.commit_restored_slot();
        if !self.live() {
            return None;
        }
        self.list_require_element(replacement.present, n);
        self.install(replacement.slot, Rep::Place(replacement.ty), value, n);
        let old = match self.expression_destination(n) {
            Some(to) if self.b.addresses[to.index()].ty == PlaceTy::Declared(replacement.ty) => {
                self.copy_to(to, replacement.previous, replacement.ty, n);
                self.pointer(to, n)
            }
            _ => replacement.previous,
        };
        self.temp(item, Some(old));
        Some(old)
    }

    pub(super) fn list_set(
        &mut self,
        item: TyId,
        header: ValueId,
        index: ValueId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = self.list_carrier(item, n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let in_bounds = self.list_compare(CompareOp::Lt, index, len, n);
        self.list_require_element(in_bounds, n);
        if let Some(row) = self.closed_row(item, carrier)
            && let Some(value) = value
            && self.live()
        {
            let saved = self.new_slot(PlaceTy::Declared(row), n);
            self.copy_to(saved, value, row, n);
            let element =
                self.carrier_deref_index(header, carrier, index, PlaceTy::Declared(row), n);
            self.promote_replaced(item, element, n);
            self.inst(
                Inst::Exchange {
                    a: element,
                    b: saved,
                },
                n,
            );
            let old = self.pointer(saved, n);
            self.temp(item, Some(old));
            return Some(old);
        }
        let pointer = self.list_element(item, header, index, n)?;
        self.replace_value(item, Some(pointer), value, n)
    }

    fn list_require_element(&mut self, in_bounds: ValueId, n: NodeId) {
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let ye = self.edge(yes, &[]);
        let ne = self.edge(no, &[]);
        self.end(
            Terminator::Branch {
                condition: in_bounds,
                yes: ye,
                no: ne,
            },
            Some(n),
        );
        self.start(no);
        let cleanup = self.fail_to(n);
        self.end(
            Terminator::Raise {
                cause: hirsel_core_ir::RaiseCause::Bounds,
                cleanup,
            },
            Some(n),
        );
        self.start(yes);
    }

    pub(super) fn list_get(
        &mut self,
        item: TyId,
        header: ValueId,
        index: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = self.list_carrier(item, n)?;
        let id = match self.rep(result) {
            Ok(Rep::Place(id)) => id,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
            _ => return None,
        };
        let out = self.new_slot(PlaceTy::Declared(id), n);
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let present = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Compare {
                result: present,
                op: CompareOp::Lt,
                left: index,
                right: len,
            },
            n,
        );
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let join = self.new_block(&[]);
        let ye = self.edge(yes, &[]);
        let ne = self.edge(no, &[]);
        self.end(
            Terminator::Branch {
                condition: present,
                yes: ye,
                no: ne,
            },
            Some(n),
        );
        self.start(no);
        self.inst(
            Inst::SetCase {
                address: out,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(yes);
        let pointer = self.list_element(item, header, index, n)?;
        self.inst(
            Inst::SetCase {
                address: out,
                case: 1,
            },
            n,
        );
        if let Some(place) = self.rep_at(item, n)?.stored() {
            let at = self.address(
                AddressBase::Address(out),
                &[Step::CaseField { case: 1, field: 0 }],
                place,
                n,
            );
            self.install_view(at, item, pointer, n)?;
        }
        self.jump(join, &[], n);
        self.start(join);
        let value = self.pointer(out, n);
        self.temp(result, Some(value));
        Some(value)
    }
}
