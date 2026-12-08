//! A checked sum of immutable fragment lengths grants this expression a range
//! starting at the destination's original end. Only the final store publishes
//! bytes. A scalar byte kernel never receives the destination or its backing.
use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_ir::{ArithMode, ArithOp};

impl Cx<'_, '_, '_> {
    pub(super) fn write_reservation(
        &mut self,
        total: ValueId,
        pieces: Vec<Piece>,
        dest: Option<(Value, NodeId)>,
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
            // The expression reports arithmetic overflow before an admission
            // failure. A preceding reservation already proved this addition.
            self.arith("+", scalar(Scalar::U64), Some(old), Some(total), n)?;
            // A nonempty static string can have capacity zero. An empty suffix
            // must not promote its backing, even under a zero-byte limit.
            let reserve = self.new_block(&[]);
            let ready = self.new_block(&[]);
            let nonempty = self.list_compare(CompareOp::Ne, total, zero, n);
            self.list_branch(nonempty, reserve, ready, n);
            self.start(reserve);
            self.format_call(
                FormatFunction::StringReserve,
                &[],
                &[Some(header), Some(total)],
                n,
            );
            self.jump(ready, &[], n);
            self.start(ready);
        }
        // Every nonempty suffix now fits. All offsets through its end are
        // representable, even when a successful reserve moved the backing.
        let data = self.carrier_word(header, carrier, SeqWord::Data, n);
        let mut at = old;
        for piece in pieces {
            let count = piece.size?;
            let site = piece.node;
            if matches!(piece.writer, FormatFunction::StringPush) {
                self.charge_work(table::COPY, count, site)?;
                let source = piece.arguments[0]?;
                let src = if matches!(piece.render, Render::Literal(_)) {
                    source
                } else {
                    self.carrier_word(source, carrier, SeqWord::Data, site)
                };
                let copying = self.new_block(&[]);
                let done = self.new_block(&[]);
                let nonempty = self.list_compare(CompareOp::Ne, count, zero, site);
                self.list_branch(nonempty, copying, done, site);
                self.start(copying);
                let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
                let from = if matches!(piece.render, Render::Literal(_)) {
                    self.address(AddressBase::Value(src), &[Step::Byte(zero)], byte, site)
                } else {
                    self.address(AddressBase::Value(src), &[], byte, site)
                };
                let to = self.address(AddressBase::Value(data), &[Step::Byte(at)], byte, site);
                self.inst(
                    Inst::Copy {
                        from,
                        to,
                        bytes: count,
                    },
                    site,
                );
                self.jump(done, &[], site);
                self.start(done);
            } else {
                // The padded renderer copies its text once. Scalar byte kernels
                // retain the COPY boundaries of signs, punctuation and zero runs.
                if matches!(piece.writer, FormatFunction::StringAlignedByte) {
                    self.charge_work(table::COPY, piece.arguments[2]?, site)?;
                }
                self.write_field_bytes(piece, data, at, count, zero)?;
            }
            at = self
                .list_arith(ArithOp::Add, ArithMode::Wrapping, at, count, site)
                .0;
        }
        self.set_carrier_word(header, carrier, SeqWord::Len, at, n);
        if let Some(room) = remaining {
            self.remember_room(header, room);
        }
        dest.is_none().then_some(header)
    }

    fn write_field_bytes(
        &mut self,
        mut piece: Piece,
        data: ValueId,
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
        let address = self.address(
            AddressBase::Value(data),
            &[Step::Byte(offset)],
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
