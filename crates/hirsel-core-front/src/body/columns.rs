//! `Columns[T]` (MEM-24): a List's rows and charge, stored by column. The carrier
//! is three raw words, data/len/capacity. Column k of a block of capacity `cap`
//! starts at the sum, over the columns before it, of `cap × stride` rounded up to
//! 8 (`hirsel_core_layout::column_strides`); the block is charged as a List of the
//! row, `cap × logical(T)` rounded up to 8. Plain rows copy per column; owning
//! rows move through the closed length instructions (`seq.push`, `seq.pop`,
//! `seq.truncate`) and per-column `exchange`.
use super::*;
use hirsel_core_ir::{ArithMode, ArithOp};

/// A row type's columns: each column's type and place.
#[derive(Clone)]
pub(super) struct Cols {
    item: TyId,
    edge: FieldTy,
    split: bool,
    pub(super) tys: Vec<TyId>,
    places: Vec<PlaceTy>,
    /// The row's place, when it is held in one.
    row: Option<TypeId>,
    scalar: Option<Ty>,
}

/// Where growth sends a refusal.
#[derive(Clone, Copy)]
enum Refusal {
    Raise,
    Return(AddressId, TypeId),
}

const U64: Ty = Ty::Scalar(Scalar::U64);

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn columns_value(
        &mut self,
        name: &str,
        item: TyId,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        let cols = self.columns_of(item, n)?;
        let header = |i: usize| vals.get(i).copied().flatten();
        Some(match name {
            "new" => self.empty_list(result, n),
            "with_capacity" => self.columns_fresh(&cols, vals[0]?, result, n),
            "len" => Some(self.read_sequence_word(header(0)?, 8, U64, n)),
            "capacity" => Some(self.read_sequence_word(header(0)?, 16, U64, n)),
            "reserve" => {
                self.columns_room(&cols, header(0)?, vals[1]?, Refusal::Raise, n)?;
                None
            }
            "try_reserve" => self.columns_try_reserve(&cols, header(0)?, vals[1]?, result, n),
            "push" => {
                let c = header(0)?;
                let one = self.konst(U64, 1, n)?;
                self.columns_room(&cols, c, one, Refusal::Raise, n)?;
                if let Some(row) = self.drop_id(cols.item) {
                    let len = self.read_sequence_word(c, 8, U64, n);
                    let cap = self.read_sequence_word(c, 16, U64, n);
                    let room = self.list_compare(CompareOp::Lt, len, cap, n);
                    self.require_invariant(room, n);
                    let (carrier, _) = self.columns_root(c, n)?;
                    let from =
                        self.address(AddressBase::Value(vals[1]?), &[], PlaceTy::Declared(row), n);
                    self.consume(vals[1], n);
                    self.inst(Inst::SeqPush { carrier, from }, n);
                } else {
                    let len = self.read_sequence_word(c, 8, U64, n);
                    let cap = self.read_sequence_word(c, 16, U64, n);
                    let (next, over) =
                        self.list_arith(ArithOp::Add, ArithMode::Checked, len, one, n);
                    let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, n)?;
                    let fits = self.list_compare(CompareOp::Le, next, cap, n);
                    let ok = self.list_bool(BinaryOp::BitAnd, no_over, fits, n);
                    self.require_invariant(ok, n);
                    self.columns_store(&cols, c, len, vals[1], n)?;
                    self.consume(vals[1], n);
                    self.sequence_word(c, 8, U64, next, n);
                }
                None
            }
            "pop" => self.columns_pop(&cols, header(0)?, result, n),
            "get" => self.columns_get(&cols, header(0)?, vals[1]?, result, n),
            "swap_remove" | "set" => {
                let c = header(0)?;
                let index = vals[1]?;
                let len = self.read_sequence_word(c, 8, U64, n);
                let present = self.list_compare(CompareOp::Lt, index, len, n);
                self.columns_bounds(present, n);
                if name == "swap_remove"
                    && let Some(row) = self.drop_id(cols.item)
                {
                    let one = self.konst(U64, 1, n)?;
                    let (last, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, len, one, n);
                    let differ = self.list_compare(CompareOp::Lt, index, last, n);
                    let (swap, pop) = (self.new_block(&[]), self.new_block(&[]));
                    self.list_branch(differ, swap, pop, n);
                    self.start(swap);
                    let a = self.row_elements(&cols, c, index, n)?;
                    let b = self.row_elements(&cols, c, last, n)?;
                    for k in 0..cols.tys.len() {
                        self.inst(Inst::Exchange { a: a[k], b: b[k] }, n);
                    }
                    self.jump(pop, &[], n);
                    self.start(pop);
                    let to = self.new_slot(PlaceTy::Declared(row), n);
                    let (carrier, _) = self.columns_root(c, n)?;
                    self.inst(Inst::SeqPop { carrier, to }, n);
                    let old = self.pointer(to, n);
                    self.temp(item, Some(old));
                    Some(old)
                } else {
                    let old = self.columns_load_value(&cols, c, index, n)?;
                    if name == "set" {
                        self.columns_store(&cols, c, index, vals[2], n)?;
                        self.consume(vals[2], n);
                    } else {
                        let one = self.konst(U64, 1, n)?;
                        let (last, _) =
                            self.list_arith(ArithOp::Sub, ArithMode::Wrapping, len, one, n);
                        self.columns_move(&cols, c, last, index, n)?;
                        self.sequence_word(c, 8, U64, last, n);
                    }
                    self.temp(item, Some(old));
                    Some(old)
                }
            }
            "fill" => {
                self.columns_fill(&cols, header(0)?, vals[1]?, vals[2], n)?;
                None
            }
            "clear" => {
                let c = header(0)?;
                let zero = self.konst(U64, 0, n)?;
                if let Some(row) = self.drop_id(cols.item) {
                    let (carrier, _) = self.columns_root(c, n)?;
                    self.emit_truncate(carrier, zero, row, n);
                } else {
                    self.sequence_word(c, 8, U64, zero, n);
                }
                None
            }
            "truncate" => {
                let c = header(0)?;
                let keep = vals[1]?;
                let len = self.read_sequence_word(c, 8, U64, n);
                let shorter = self.list_compare(CompareOp::Lt, keep, len, n);
                let (cut, done) = (self.new_block(&[]), self.new_block(&[]));
                self.list_branch(shorter, cut, done, n);
                self.start(cut);
                if let Some(row) = self.drop_id(cols.item) {
                    let (carrier, _) = self.columns_root(c, n)?;
                    self.emit_truncate(carrier, keep, row, n);
                } else {
                    self.sequence_word(c, 8, U64, keep, n);
                }
                self.jump(done, &[], n);
                self.start(done);
                None
            }
            _ => return None,
        })
    }

    pub(super) fn columns_root(&mut self, c: ValueId, n: NodeId) -> Option<(AddressId, PlaceTy)> {
        let Some(Pointee::Place(c_place)) = self.e.pointee_of(self.b.values[c.index()]).cloned()
        else {
            return None;
        };
        Some((
            self.address(AddressBase::Value(c), &[], c_place, n),
            c_place,
        ))
    }

    /// The columns of row type `item`: one per field of a record row, else one.
    pub(super) fn columns_of(&mut self, item: TyId, n: NodeId) -> Option<Cols> {
        let rep = self.rep_at(item, n)?;
        let (row, scalar) = match rep {
            // A generic row splits as its instances do only when its declaration is
            // a record with fields: a bare parameter's instance may split or not.
            Rep::Place(id) if self.e.generic_names.contains_key(&id) => {
                if !self.record_row(item) {
                    self.gap(n, "a Columns of a type parameter's rows is not built");
                    return None;
                }
                (Some(id), None)
            }
            Rep::Place(id) if self.e.size(id) != 0 => (Some(id), None),
            Rep::Scalar(t) => (None, Some(t)),
            _ => {
                self.gap(n, "a Columns of zero-sized rows is not built");
                return None;
            }
        };
        let edge = self.edge_field(item, n)?;
        let fields = match &edge {
            FieldTy::Inline(t) => match &self.e.module.types[t.index()].body {
                hirsel_core_layout::Body::Record(fs) => fs.len(),
                _ => 0,
            },
            _ => 0,
        };
        let split = fields > 0;
        let tys = if split {
            (0..fields as u32)
                .map(|i| self.field_ty(item, i))
                .collect::<Option<Vec<_>>>()?
        } else {
            vec![item]
        };
        let mut places = Vec::new();
        for &ty in &tys {
            places.push(self.place_ty(ty, n)?);
        }
        Some(Cols {
            item,
            edge: FieldTy::Columns(Box::new(edge)),
            split,
            tys,
            places,
            row,
            scalar,
        })
    }

    /// Whether `ty` is an instance of a record declaration with fields.
    fn record_row(&mut self, ty: TyId) -> bool {
        match self.t.kind(self.bare(ty)).clone() {
            TyKind::Adt(d, _) => {
                matches!(&self.p.decls[d.index()].body, DeclBody::Record(fs) if !fs.is_empty())
            }
            _ => false,
        }
    }

    /// Every column element of row `index` of carrier `c`.
    pub(super) fn row_elements(
        &mut self,
        cols: &Cols,
        c: ValueId,
        index: ValueId,
        n: NodeId,
    ) -> Option<Vec<AddressId>> {
        let Some(Pointee::Place(c_place)) = self.e.pointee_of(self.b.values[c.index()]).cloned()
        else {
            return None;
        };
        let root = self.address(AddressBase::Value(c), &[], c_place, n);
        Some(
            (0..cols.tys.len())
                .map(|k| {
                    self.address(
                        AddressBase::Address(root),
                        &[Step::Deref, Step::Field(k as u32), Step::Index(index)],
                        cols.places[k],
                        n,
                    )
                })
                .collect(),
        )
    }

    /// Field `k` of the row held at `row`, or the whole row when it is not split.
    fn row_part(&mut self, cols: &Cols, row: ValueId, k: usize, n: NodeId) -> AddressId {
        let id = cols.row.expect("a split row is held in a place");
        let whole = self.address(AddressBase::Value(row), &[], PlaceTy::Declared(id), n);
        if !cols.split {
            return whole;
        }
        self.address(
            AddressBase::Address(whole),
            &[Step::Field(k as u32)],
            cols.places[k],
            n,
        )
    }

    /// Copy the row `value` into row `index`; the caller consumes `value`.
    fn columns_store(
        &mut self,
        cols: &Cols,
        c: ValueId,
        index: ValueId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<()> {
        let value = value?;
        let to = self.row_elements(cols, c, index, n)?;
        if cols.scalar.is_some() {
            self.inst(
                Inst::Store {
                    address: to[0],
                    value,
                },
                n,
            );
            return Some(());
        }
        for (k, &to) in to.iter().enumerate() {
            let from = self.row_part(cols, value, k, n);
            self.inst(
                Inst::Copy {
                    to,
                    from,
                    len: hirsel_core_ir::CopyLen::Whole,
                    transfer: Transfer::Move,
                },
                n,
            );
        }
        Some(())
    }

    /// Copy row `index` into the row place `to`.
    fn columns_load(
        &mut self,
        cols: &Cols,
        c: ValueId,
        index: ValueId,
        to: AddressId,
        n: NodeId,
    ) -> Option<()> {
        let from = self.row_elements(cols, c, index, n)?;
        if let Some(t) = cols.scalar {
            let value = self.read_bits(from[0], t, n);
            self.inst(Inst::Store { address: to, value }, n);
            return Some(());
        }
        let row = self.pointer(to, n);
        for (k, &from) in from.iter().enumerate() {
            let to = self.row_part(cols, row, k, n);
            self.inst(
                Inst::Copy {
                    to,
                    from,
                    len: hirsel_core_ir::CopyLen::Whole,
                    transfer: Transfer::Move,
                },
                n,
            );
        }
        Some(())
    }

    /// Row `index` as a value: a scalar, or a pointer to a fresh row place.
    fn columns_load_value(
        &mut self,
        cols: &Cols,
        c: ValueId,
        index: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        if let Some(t) = cols.scalar {
            let from = self.row_elements(cols, c, index, n)?;
            return Some(self.read_bits(from[0], t, n));
        }
        let id = cols.row?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        self.columns_load(cols, c, index, to, n)?;
        Some(self.pointer(to, n))
    }

    /// Copy row `from` over row `to` (both in bounds).
    fn columns_move(
        &mut self,
        cols: &Cols,
        c: ValueId,
        from: ValueId,
        to: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let source = self.row_elements(cols, c, from, n)?;
        let target = self.row_elements(cols, c, to, n)?;
        let differ = self.list_compare(CompareOp::Ne, from, to, n);
        let (copy, done) = (self.new_block(&[]), self.new_block(&[]));
        self.list_branch(differ, copy, done, n);
        self.start(copy);
        for k in 0..cols.tys.len() {
            self.inst(
                Inst::Copy {
                    to: target[k],
                    from: source[k],
                    len: hirsel_core_ir::CopyLen::Whole,
                    transfer: Transfer::Move,
                },
                n,
            );
        }
        self.jump(done, &[], n);
        self.start(done);
        Some(())
    }

    fn columns_bounds(&mut self, present: ValueId, n: NodeId) {
        let (yes, no) = (self.new_block(&[]), self.new_block(&[]));
        self.list_branch(present, yes, no, n);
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

    fn columns_header(&mut self, to: AddressId, data: ValueId, cap: ValueId, n: NodeId) {
        let zero = self.konst(U64, 0, n).unwrap();
        self.inst(
            Inst::Carrier {
                to,
                kind: hirsel_core_ir::CarrierKind::Block {
                    block: data,
                    len: zero,
                    capacity: cap,
                },
            },
            n,
        );
    }

    /// The charge of `count` rows, as a List of the row's (MEM-24), and whether
    /// it overflows.
    fn columns_charge(
        &mut self,
        cols: &Cols,
        count: ValueId,
        extra: Option<ValueId>,
        n: NodeId,
    ) -> Option<super::lists::ListPlan> {
        let mut plan = self.list_plan(cols.item, count, extra, n)?;
        plan.edge = FieldTy::Columns(Box::new(self.edge_field(cols.item, n)?));
        Some(plan)
    }

    /// `columns.with_capacity`: a carrier with room for `count`
    /// rows, allocated in the current limit; a refusal raises `Capacity`.
    fn columns_fresh(
        &mut self,
        cols: &Cols,
        count: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.place_row(result, "a Columns without a place is not built", n)?;
        let to = self.result_slot(PlaceTy::Declared(id), n);
        let zero = self.konst(U64, 0, n)?;
        let storage_ty = self.e.storage_ptr(cols.edge.clone());
        let null = self.konst(storage_ty, 0, n)?;
        let empty = self.list_compare(CompareOp::Eq, count, zero, n);
        let (none, some, done) = (
            self.new_block(&[]),
            self.new_block(&[]),
            self.new_block(&[]),
        );
        self.list_branch(empty, none, some, n);
        self.start(none);
        self.inst(
            Inst::Carrier {
                to,
                kind: hirsel_core_ir::CarrierKind::Empty,
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(some);
        let plan = self.columns_charge(cols, count, None, n)?;
        let (block, available) = self.list_allocate(&plan, AllocPlace::Current, n);
        let admitted = self.list_compare(CompareOp::Ne, block, null, n);
        self.raise_unless(admitted, plan.charge, available, n);
        self.columns_header(to, block, count, n);
        self.jump(done, &[], n);
        self.start(done);
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }

    /// Room for `additional` more rows. Growth admits the new block once, at
    /// `max(needed, 4, 2 × capacity)` rows, copies each column and refunds the
    /// old block; a refusal leaves len, capacity and the charge unchanged
    /// (MEM-21, MEM-26).
    fn columns_room(
        &mut self,
        cols: &Cols,
        c: ValueId,
        additional: ValueId,
        refusal: Refusal,
        n: NodeId,
    ) -> Option<()> {
        let len = self.read_sequence_word(c, 8, U64, n);
        let old_cap = self.read_sequence_word(c, 16, U64, n);
        let (needed, len_over) =
            self.list_arith(ArithOp::Add, ArithMode::Checked, len, additional, n);
        let len_over = len_over?;
        let lacks = self.list_compare(CompareOp::Gt, needed, old_cap, n);
        let grow = self.list_bool(BinaryOp::BitOr, lacks, len_over, n);
        let (growth, success) = (self.new_block(&[]), self.new_block(&[]));
        let yes = self.edge(growth, &[]);
        self.b.edges[yes.index()].cold = true;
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
        let two = self.konst(U64, 2, n)?;
        let four = self.konst(U64, 4, n)?;
        let (double, cap_over) = self.list_arith(ArithOp::Mul, ArithMode::Checked, old_cap, two, n);
        let over = self.list_bool(BinaryOp::BitOr, len_over, cap_over?, n);
        let new_cap = self.list_max_u64(needed, four, n);
        let new_cap = self.list_max_u64(new_cap, double, n);
        let plan = self.columns_charge(cols, new_cap, Some(over), n)?;
        let zero = self.konst(U64, 0, n)?;
        let storage_ty = self.e.storage_ptr(cols.edge.clone());
        let null = self.konst(storage_ty, 0, n)?;
        let old_data = self.read_sequence_word(c, 0, storage_ty, n);
        let owned = self.list_compare(CompareOp::Ne, old_cap, zero, n);
        let (like, current) = (self.new_block(&[]), self.new_block(&[]));
        let allocated = self.new_block(&[storage_ty, U64]);
        self.list_branch(owned, like, current, n);
        self.start(like);
        let (block, available) = self.list_allocate(&plan, AllocPlace::Like(old_data), n);
        self.jump(allocated, &[block, available], n);
        self.start(current);
        let (block, available) = self.list_allocate(&plan, AllocPlace::Current, n);
        self.jump(allocated, &[block, available], n);
        self.start(allocated);
        let [block, available] = self.block_params(allocated)[..] else {
            unreachable!("an allocation joins its block and room")
        };
        let ok = self.list_compare(CompareOp::Ne, block, null, n);
        let (install, refused) = (self.new_block(&[]), self.new_block(&[]));
        self.list_branch(ok, install, refused, n);
        self.start(install);
        let (c_addr, c_place) = self.columns_root(c, n)?;
        if let Some(row) = self.drop_id(cols.item) {
            self.columns_grow_owned(cols, c, c_addr, c_place, row, block, new_cap, zero, n)?;
        } else {
            let fits_new = self.list_compare(CompareOp::Le, len, new_cap, n);
            self.require_invariant(fits_new, n);
            // The new block is installed once, into a carrier of its own; the columns
            // move into it, and then it moves whole into the header.
            let new_c = self.new_slot(c_place, n);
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
            let (copy, copied) = (self.new_block(&[]), self.new_block(&[]));
            self.list_branch(nonempty, copy, copied, n);
            self.start(copy);
            for k in 0..cols.tys.len() {
                let from = self.address(
                    AddressBase::Address(c_addr),
                    &[Step::Deref, Step::Field(k as u32), Step::Index(zero)],
                    cols.places[k],
                    n,
                );
                let to = self.address(
                    AddressBase::Address(new_c),
                    &[Step::Deref, Step::Field(k as u32), Step::Index(zero)],
                    cols.places[k],
                    n,
                );
                self.inst(
                    Inst::Copy {
                        to,
                        from,
                        len: hirsel_core_ir::CopyLen::Elements(len),
                        transfer: Transfer::Move,
                    },
                    n,
                );
            }
            self.jump(copied, &[], n);
            self.start(copied);
            // The carrier gives up its old block before the new one moves in.
            let old_data = self.take_sequence_data(c, storage_ty, n);
            let (free, freed) = (self.new_block(&[]), self.new_block(&[]));
            self.list_branch(owned, free, freed, n);
            self.start(free);
            let (raw, _) =
                self.list_arith(ArithOp::Mul, ArithMode::Wrapping, old_cap, plan.logical, n);
            let charge = self.round8(raw, n)?;
            self.inst(
                Inst::Free {
                    block: old_data,
                    charge,
                },
                n,
            );
            self.jump(freed, &[], n);
            self.start(freed);
            self.move_carrier(c_addr, new_c, n);
        }
        if let Refusal::Return(to, _) = refusal {
            self.inst(
                Inst::SetCase {
                    address: to,
                    case: 0,
                },
                n,
            );
        }
        self.jump(success, &[], n);
        self.start(refused);
        match refusal {
            Refusal::Raise => self.raise_capacity(plan.charge, available, n),
            Refusal::Return(to, cap_id) => {
                self.list_refused(to, cap_id, plan.charge, available, n);
                self.jump(success, &[], n);
            }
        }
        self.start(success);
        Some(())
    }

    fn list_max_u64(&mut self, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
        self.word_op(BinaryOp::Max, left, right, n)
    }

    fn columns_try_reserve(
        &mut self,
        cols: &Cols,
        c: ValueId,
        additional: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.place_row(result, "a result without a place is not built", n)?;
        let cap_ty = self.prelude("Capacity", n)?;
        let cap_ty = self.t.mk(TyKind::Adt(cap_ty, vec![]));
        let cap_id = self.place_row(cap_ty, "a capacity without a place is not built", n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        // Room already there is Ok too: the success edge sets the case.
        let len = self.read_sequence_word(c, 8, U64, n);
        let cap = self.read_sequence_word(c, 16, U64, n);
        let (needed, over) = self.list_arith(ArithOp::Add, ArithMode::Checked, len, additional, n);
        let fits = self.list_compare(CompareOp::Le, needed, cap, n);
        let yes = self.konst(Ty::Scalar(Scalar::Bool), 1, n)?;
        let no_over = self.list_bool(BinaryOp::BitXor, over?, yes, n);
        let fits = self.list_bool(BinaryOp::BitAnd, fits, no_over, n);
        let (ok, grow, done) = (
            self.new_block(&[]),
            self.new_block(&[]),
            self.new_block(&[]),
        );
        self.list_branch(fits, ok, grow, n);
        self.start(ok);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(grow);
        self.columns_room(cols, c, additional, Refusal::Return(to, cap_id), n)?;
        self.jump(done, &[], n);
        self.start(done);
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }

    fn columns_pop(&mut self, cols: &Cols, c: ValueId, result: TyId, n: NodeId) -> Option<ValueId> {
        let id = self.place_row(result, "an option without a place is not built", n)?;
        let out = self.new_slot(PlaceTy::Declared(id), n);
        let len = self.read_sequence_word(c, 8, U64, n);
        let zero = self.konst(U64, 0, n)?;
        let present = self.list_compare(CompareOp::Ne, len, zero, n);
        if self.drop_id(cols.item).is_some() {
            let (yes, no, done) = (
                self.new_block(&[]),
                self.new_block(&[]),
                self.new_block(&[]),
            );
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
            self.inst(
                Inst::SetCase {
                    address: out,
                    case: 1,
                },
                n,
            );
            let place = self.place_ty(cols.item, n)?;
            let to = self.address(
                AddressBase::Address(out),
                &[Step::CaseField { case: 1, field: 0 }],
                place,
                n,
            );
            let (carrier, _) = self.columns_root(c, n)?;
            self.inst(Inst::SeqPop { carrier, to }, n);
            self.jump(done, &[], n);
            self.start(done);
        } else {
            self.columns_option(cols, c, out, present, true, n, |cx| {
                let one = cx.konst(U64, 1, n)?;
                let (last, _) = cx.list_arith(ArithOp::Sub, ArithMode::Wrapping, len, one, n);
                Some(last)
            })?;
        }
        let value = self.pointer(out, n);
        self.temp(result, Some(value));
        Some(value)
    }

    fn columns_get(
        &mut self,
        cols: &Cols,
        c: ValueId,
        index: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.place_row(result, "an option without a place is not built", n)?;
        let out = self.result_slot(PlaceTy::Declared(id), n);
        let len = self.read_sequence_word(c, 8, U64, n);
        let present = self.list_compare(CompareOp::Lt, index, len, n);
        self.columns_option(cols, c, out, present, false, n, |_| Some(index))?;
        let value = self.pointer(out, n);
        self.temp(result, Some(value));
        Some(value)
    }

    /// `None`, or `Some` of the row `row` picks, into the option place `out`.
    #[allow(clippy::too_many_arguments)]
    fn columns_option(
        &mut self,
        cols: &Cols,
        c: ValueId,
        out: AddressId,
        present: ValueId,
        pop: bool,
        n: NodeId,
        row: impl FnOnce(&mut Self) -> Option<ValueId>,
    ) -> Option<()> {
        let (yes, no, done) = (
            self.new_block(&[]),
            self.new_block(&[]),
            self.new_block(&[]),
        );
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
        let index = row(self)?;
        self.inst(
            Inst::SetCase {
                address: out,
                case: 1,
            },
            n,
        );
        let place = self.place_ty(cols.item, n)?;
        let to = self.address(
            AddressBase::Address(out),
            &[Step::CaseField { case: 1, field: 0 }],
            place,
            n,
        );
        self.columns_load(cols, c, index, to, n)?;
        if pop {
            self.sequence_word(c, 8, U64, index, n);
        }
        self.jump(done, &[], n);
        self.start(done);
        Some(())
    }

    /// `columns.fill`: `count` copies of `value` appended.
    fn columns_fill(
        &mut self,
        cols: &Cols,
        c: ValueId,
        count: ValueId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<()> {
        self.columns_room(cols, c, count, Refusal::Raise, n)?;
        // One unit per element and one per logical byte, so a zero-sized row
        // still pays for its stores' loop (MEM-30, "Work steps").
        let size = self.layout_size(cols.item, true, n)?;
        let one = self.konst(U64, 1, n)?;
        let (per, _) = self.list_arith(ArithOp::Add, ArithMode::Saturating, size, one, n);
        let (units, _) = self.list_arith(ArithOp::Mul, ArithMode::Saturating, count, per, n);
        self.charge_work(hirsel_core_ids::work_steps::table::COLUMNS_FILL, units, n)?;
        let len = self.read_sequence_word(c, 8, U64, n);
        let cap = self.read_sequence_word(c, 16, U64, n);
        let (end, over) = self.list_arith(ArithOp::Add, ArithMode::Checked, len, count, n);
        let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, n)?;
        let fits = self.list_compare(CompareOp::Le, end, cap, n);
        let ok = self.list_bool(BinaryOp::BitAnd, no_over, fits, n);
        self.require_invariant(ok, n);
        let head = self.new_block(&[U64]);
        let (body, done) = (self.new_block(&[]), self.new_block(&[]));
        self.jump(head, &[len], n);
        self.start(head);
        let i = self.block_params(head)[0];
        let more = self.list_compare(CompareOp::Lt, i, end, n);
        self.list_branch(more, body, done, n);
        self.start(body);
        self.columns_store(cols, c, i, value, n)?;
        let one = self.konst(U64, 1, n)?;
        let (next, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, i, one, n);
        self.jump(head, &[next], n);
        self.start(done);
        self.sequence_word(c, 8, U64, end, n);
        Some(())
    }

    /// Column `k` of the Columns at `header` as a `List[F]` carrier in a fresh
    /// place: a lent view of the column (capacity = len), never owned or freed.
    pub(super) fn column_list(
        &mut self,
        _item: TyId,
        k: u32,
        header: ValueId,
        list: TyId,
        n: NodeId,
    ) -> Option<AddressId> {
        let carrier = self.seq_carrier(list, n)?;
        let header_ty = self.b.values[header.index()];
        let Some(Pointee::Place(from_place)) = self.e.pointee_of(header_ty).cloned() else {
            return None;
        };
        let from = self.address(AddressBase::Value(header), &[], from_place, n);
        let to = self.new_slot(PlaceTy::Declared(carrier), n);
        self.inst(
            Inst::Carrier {
                to,
                kind: hirsel_core_ir::CarrierKind::Column { from, field: k },
            },
            n,
        );
        Some(to)
    }

    /// Step `at` from a `Columns[T]` to its column `name`, a `List` of that field of
    /// `T` (MEM-24); None when `inner` is not a Columns.
    pub(super) fn column_field(
        &mut self,
        at: &mut At,
        inner: TyId,
        view: bool,
        name: &str,
        n: NodeId,
    ) -> Option<Result<(), ()>> {
        let TyKind::Adt(d, args) = self.t.kind(inner).clone() else {
            return None;
        };
        if self.p.decls[d.index()].role != Some(Role::Columns) {
            return None;
        }
        let TyKind::Adt(row, row_args) = self.t.kind(args[0]).clone() else {
            self.refuse(
                "LANG-9",
                n,
                format!("a Columns of this row has no column `{name}`"),
            );
            return Some(Err(()));
        };
        let decl = &self.p.decls[row.index()];
        if !self.p.fields_visible(self.at, decl) {
            self.refuse("PROG-2", n, decl.representation_refusal());
            return Some(Err(()));
        }
        let DeclBody::Record(fs) = &decl.body else {
            self.refuse(
                "LANG-9",
                n,
                format!("a Columns of this row has no column `{name}`"),
            );
            return Some(Err(()));
        };
        let Some(i) = fs.iter().position(|f| f.name == name) else {
            self.refuse("LANG-9", n, format!("this row has no field `{name}`"));
            return Some(Err(()));
        };
        let ft = subst(&mut self.t, fs[i].ty, &row_args);
        let list = self.list_ty(ft, n)?;
        self.steps.push(PStep::Column(i as u32));
        at.place.len += 1;
        at.shared |= view;
        at.ty = if view {
            self.t.mk(TyKind::View(list))
        } else {
            list
        };
        Some(Ok(()))
    }

    /// Column `k` of the Columns type `ty`: its field name and its `List` type.
    pub(super) fn column_shown(&mut self, ty: TyId, k: u32) -> (String, TyId) {
        let TyKind::Adt(_, args) = self.t.kind(self.bare(ty)).clone() else {
            unreachable!("a column step follows a Columns")
        };
        let TyKind::Adt(row, row_args) = self.t.kind(args[0]).clone() else {
            unreachable!("a column's row is a record")
        };
        let DeclBody::Record(fs) = &self.p.decls[row.index()].body else {
            unreachable!("a column's row is a record")
        };
        let name = fs[k as usize].name.clone();
        let ft = subst(&mut self.t, fs[k as usize].ty, &row_args);
        let list_decl = self
            .p
            .core_decl("List")
            .expect("a column step was typed with the prelude");
        let list = self.t.mk(TyKind::Adt(list_decl, vec![ft]));
        (name.to_string(), list)
    }

    /// Whether place `at` ends at a whole column.
    pub(super) fn ends_in_column(&self, at: At) -> bool {
        at.place.len > 0
            && matches!(
                self.steps[(at.place.start + at.place.len - 1) as usize],
                PStep::Column(_)
            )
    }
}
