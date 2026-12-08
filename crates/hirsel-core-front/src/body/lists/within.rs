//! The non-growing sinks (core.md, Lists): `list.fill_within`, `string.push_within` and
//! `string.fill_within` write only where the spare capacity already holds the whole write,
//! and otherwise return false with the carrier unchanged. No path grows, so they admit
//! nothing (LANG-8 `noalloc`).
use super::*;

impl Cx<'_, '_, '_> {
    /// `list.fill_within`: `list.fill` where the spare capacity holds `count` elements.
    pub(in crate::body) fn list_fill_within(
        &mut self,
        item: TyId,
        header: ValueId,
        count: ValueId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        let fits = self.spare_holds(item, header, count, n)?;
        self.within(fits, n, |cx| {
            cx.list_fill(item, header, count, value, false, n)
        })
    }

    /// `string.push_within`: the `List[u8]` append of `string.push` where the spare
    /// capacity holds every byte of `source`.
    pub(in crate::body) fn list_append_within(
        &mut self,
        item: TyId,
        header: ValueId,
        source: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = self.list_carrier(item, n)?;
        let count = self.carrier_word(source, carrier, SeqWord::Len, n);
        let fits = self.spare_holds(item, header, count, n)?;
        self.within(fits, n, |cx| cx.list_append(item, header, source, false, n))
    }

    /// `string.fill_within(mut s, c, count)`: `count` copies of the UTF-8 encoding of `c`,
    /// written byte by byte, where the spare capacity holds all `width(c) × count` bytes. A
    /// product past `u64` does not fit.
    pub(in crate::body) fn string_fill_within(
        &mut self,
        header: ValueId,
        c: ValueId,
        count: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u8_ = scalar(Scalar::U8);
        let u64_ = Ty::Scalar(Scalar::U64);
        let bool_ = Ty::Scalar(Scalar::Bool);
        let carrier = self.list_carrier(u8_, n)?;
        let bits = self.numeric_convert(Ty::Scalar(Scalar::U32), ConvertMode::Widen, c, n)?;
        let v = self.numeric_convert(u64_, ConvertMode::Widen, bits, n)?;
        // width: 1 below 0x80, 2 below 0x800, 3 below 0x10000, else 4.
        let mut width = self.konst(u64_, 4, n)?;
        for (below, w) in [(0x10000, 3), (0x800, 2), (0x80, 1)] {
            let limit = self.konst(u64_, below, n)?;
            let under = self.list_compare(CompareOp::Lt, v, limit, n);
            let w = self.konst(u64_, w, n)?;
            width = self.list_choose(under, w, width, n);
        }
        let (total, over) = self.list_arith(ArithOp::Mul, ArithMode::Checked, width, count, n);
        let no = self.konst(bool_, 0, n)?;
        let exact = self.list_compare(CompareOp::Eq, over?, no, n);
        let holds = self.spare_holds(u8_, header, total, n)?;
        let fits = self.list_bool(BinaryOp::BitAnd, exact, holds, n);
        self.within(fits, n, |cx| {
            cx.charge_elements(table::COPY, u8_, total, n)?;
            let data = cx.carrier_word(header, carrier, SeqWord::Data, n);
            let old_len = cx.carrier_word(header, carrier, SeqWord::Len, n);
            let rep = cx.rep_at(u8_, n)?;
            let zero = cx.konst(u64_, 0, n)?;
            let one = cx.konst(u64_, 1, n)?;
            let six = cx.konst(u64_, 6, n)?;
            let low = cx.konst(u64_, 0x3F, n)?;
            let mark = cx.konst(u64_, 0x80, n)?;
            // The lead byte's marker is (0xF00 >> width) & 0xF0: 0xC0, 0xE0, 0xF0 for widths
            // 2, 3, 4. Width 1 writes the value itself.
            let leads = cx.konst(u64_, 0xF00, n)?;
            let lead_mask = cx.konst(u64_, 0xF0, n)?;
            let shifted = cx.word(BinaryOp::Shr, leads, width, n);
            let prefix = cx.word(BinaryOp::BitAnd, shifted, lead_mask, n);
            let single = cx.list_compare(CompareOp::Eq, width, one, n);
            let (last, _) = cx.list_arith(ArithOp::Sub, ArithMode::Wrapping, width, one, n);
            // i counts bytes written, j is the byte's index within its scalar.
            let test = cx.new_block(&[u64_, u64_]);
            let store = cx.new_block(&[]);
            let commit = cx.new_block(&[]);
            cx.jump(test, &[zero, zero], n);
            cx.start(test);
            let [i, j] = cx.block_params(test)[..] else {
                unreachable!("the loop header was constructed with the outer and inner indices")
            };
            let more = cx.list_compare(CompareOp::Lt, i, total, n);
            cx.list_branch(more, store, commit, n);
            cx.start(store);
            let (rank, _) = cx.list_arith(ArithOp::Sub, ArithMode::Wrapping, last, j, n);
            let (shift, _) = cx.list_arith(ArithOp::Mul, ArithMode::Wrapping, rank, six, n);
            let part = cx.word(BinaryOp::Shr, v, shift, n);
            let tail = cx.word(BinaryOp::BitAnd, part, low, n);
            let cont = cx.word(BinaryOp::BitOr, tail, mark, n);
            let marked = cx.word(BinaryOp::BitOr, prefix, part, n);
            let lead = cx.list_choose(single, v, marked, n);
            let first = cx.list_compare(CompareOp::Eq, j, zero, n);
            let byte = cx.list_choose(first, lead, cont, n);
            let byte =
                cx.numeric_convert(Ty::Scalar(Scalar::U8), ConvertMode::Truncate, byte, n)?;
            let (at, _) = cx.list_arith(ArithOp::Add, ArithMode::Wrapping, old_len, i, n);
            let stored = rep.stored()?;
            let target = cx.address(AddressBase::Value(data), &[Step::Byte(at)], stored, n);
            cx.install(target, rep, Some(byte), n);
            let (next, _) = cx.list_arith(ArithOp::Add, ArithMode::Wrapping, i, one, n);
            let (after, _) = cx.list_arith(ArithOp::Add, ArithMode::Wrapping, j, one, n);
            let wraps = cx.list_compare(CompareOp::Eq, after, width, n);
            let after = cx.list_choose(wraps, zero, after, n);
            cx.jump(test, &[next, after], n);
            cx.start(commit);
            let (len, _) = cx.list_arith(ArithOp::Add, ArithMode::Wrapping, old_len, total, n);
            cx.set_carrier_word(header, carrier, SeqWord::Len, len, n);
            Some(())
        })
    }

    /// Whether the spare capacity of `header` holds `count` more elements: `count` is 0, or
    /// `len <= capacity` and `count <= capacity - len`. A static `String` has capacity 0
    /// with a nonzero length, so it holds only an empty write.
    fn spare_holds(
        &mut self,
        item: TyId,
        header: ValueId,
        count: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = self.list_carrier(item, n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let (room, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, cap, len, n);
        let owned = self.list_compare(CompareOp::Le, len, cap, n);
        let enough = self.list_compare(CompareOp::Le, count, room, n);
        let both = self.list_bool(BinaryOp::BitAnd, owned, enough, n);
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let empty = self.list_compare(CompareOp::Eq, count, zero, n);
        Some(self.list_bool(BinaryOp::BitOr, both, empty, n))
    }

    /// Lower `write` on the path where `fits` holds; the result is `fits`.
    fn within(
        &mut self,
        fits: ValueId,
        n: NodeId,
        write: impl FnOnce(&mut Self) -> Option<()>,
    ) -> Option<ValueId> {
        let bool_ = Ty::Scalar(Scalar::Bool);
        let yes = self.konst(bool_, 1, n)?;
        let no = self.konst(bool_, 0, n)?;
        let body = self.new_block(&[]);
        let refused = self.new_block(&[]);
        let done = self.new_block(&[bool_]);
        self.list_branch(fits, body, refused, n);
        self.start(refused);
        self.jump(done, &[no], n);
        self.start(body);
        write(self)?;
        self.jump(done, &[yes], n);
        self.start(done);
        Some(self.block_params(done)[0])
    }

    fn word(&mut self, op: BinaryOp, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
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
}
