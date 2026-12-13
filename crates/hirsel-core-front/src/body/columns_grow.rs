use super::columns::Cols;
use super::*;
use hirsel_core_ir::{ArithMode, ArithOp};

const U64: Ty = Ty::Scalar(Scalar::U64);

impl<'c, 'a> Cx<'c, 'a, '_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn columns_grow_owned(
        &mut self,
        cols: &Cols,
        c: ValueId,
        c_addr: AddressId,
        c_place: PlaceTy,
        row: TypeId,
        block: ValueId,
        new_cap: ValueId,
        zero: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let PlaceTy::Declared(c_row) = c_place else {
            return None;
        };
        let old = self.new_slot(c_place, n);
        self.inst(
            Inst::Copy {
                to: old,
                from: c_addr,
                len: hirsel_core_ir::CopyLen::Whole,
                transfer: Transfer::Move,
            },
            n,
        );
        self.inst(
            Inst::Carrier {
                to: c_addr,
                kind: hirsel_core_ir::CarrierKind::Block {
                    block,
                    len: zero,
                    capacity: new_cap,
                },
            },
            n,
        );
        let tmp = self.new_slot(PlaceTy::Declared(row), n);
        let one = self.konst(U64, 1, n)?;
        let (pop_head, pop_body, pop_done) = (
            self.new_block(&[]),
            self.new_block(&[]),
            self.new_block(&[]),
        );
        self.jump(pop_head, &[], n);
        self.start(pop_head);
        let old_len_addr = self.address(
            AddressBase::Address(old),
            &[Step::Field(0), Step::Seq(SeqWord::Len)],
            PlaceTy::Value(U64),
            n,
        );
        let old_len = self.read_bits(old_len_addr, U64, n);
        let has_more = self.list_compare(CompareOp::Ne, old_len, zero, n);
        self.list_branch(has_more, pop_body, pop_done, n);
        self.start(pop_body);
        let cur_len = self.read_sequence_word(c, 8, U64, n);
        let cur_cap = self.read_sequence_word(c, 16, U64, n);
        let room = self.list_compare(CompareOp::Lt, cur_len, cur_cap, n);
        self.require_invariant(room, n);
        let (c_loop, _) = self.columns_root(c, n)?;
        self.inst(
            Inst::SeqPop {
                carrier: old,
                to: tmp,
            },
            n,
        );
        self.inst(
            Inst::SeqPush {
                carrier: c_loop,
                from: tmp,
            },
            n,
        );
        self.jump(pop_head, &[], n);
        self.start(pop_done);
        let new_len = self.read_sequence_word(c, 8, U64, n);
        let rev_head = self.new_block(&[U64, U64]);
        let (rev_body, rev_done) = (self.new_block(&[]), self.new_block(&[]));
        self.jump(rev_head, &[zero, new_len], n);
        self.start(rev_head);
        let [lo, hi] = self.block_params(rev_head)[..] else {
            unreachable!("columns reverse head takes two indices")
        };
        let (last, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, hi, one, n);
        let cur_len = self.read_sequence_word(c, 8, U64, n);
        let before = self.list_compare(CompareOp::Lt, lo, last, n);
        let within = self.list_compare(CompareOp::Lt, last, cur_len, n);
        let more = self.list_bool(BinaryOp::BitAnd, before, within, n);
        self.list_branch(more, rev_body, rev_done, n);
        self.start(rev_body);
        let a = self.row_elements(cols, c, lo, n)?;
        let b = self.row_elements(cols, c, last, n)?;
        for k in 0..cols.tys.len() {
            self.inst(Inst::Exchange { a: a[k], b: b[k] }, n);
        }
        let (next_lo, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, lo, one, n);
        self.jump(rev_head, &[next_lo, last], n);
        self.start(rev_done);
        self.emit_drop(AddressBase::Address(old), c_row, n);
        Some(())
    }
}
