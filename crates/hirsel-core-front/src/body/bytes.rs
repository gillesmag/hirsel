use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_syntax::quoted_bytes;

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn byte_literal_ty(&mut self) -> Option<TyId> {
        let list = self.p.core_decl("List")?;
        Some(self.t.mk(TyKind::Adt(list, vec![scalar(Scalar::U8)])))
    }

    pub(super) fn byte_argument_literal(&self, mut n: NodeId) -> bool {
        while matches!(self.kind(n), NodeKind::Group | NodeKind::Ascription) {
            n = self.kids(n)[0];
        }
        self.kind(n) == NodeKind::Literal && self.token_kind(n) == Some(TokenKind::Bytes)
    }

    pub(super) fn byte_string(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        let (Some(bytes), Some(list)) = (
            quoted_bytes(self.token_text(n), true),
            self.byte_literal_ty(),
        ) else {
            return self.gap_ty(n, "byte string literal form is not built");
        };
        let frozen = want
            .filter(|w| w.payload == 0)
            .and_then(|w| match self.t.kind(w.ty) {
                TyKind::Adt(d, _) if self.p.decls[d.index()].role == Some(Role::FrozenBytes) => {
                    Some(w.ty)
                }
                _ => None,
            });
        let ty = frozen.unwrap_or(list);
        let borrowed = frozen.is_none() && want.is_some_and(|w| w.borrow_bytes && w.ty == ty);
        let frozen = frozen.is_some();
        let list_id = match self.rep(ty) {
            Ok(Rep::Place(a)) => a,
            Err(what) => return self.gap_ty(n, what),
            _ => return (ty, None),
        };
        if !self.live() {
            return (ty, None);
        }
        let to = self.new_slot(PlaceTy::Declared(list_id), n);
        let u64t = Ty::Scalar(Scalar::U64);
        let storage_ty = self.e.byte_storage_ptr();
        let len = bytes.len() as u64;
        let Some(length) = self.konst(u64t, len, n) else {
            return (ty, None);
        };
        if bytes.is_empty() {
            if frozen {
                let Some(null_storage) = self.konst(storage_ty, 0, n) else {
                    return (ty, None);
                };
                let Some(zero) = self.konst(u64t, 0, n) else {
                    return (ty, None);
                };
                for (k, (value, word_ty)) in
                    [(null_storage, storage_ty), (zero, u64t), (zero, u64t)]
                        .into_iter()
                        .enumerate()
                {
                    let Some(at) = self.byte_word(AddressBase::Address(to), k as u64, word_ty, n)
                    else {
                        return (ty, None);
                    };
                    self.inst(Inst::Store { address: at, value }, n);
                }
            } else {
                self.inst(
                    Inst::Carrier {
                        to,
                        kind: hirsel_core_ir::CarrierKind::Empty,
                    },
                    n,
                );
            }
        } else if frozen {
            let data_id = self.e.static_bytes(&bytes);
            let Some(bytes_row) = self.runtime_type(list, n) else {
                return (ty, None);
            };
            let tmp = self.new_slot(PlaceTy::Declared(bytes_row), n);
            self.inst(
                Inst::Carrier {
                    to: tmp,
                    kind: hirsel_core_ir::CarrierKind::Static { data: data_id, len },
                },
                n,
            );
            if self.static_frozen(tmp, to, n).is_none() {
                return (ty, None);
            }
        } else {
            let Some(charge) = self.konst(u64t, len.next_multiple_of(8), n) else {
                return (ty, None);
            };
            let block_ty = if borrowed {
                self.e.token_ptr(IrTokenKind::NoStorage)
            } else {
                storage_ty
            };
            let block = self.value(block_ty);
            let Some(null_block) = self.konst(block_ty, 0, n) else {
                return (ty, None);
            };
            let Some(size) = (if borrowed {
                self.konst(u64t, 0, n)
            } else {
                Some(charge)
            }) else {
                return (ty, None);
            };
            let available = self.value(u64t);
            self.inst(
                Inst::Alloc {
                    result: block,
                    available,
                    region_entry: None,
                    kind: AllocKind::own(FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8)))),
                    place: if borrowed {
                        AllocPlace::ConstantCharge
                    } else {
                        AllocPlace::Current
                    },
                    charge,
                    overflow: None,
                    size: AllocSize::Capacity(size),
                    align: 8,
                },
                n,
            );
            let admitted = self.value(Ty::Scalar(Scalar::Bool));
            self.inst(
                Inst::Compare {
                    result: admitted,
                    op: CompareOp::Ne,
                    left: block,
                    right: null_block,
                },
                n,
            );
            self.raise_unless(admitted, charge, available, n);
            let data_id = self.e.static_bytes(&bytes);
            if borrowed {
                self.owners.push(cleanup::Owner::Free {
                    block: cleanup::FreeBlock::Value(block),
                    charge,
                    constant_only: Some(available),
                });
                self.changed();
                let Some(zero) = self.konst(u64t, 0, n) else {
                    return (ty, None);
                };
                let tmp = self.new_slot(PlaceTy::Declared(list_id), n);
                self.inst(
                    Inst::Carrier {
                        to: tmp,
                        kind: hirsel_core_ir::CarrierKind::Static {
                            data: data_id,
                            len: bytes.len() as u64,
                        },
                    },
                    n,
                );
                self.inst(
                    Inst::Carrier {
                        to,
                        kind: hirsel_core_ir::CarrierKind::Slice {
                            from: tmp,
                            lo: zero,
                            hi: length,
                        },
                    },
                    n,
                );
            } else {
                self.inst(
                    Inst::Carrier {
                        to,
                        kind: hirsel_core_ir::CarrierKind::Block {
                            block,
                            len: length,
                            capacity: length,
                        },
                    },
                    n,
                );
                let source_ty = self.e.static_ptr(data_id);
                let source = self.value(source_ty);
                self.inst(
                    Inst::ReadStatic {
                        result: source,
                        data: data_id,
                    },
                    n,
                );
                let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
                let Some(zero) = self.konst(u64t, 0, n) else {
                    return (ty, None);
                };
                let from = self.address(AddressBase::Value(source), &[Step::Byte(zero)], byte, n);
                let dst = self.address(
                    AddressBase::Address(to),
                    &[Step::Deref, Step::Byte(zero)],
                    byte,
                    n,
                );
                self.inst(
                    Inst::Copy {
                        to: dst,
                        from,
                        len: hirsel_core_ir::CopyLen::Bytes(length),
                        transfer: Transfer::Plain,
                    },
                    n,
                );
            }
        }
        let v = self.pointer(to, n);
        if !borrowed {
            self.temp(ty, Some(v));
        }
        (ty, Some(v))
    }

    pub(super) fn refund_literal_charge(
        &mut self,
        block: ValueId,
        charge: ValueId,
        available: ValueId,
        n: NodeId,
    ) {
        let Some(charged) = self.runtime_compare(Ty::Scalar(Scalar::U64), available, 0, n) else {
            return;
        };
        let (refund, next) = (self.new_block(&[]), self.new_block(&[]));
        self.runtime_branch(charged, refund, next, n);
        self.start(refund);
        self.inst(Inst::Free { block, charge }, n);
        self.jump(next, &[], n);
        self.start(next);
    }

    pub(super) fn byte_word(
        &mut self,
        base: AddressBase,
        index: u64,
        ty: Ty,
        n: NodeId,
    ) -> Option<AddressId> {
        self.word_at(base, &[], index * 8, ty, n)
    }

    pub(super) fn computed_bytes(
        &mut self,
        static_id: hirsel_core_ir::StaticId,
        ty: TyId,
        frozen: bool,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.runtime_type(ty, n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        if !frozen {
            self.inst(
                Inst::Carrier {
                    to,
                    kind: hirsel_core_ir::CarrierKind::StaticComputed { data: static_id },
                },
                n,
            );
            return Some(self.pointer(to, n));
        }
        let bytes_ty = self.byte_literal_ty()?;
        let bytes_row = self.runtime_type(bytes_ty, n)?;
        let tmp = self.new_slot(PlaceTy::Declared(bytes_row), n);
        self.inst(
            Inst::Carrier {
                to: tmp,
                kind: hirsel_core_ir::CarrierKind::StaticComputed { data: static_id },
            },
            n,
        );
        self.static_frozen(tmp, to, n)?;
        Some(self.pointer(to, n))
    }

    pub(super) fn freeze_bytes(
        &mut self,
        from: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.runtime_type(result, n)?;
        let to = self.result_slot(PlaceTy::Declared(id), n);
        let u = Ty::Scalar(Scalar::U64);
        let storage_ty = self.e.byte_storage_ptr();
        for (index, ty) in [(0, storage_ty), (1, u), (2, u)] {
            let from = self.byte_word(AddressBase::Value(from), index, ty, n)?;
            let at = self.byte_word(AddressBase::Address(to), index, ty, n)?;
            let mut value = self.read_bits(from, ty, n);
            if index == 1 {
                let len = value;
                value = self.value(u);
                self.inst(
                    Inst::IntArith {
                        result: value,
                        flag: None,
                        op: ArithOp::Add,
                        mode: ArithMode::Wrapping,
                        left: len,
                        right: len,
                    },
                    n,
                );
            }
            self.inst(Inst::Store { address: at, value }, n);
        }
        self.consume(Some(from), n);
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }

    pub(super) fn view_frozen_bytes(
        &mut self,
        from: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.place_row(result, "a frozen byte view needs its byte carrier", n)?;
        let to = self.result_slot(PlaceTy::Declared(id), n);
        let Some(Pointee::Place(from_place)) =
            self.e.pointee_of(self.b.values[from.index()]).cloned()
        else {
            return None;
        };
        let from_addr = self.address(AddressBase::Value(from), &[], from_place, n);
        self.inst(
            Inst::Carrier {
                to,
                kind: hirsel_core_ir::CarrierKind::FrozenView { from: from_addr },
            },
            n,
        );
        Some(self.pointer(to, n))
    }

    pub(super) fn base64_tail_lanes(
        &mut self,
        header: ValueId,
        at: ValueId,
        vector: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let bytes = match self.b.values[vector.index()] {
            Ty::Vector(shape) if shape.lane() == Scalar::U8 => shape.size(),
            _ => {
                self.gap(n, "base64_tail_lanes needs a u8 vector");
                return None;
            }
        };
        let item = scalar(Scalar::U8);
        let carrier = self.list_carrier(item, n)?;
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let count = self.konst(Ty::Scalar(Scalar::U64), bytes, n)?;
        let (end, over) = self.list_arith(ArithOp::Add, ArithMode::Checked, at, count, n);
        let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, n)?;
        let fits = self.list_compare(CompareOp::Le, end, cap, n);
        let ok = self.list_bool(BinaryOp::BitAnd, no_over, fits, n);
        self.require_invariant(ok, n);
        let to = self.carrier_deref_byte(
            header,
            carrier,
            at,
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        self.inst(Inst::PutLanes { to, vector, count }, n);
        Some(())
    }

    pub(super) fn base64_tail_quad(
        &mut self,
        header: ValueId,
        at: ValueId,
        bytes: [ValueId; 4],
        n: NodeId,
    ) -> Option<()> {
        let item = scalar(Scalar::U8);
        let carrier = self.list_carrier(item, n)?;
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
        let mut offset = at;
        for (index, value) in bytes.into_iter().enumerate() {
            if index != 0 {
                let one = self.konst(Ty::Scalar(Scalar::U64), 1, n)?;
                offset = self
                    .list_arith(ArithOp::Add, ArithMode::Wrapping, offset, one, n)
                    .0;
            }
            let in_cap = self.list_compare(CompareOp::Lt, offset, cap, n);
            self.require_invariant(in_cap, n);
            let to = self.carrier_deref_byte(header, carrier, offset, byte, n);
            self.inst(Inst::Store { address: to, value }, n);
        }
        Some(())
    }

    pub(super) fn base64_tail_publish(
        &mut self,
        header: ValueId,
        len: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let item = scalar(Scalar::U8);
        let carrier = self.list_carrier(item, n)?;
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let fits = self.list_compare(CompareOp::Le, len, cap, n);
        self.require_invariant(fits, n);
        self.set_carrier_word(header, carrier, SeqWord::Len, len, n);
        Some(())
    }

    pub(super) fn inline_byte_count(&self, source: TyId) -> Option<u64> {
        match self.t.kind(self.bare(source)) {
            TyKind::Array(byte, count) if *byte == scalar(Scalar::U8) => Some(*count),
            _ => None,
        }
    }

    pub(super) fn copy_tail_bytes(
        &mut self,
        header: ValueId,
        offset: ValueId,
        source: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let carrier = self.list_carrier(scalar(Scalar::U8), n)?;
        let count = self.carrier_word(source, carrier, SeqWord::Len, n);
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        self.charge_work(table::COPY, count, n)?;
        let copy = self.new_block(&[]);
        let done = self.new_block(&[]);
        let nonempty = self.list_compare(CompareOp::Ne, count, zero, n);
        self.list_branch(nonempty, copy, done, n);
        self.start(copy);
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let (end, over) = self.list_arith(ArithOp::Add, ArithMode::Checked, offset, count, n);
        let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, n)?;
        let fits = self.list_compare(CompareOp::Le, end, cap, n);
        let ok = self.list_bool(BinaryOp::BitAnd, no_over, fits, n);
        self.require_invariant(ok, n);
        let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
        let from = self.carrier_deref_byte(source, carrier, zero, byte, n);
        let to = self.carrier_deref_byte(header, carrier, offset, byte, n);
        self.inst(
            Inst::Copy {
                from,
                to,
                len: hirsel_core_ir::CopyLen::Bytes(count),
                transfer: Transfer::Plain,
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(done);
        Some(())
    }

    pub(super) fn append_inline_bytes(
        &mut self,
        source_ty: TyId,
        header: ValueId,
        source: Option<ValueId>,
        start: ValueId,
        end: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let count = self.inline_byte_count(source_ty)?;
        let u = Ty::Scalar(Scalar::U64);
        let zero = self.konst(u, 0, n)?;
        let bound = self.konst(u, count, n)?;
        let ordered = self.list_compare(CompareOp::Le, start, end, n);
        let within = self.list_compare(CompareOp::Le, end, bound, n);
        let valid = self.emit_binary(BinaryOp::BitAnd, BOOL, Some(ordered), Some(within), n)?;
        if count == 0 {
            return Some(valid);
        }
        let source = source?;
        let carrier = self.list_carrier(scalar(Scalar::U8), n)?;
        let length = self.carrier_word(header, carrier, SeqWord::Len, n);
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let owned = self.list_compare(CompareOp::Le, length, cap, n);
        let (room, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, cap, length, n);
        let (bytes, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, end, start, n);
        let fits_room = self.list_compare(CompareOp::Le, bytes, room, n);
        let fits = self.emit_binary(BinaryOp::BitAnd, BOOL, Some(owned), Some(fits_room), n)?;
        let okay = self.emit_binary(BinaryOp::BitAnd, BOOL, Some(valid), Some(fits), n)?;
        let nonempty = self.list_compare(CompareOp::Ne, bytes, zero, n);
        let copying = self.emit_binary(BinaryOp::BitAnd, BOOL, Some(okay), Some(nonempty), n)?;
        let copy = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.runtime_branch(copying, copy, done, n);
        self.start(copy);
        let (new_len, over) = self.list_arith(ArithOp::Add, ArithMode::Checked, length, bytes, n);
        let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, n)?;
        let within_cap = self.list_compare(CompareOp::Le, new_len, cap, n);
        let ok_copy = self.list_bool(BinaryOp::BitAnd, no_over, within_cap, n);
        self.require_invariant(ok_copy, n);
        let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
        let to = self.carrier_deref_index(header, carrier, length, byte, n);
        let from = self.address(AddressBase::Value(source), &[Step::Index(start)], byte, n);
        self.inst(
            Inst::Copy {
                to,
                from,
                len: hirsel_core_ir::CopyLen::Elements(bytes),
                transfer: Transfer::Plain,
            },
            n,
        );
        self.set_carrier_word(header, carrier, SeqWord::Len, new_len, n);
        self.jump(done, &[], n);
        self.start(done);
        Some(okay)
    }
}
