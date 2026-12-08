use super::*;
use hirsel_core_ir::CarrierKind;

impl Cx<'_, '_, '_> {
    /// FORM #61: a range is a new non-owning carrier, copied through the result dest.
    pub(in crate::body) fn list_slice(
        &mut self,
        item: TyId,
        header: ValueId,
        lo: ValueId,
        hi: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = self.list_carrier(item, n)?;
        let header_ty = self.b.values[header.index()];
        let Some(Pointee::Place(from_place)) = self.e.pointee_of(header_ty).cloned() else {
            return None;
        };
        let from = self.address(AddressBase::Value(header), &[], from_place, n);
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let id = match self.rep(result) {
            Ok(Rep::Place(id)) => id,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
            _ => unreachable!("a List slice result has its list carrier"),
        };
        self.check_slice_bounds(lo, hi, len, n);
        let to = self.new_slot(PlaceTy::Declared(id), n);
        self.inst(
            Inst::Carrier {
                to,
                kind: CarrierKind::Slice { from, lo, hi },
            },
            n,
        );
        // The view has no owner and never drops the source elements or storage.
        Some(self.pointer(to, n))
    }

    pub(in crate::body) fn inline_byte_slice(
        &mut self,
        count: u64,
        source: Option<ValueId>,
        lo: ValueId,
        hi: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let len = self.konst(Ty::Scalar(Scalar::U64), count, n)?;
        let id = match self.rep(result) {
            Ok(Rep::Place(id)) => id,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
            _ => unreachable!("a byte slice result has its list carrier"),
        };
        self.check_slice_bounds(lo, hi, len, n);
        let to = self.new_slot(PlaceTy::Declared(id), n);
        if count == 0 {
            self.inst(
                Inst::Carrier {
                    to,
                    kind: CarrierKind::Empty,
                },
                n,
            );
        } else {
            let source = source?;
            let Some(Pointee::Place(from_place)) =
                self.e.pointee_of(self.b.values[source.index()]).cloned()
            else {
                return None;
            };
            let from = self.address(AddressBase::Value(source), &[], from_place, n);
            self.inst(
                Inst::Carrier {
                    to,
                    kind: CarrierKind::Slice { from, lo, hi },
                },
                n,
            );
        }
        Some(self.pointer(to, n))
    }

    fn check_slice_bounds(&mut self, lo: ValueId, hi: ValueId, len: ValueId, n: NodeId) {
        let ordered = self.list_compare(CompareOp::Le, lo, hi, n);
        let contained = self.list_compare(CompareOp::Le, hi, len, n);
        let valid = self.list_bool(BinaryOp::BitAnd, ordered, contained, n);
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        self.list_branch(valid, yes, no, n);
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
}
