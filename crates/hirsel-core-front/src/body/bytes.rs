//! Read-only byte storage. Its descriptor has the same size and capacity
//! niche as Bytes, but word 1 holds an encoded length or an odd static tag.
use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn byte_word(
        &mut self,
        base: AddressBase,
        index: u64,
        ty: Ty,
        n: NodeId,
    ) -> Option<AddressId> {
        let offset = self.konst(Ty::Scalar(Scalar::U64), index * 8, n)?;
        Some(self.address(base, &[Step::Byte(offset)], PlaceTy::Value(ty), n))
    }

    /// A static computed constant's value (LANG-20, PROG-10), read from `slot`,
    /// which holds the length, 64-bit little-endian, then the bytes: the carrier
    /// the literal of those bytes has. A String's is `{data, length, 0}`; a
    /// FrozenBytes' is the byte-string literal's `{data, payer, length}`, charged
    /// as the literal is. Empty, either is the empty literal's, with null data.
    pub(super) fn computed_bytes(
        &mut self,
        slot: ValueId,
        ty: TyId,
        frozen: bool,
        owned: bool,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.runtime_type(ty, n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let (uint, u) = (scalar(Scalar::U64), Ty::Scalar(Scalar::U64));
        let base = AddressBase::Value(slot);
        let at = self.byte_word(base, 0, u, n)?;
        let length = self.read_bits(at, u, n);
        let (zero, null) = (self.konst(u, 0, n)?, self.konst(Ty::Ptr, 0, n)?);
        let some = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Compare {
                result: some,
                op: CompareOp::Ne,
                left: length,
                right: zero,
            },
            n,
        );
        let (full, empty) = (self.new_block(&[]), self.new_block(&[]));
        let meta_ty = if frozen { Ty::Ptr } else { u };
        let empty_meta = if frozen { null } else { zero };
        let join = self.new_block(&[Ty::Ptr, meta_ty]);
        self.runtime_branch(some, full, empty, n);
        self.start(empty);
        self.jump(join, &[null, empty_meta], n);
        self.start(full);
        let data = self.byte_word(base, 1, Ty::Scalar(Scalar::U8), n)?;
        let data = self.pointer(data, n);
        let (data, payer) = if frozen {
            // MEM-24's reference charge, as the literal's.
            let (seven, mask) = (self.konst(u, 7, n)?, self.konst(u, !7, n)?);
            let up = self.arith("+", uint, Some(length), Some(seven), n)?;
            let charge = self.arith("&", uint, Some(up), Some(mask), n)?;
            let (block, available) = (self.value(Ty::Ptr), self.value(u));
            self.inst(
                Inst::Alloc {
                    result: block,
                    available,
                    region_entry: None,
                    kind: AllocKind::own(FieldTy::FrozenBytes),
                    place: AllocPlace::Current,
                    charge,
                    overflow: None,
                    size: zero,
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
                    right: null,
                },
                n,
            );
            self.raise_unless(admitted, charge, available, n);
            let [data, meta, ..] = self.runtime_row(
                hirsel_core_ir::RtOp::StaticFrozen,
                &[Arg::Value(data), Arg::Value(block), Arg::Value(length)],
                n,
            )?;
            (data, meta)
        } else if owned {
            let [data, capacity, ..] = self.runtime_row(
                hirsel_core_ir::RtOp::StaticString,
                &[Arg::Value(data), Arg::Value(length)],
                n,
            )?;
            (data, capacity)
        } else {
            (data, zero)
        };
        self.jump(join, &[data, payer], n);
        self.start(join);
        let params = self.b.blocks[join.index()]
            .params
            .get(&self.b.pools.values)?;
        let (data, payer) = (*params.first()?, *params.get(1)?);
        let words = if frozen {
            [(data, Ty::Ptr), (payer, Ty::Ptr), (length, u)]
        } else {
            [(data, Ty::Ptr), (length, u), (payer, u)]
        };
        for (index, (value, ty)) in words.into_iter().enumerate() {
            let at = self.byte_word(AddressBase::Address(to), index as u64, ty, n)?;
            self.inst(Inst::Store { address: at, value }, n);
        }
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
        for (index, ty) in [(0, Ty::Ptr), (1, u), (2, u)] {
            let from = self.byte_word(AddressBase::Value(from), index, ty, n)?;
            let at = self.byte_word(AddressBase::Address(to), index, ty, n)?;
            let mut value = self.read_bits(from, ty, n);
            if index == 1 {
                // Every materialized heap buffer fits in a native Layout, so its
                // length is at most isize::MAX and doubling it is lossless.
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
        let id = self.runtime_type(result, n)?;
        let to = self.result_slot(PlaceTy::Declared(id), n);
        let uint = scalar(Scalar::U64);
        let u = Ty::Scalar(Scalar::U64);
        let p = AddressBase::Value(from);
        let data = self.byte_word(p, 0, Ty::Ptr, n)?;
        let data = self.read_bits(data, Ty::Ptr, n);
        let metadata = self.byte_word(p, 1, u, n)?;
        let metadata = self.read_bits(metadata, u, n);
        let capacity = self.byte_word(p, 2, u, n)?;
        let capacity = self.read_bits(capacity, u, n);
        let one = self.konst(u, 1, n)?;
        let zero = self.konst(u, 0, n)?;
        let tag = self.arith("&", uint, Some(metadata), Some(one), n)?;
        let static_data = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Compare {
                result: static_data,
                op: CompareOp::Ne,
                left: tag,
                right: zero,
            },
            n,
        );
        let static_len = self.new_block(&[]);
        let heap_len = self.new_block(&[]);
        let join = self.new_block(&[u]);
        self.runtime_branch(static_data, static_len, heap_len, n);
        self.start(static_len);
        self.jump(join, &[capacity], n);
        self.start(heap_len);
        let heap_length = self.arith(">>", uint, Some(metadata), Some(one), n)?;
        self.jump(join, &[heap_length], n);
        self.start(join);
        let length = self.b.blocks[join.index()]
            .params
            .get(&self.b.pools.values)?[0];
        for (index, (value, ty)) in [(data, Ty::Ptr), (length, u), (capacity, u)]
            .into_iter()
            .enumerate()
        {
            let at = self.byte_word(AddressBase::Address(to), index as u64, ty, n)?;
            self.inst(Inst::Store { address: at, value }, n);
        }
        Some(self.pointer(to, n))
    }

    /// Base64's private output tail: write a vector into spare capacity without
    /// publishing it. The core caller certifies that the whole write is in room
    /// already reserved for the tail.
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
        let data = self.carrier_word(header, carrier, SeqWord::Data, n);
        let to = self.address(
            AddressBase::Value(data),
            &[Step::Byte(at)],
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        let count = self.konst(Ty::Scalar(Scalar::U64), bytes, n)?;
        self.inst(Inst::PutLanes { to, vector, count }, n);
        Some(())
    }

    /// Base64's private output tail: write four scalar-encoded bytes into spare
    /// capacity without publishing them.
    pub(super) fn base64_tail_quad(
        &mut self,
        header: ValueId,
        at: ValueId,
        bytes: [ValueId; 4],
        n: NodeId,
    ) -> Option<()> {
        let item = scalar(Scalar::U8);
        let carrier = self.list_carrier(item, n)?;
        let data = self.carrier_word(header, carrier, SeqWord::Data, n);
        let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
        let mut offset = at;
        for (index, value) in bytes.into_iter().enumerate() {
            if index != 0 {
                let one = self.konst(Ty::Scalar(Scalar::U64), 1, n)?;
                offset = self
                    .list_arith(ArithOp::Add, ArithMode::Wrapping, offset, one, n)
                    .0;
            }
            let to = self.address(AddressBase::Value(data), &[Step::Byte(offset)], byte, n);
            self.inst(Inst::Store { address: to, value }, n);
        }
        Some(())
    }

    /// Publish Base64's initialized output tail. The core caller certifies that
    /// `len` is within capacity and every byte from the old length to it is initialized.
    pub(super) fn base64_tail_publish(
        &mut self,
        header: ValueId,
        len: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let item = scalar(Scalar::U8);
        let carrier = self.list_carrier(item, n)?;
        self.set_carrier_word(header, carrier, SeqWord::Len, len, n);
        Some(())
    }

    pub(super) fn inline_byte_count(&self, source: TyId) -> Option<u64> {
        match self.t.kind(self.bare(source)) {
            TyKind::Array(byte, count) if *byte == scalar(Scalar::U8) => Some(*count),
            _ => None,
        }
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
        let (room, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, cap, length, n);
        let (bytes, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, end, start, n);
        let fits = self.list_compare(CompareOp::Le, bytes, room, n);
        let okay = self.emit_binary(BinaryOp::BitAnd, BOOL, Some(valid), Some(fits), n)?;
        let nonempty = self.list_compare(CompareOp::Ne, bytes, zero, n);
        let copying = self.emit_binary(BinaryOp::BitAnd, BOOL, Some(okay), Some(nonempty), n)?;
        let copy = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.runtime_branch(copying, copy, done, n);
        self.start(copy);
        let data = self.carrier_word(header, carrier, SeqWord::Data, n);
        let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
        let to = self.address(AddressBase::Value(data), &[Step::Byte(length)], byte, n);
        let from = self.address(AddressBase::Value(source), &[Step::Byte(start)], byte, n);
        self.inst(Inst::Copy { to, from, bytes }, n);
        let (len, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, length, bytes, n);
        self.set_carrier_word(header, carrier, SeqWord::Len, len, n);
        self.jump(done, &[], n);
        self.start(done);
        Some(okay)
    }
}
