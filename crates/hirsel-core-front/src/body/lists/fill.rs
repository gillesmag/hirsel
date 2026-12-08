//! Append copies of one value, charging their work before the stores and publishing the
//! length once. Without `grow` the caller has proved the spare capacity holds them
//! (`within.rs`).
use super::*;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn list_fill(
        &mut self,
        item: TyId,
        header: ValueId,
        count: ValueId,
        value: Option<ValueId>,
        grow: bool,
        n: NodeId,
    ) -> Option<()> {
        let carrier = self.list_carrier(item, n)?;
        let old_len = self.carrier_word(header, carrier, SeqWord::Len, n);
        if grow {
            self.list_reserve_shared(item, header, count, Ask::Fill, n)?;
        }
        self.charge_elements(table::COPY, item, count, n)?;
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let filling = self.list_compare(CompareOp::Ne, count, zero, n);
        let fill = self.new_block(&[]);
        let commit = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.list_branch(filling, fill, done, n);
        self.start(fill);
        let rep = match self.rep(item) {
            Ok(rep) => rep,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        if let Some(place) = rep.stored() {
            let data = self.carrier_word(header, carrier, SeqWord::Data, n);
            let stride = self.layout_size(item, false, n)?;
            let empty = self.list_compare(CompareOp::Eq, stride, zero, n);
            let setup = self.new_block(&[]);
            self.list_branch(empty, commit, setup, n);
            self.start(setup);
            let (offset, _) =
                self.list_arith(ArithOp::Mul, ArithMode::Wrapping, old_len, stride, n);
            let base = self.address(AddressBase::Value(data), &[Step::Byte(offset)], place, n);
            let base = self.pointer(base, n);
            if let (Rep::Scalar(ty @ Ty::Scalar(s)), Some(value)) = (rep, value)
                && !matches!(s, Scalar::Bool | Scalar::Char | Scalar::F32 | Scalar::F64)
            {
                // A large fill with integer zero writes the same bytes through
                // rt.zero_bytes, which leaves never-backed pages untouched
                // (hirsel-core-ir crate docs, "Zero fill").
                let (bytes, _) =
                    self.list_arith(ArithOp::Mul, ArithMode::Wrapping, count, stride, n);
                let least =
                    self.konst(Ty::Scalar(Scalar::U64), hirsel_core_ir::ZERO_FILL_MIN, n)?;
                let large = self.list_compare(CompareOp::Ge, bytes, least, n);
                let none = self.konst(ty, 0, n)?;
                let zeroes = self.list_compare(CompareOp::Eq, value, none, n);
                let both = self.list_bool(BinaryOp::BitAnd, large, zeroes, n);
                let zero_fill = self.new_block(&[]);
                let stores = self.new_block(&[]);
                self.list_branch(both, zero_fill, stores, n);
                self.start(zero_fill);
                self.runtime_row(
                    hirsel_core_ir::RtOp::ZeroBytes,
                    &[Arg::Value(data), Arg::Value(base), Arg::Value(bytes)],
                    n,
                )?;
                self.jump(commit, &[], n);
                self.start(stores);
            }
            let (end, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, old_len, count, n);
            let one = self.konst(Ty::Scalar(Scalar::U64), 1, n)?;
            let test = self.new_block(&[Ty::Scalar(Scalar::U64)]);
            let store = self.new_block(&[]);
            self.jump(test, &[old_len], n);
            self.start(test);
            let index = self.b.blocks[test.index()]
                .params
                .get(&self.b.pools.values)
                .unwrap()[0];
            let more = self.list_compare(CompareOp::Lt, index, end, n);
            self.list_branch(more, store, commit, n);
            self.start(store);
            let (offset, _) = self.list_arith(ArithOp::Mul, ArithMode::Wrapping, index, stride, n);
            let target = self.address(AddressBase::Value(data), &[Step::Byte(offset)], place, n);
            self.install(target, rep, value, n);
            let (next, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, index, one, n);
            self.jump(test, &[next], n);
        } else {
            self.jump(commit, &[], n);
        }
        self.start(commit);
        let (len, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, old_len, count, n);
        self.set_carrier_word(header, carrier, SeqWord::Len, len, n);
        self.jump(done, &[], n);
        self.start(done);
        Some(())
    }
}
