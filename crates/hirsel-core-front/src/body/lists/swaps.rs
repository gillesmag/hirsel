use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(in crate::body) fn list_swap(
        &mut self,
        item: TyId,
        header: ValueId,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let carrier = self.list_carrier(item, n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let data = self.carrier_word(header, carrier, SeqWord::Data, n);
        self.swap_elements(item, Some(data), len, [left, right], n)
    }

    pub(in crate::body) fn inline_swap(
        &mut self,
        array: TyId,
        data: Option<ValueId>,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let TyKind::Array(item, len) = *self.t.kind(array) else {
            return None;
        };
        let bound = self.konst(Ty::Scalar(Scalar::U64), len, n)?;
        self.swap_elements(item, data, bound, [left, right], n)
    }

    /// Both indices are checked before either element moves.
    fn swap_elements(
        &mut self,
        item: TyId,
        data: Option<ValueId>,
        len: ValueId,
        [left, right]: [ValueId; 2],
        n: NodeId,
    ) -> Option<()> {
        let left_valid = self.list_compare(CompareOp::Lt, left, len, n);
        let right_valid = self.list_compare(CompareOp::Lt, right, len, n);
        let valid = self.list_bool(BinaryOp::BitAnd, left_valid, right_valid, n);
        self.list_require_element(valid, n);
        let rep = self.rep_at(item, n)?;
        let (Some(place), Some(data)) = (rep.stored(), data) else {
            return Some(());
        };
        let a = self.address(AddressBase::Value(data), &[Step::Index(left)], place, n);
        let b = self.address(AddressBase::Value(data), &[Step::Index(right)], place, n);
        if let Rep::Scalar(ty) = rep {
            let [left, right] = [a, b].map(|address| {
                let result = self.value(ty);
                self.inst(
                    Inst::Read {
                        result,
                        address,
                        mode: ReadMode::Bits,
                    },
                    n,
                );
                result
            });
            self.inst(
                Inst::Store {
                    address: a,
                    value: right,
                },
                n,
            );
            self.inst(
                Inst::Store {
                    address: b,
                    value: left,
                },
                n,
            );
            return Some(());
        }
        let same = self.list_compare(CompareOp::Eq, left, right, n);
        let exchange = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.list_branch(same, done, exchange, n);
        self.start(exchange);
        let saved = self.new_slot(place, n);
        let bytes = self.layout_size(item, false, n)?;
        self.inst(
            Inst::Copy {
                to: saved,
                from: a,
                bytes,
            },
            n,
        );
        self.inst(
            Inst::Copy {
                to: a,
                from: b,
                bytes,
            },
            n,
        );
        self.inst(
            Inst::Copy {
                to: b,
                from: saved,
                bytes,
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(done);
        Some(())
    }
}
