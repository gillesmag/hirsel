use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_ir::{ArithMode, ArithOp};

impl Cx<'_, '_, '_> {
    pub(super) fn write_reservation(
        &mut self,
        total: ValueId,
        pieces: Vec<Piece>,
        dest: Option<(Value, NodeId)>,
        sink: Sink,
        n: NodeId,
    ) -> Value {
        let byte = scalar(Scalar::U8);
        let carrier = self.list_carrier(byte, n)?;
        let zero = self.format_word(0, n)?;
        let remaining = dest.and_then(|(header, _)| {
            let mut bytes = self.continuing_room(header?)?;
            pieces
                .iter()
                .all(|p| {
                    p.size
                        .is_some_and(|n| bytes.consume(self.reserved_count(n)))
                })
                .then_some(bytes)
        });
        let header = if let Some((header, site)) = dest {
            self.source_step(site);
            header?
        } else {
            self.format_call(FormatFunction::StringWithCapacity, &[], &[Some(total)], n)?
        };
        let old = self.carrier_word(header, carrier, SeqWord::Len, n);
        if dest.is_some() && remaining.is_none() {
            self.arith("+", scalar(Scalar::U64), Some(old), Some(total), n)?;
            // A nonempty static string can have capacity zero; an empty suffix
            // must not promote its backing, even under a zero-byte limit.
            let reserve = self.new_block(&[]);
            let ready = self.new_block(&[]);
            let nonempty = self.list_compare(CompareOp::Ne, total, zero, n);
            self.list_branch(nonempty, reserve, ready, n);
            self.start(reserve);
            if matches!(sink, Sink::Bytes) {
                self.list_reserve_shared(byte, header, total, lists::Ask::Reserve, n)?;
            } else {
                self.format_call(
                    FormatFunction::StringReserve,
                    &[],
                    &[Some(header), Some(total)],
                    n,
                );
            }
            self.jump(ready, &[], n);
            self.start(ready);
        }
        let write_body = self.new_block(&[]);
        let finished = self.new_block(&[]);
        let any_bytes = self.list_compare(CompareOp::Ne, total, zero, n);
        self.list_branch(any_bytes, write_body, finished, n);
        self.start(write_body);
        let old = self.carrier_word(header, carrier, SeqWord::Len, n);
        let mut at = old;
        for piece in pieces {
            let count = piece.size?;
            let site = piece.node;
            if matches!(piece.writer, FormatFunction::StringPush) {
                self.charge_work(table::COPY, count, site)?;
                let source = piece.arguments[0]?;
                let copying = self.new_block(&[]);
                let done = self.new_block(&[]);
                let nonempty = self.list_compare(CompareOp::Ne, count, zero, site);
                self.list_branch(nonempty, copying, done, site);
                self.start(copying);
                let cap = self.carrier_word(header, carrier, SeqWord::Cap, site);
                let (end_at, over) =
                    self.list_arith(ArithOp::Add, ArithMode::Checked, at, count, site);
                let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, site)?;
                let fits = self.list_compare(CompareOp::Le, end_at, cap, site);
                let ok = self.list_bool(BinaryOp::BitAnd, no_over, fits, site);
                self.require_invariant(ok, site);
                let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
                let from = if matches!(piece.render, Render::Literal(_)) {
                    self.address(AddressBase::Value(source), &[Step::Byte(zero)], byte, site)
                } else {
                    let src_len = self.carrier_word(source, carrier, SeqWord::Len, site);
                    let src_fits = self.list_compare(CompareOp::Le, count, src_len, site);
                    self.require_invariant(src_fits, site);
                    self.carrier_deref_byte(source, carrier, zero, byte, site)
                };
                let to = self.carrier_deref_byte(header, carrier, at, byte, site);
                self.inst(
                    Inst::Copy {
                        from,
                        to,
                        len: hirsel_core_ir::CopyLen::Bytes(count),
                        transfer: Transfer::Plain,
                    },
                    site,
                );
                self.jump(done, &[], site);
                self.start(done);
            } else if matches!(piece.render, Render::HexBytes) {
                self.write_hex_chunks(piece, |cx, data, offset| {
                    let start = cx
                        .list_arith(ArithOp::Add, ArithMode::Wrapping, at, offset, site)
                        .0;
                    cx.copy_tail_bytes(header, start, data, site)
                })?;
            } else {
                if matches!(piece.writer, FormatFunction::StringAlignedByte) {
                    self.charge_work(table::COPY, piece.arguments[2]?, site)?;
                }
                self.write_field_bytes(piece, header, carrier, at, count, zero)?;
            }
            at = self
                .list_arith(ArithOp::Add, ArithMode::Wrapping, at, count, site)
                .0;
        }
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let fits_final = self.list_compare(CompareOp::Le, at, cap, n);
        self.require_invariant(fits_final, n);
        self.set_carrier_word(header, carrier, SeqWord::Len, at, n);
        self.jump(finished, &[], n);
        self.start(finished);
        if let Some(room) = remaining {
            self.remember_room(header, room);
        }
        dest.is_none().then_some(header)
    }

    fn write_field_bytes(
        &mut self,
        mut piece: Piece,
        header: ValueId,
        carrier: TypeId,
        at: ValueId,
        count: ValueId,
        zero: ValueId,
    ) -> Option<()> {
        let n = piece.node;
        let test = self.new_block(&[Ty::Scalar(Scalar::U64)]);
        let store = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.jump(test, &[zero], n);
        self.start(test);
        let index = self.b.blocks[test.index()]
            .params
            .get(&self.b.pools.values)?[0];
        let more = self.list_compare(CompareOp::Lt, index, count, n);
        self.list_branch(more, store, done, n);
        self.start(store);
        piece.arguments.push(Some(index));
        let value = self.format_call(piece.writer, &[], &piece.arguments, n)?;
        let offset = self
            .list_arith(ArithOp::Add, ArithMode::Wrapping, at, index, n)
            .0;
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let in_cap = self.list_compare(CompareOp::Lt, offset, cap, n);
        self.require_invariant(in_cap, n);
        let address = self.carrier_deref_byte(
            header,
            carrier,
            offset,
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        self.inst(Inst::Store { address, value }, n);
        let one = self.format_word(1, n)?;
        let next = self
            .list_arith(ArithOp::Add, ArithMode::Wrapping, index, one, n)
            .0;
        self.jump(test, &[next], n);
        self.start(done);
        Some(())
    }
}
