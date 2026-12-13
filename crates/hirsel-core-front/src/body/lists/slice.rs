use super::*;
use hirsel_core_ir::CarrierKind;

impl Cx<'_, '_, '_> {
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
        self.check_slice_bounds(lo, hi, len, n);
        let source = if count == 0 { None } else { Some(source?) };
        self.inline_slice(source, lo, hi, result, n)
    }

    pub(in crate::body) fn inline_as_list(
        &mut self,
        count: u64,
        source: Option<ValueId>,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let word = Ty::Scalar(Scalar::U64);
        let lo = self.konst(word, 0, n)?;
        let hi = self.konst(word, count, n)?;
        self.inline_slice(Some(source?), lo, hi, result, n)
    }

    fn inline_slice(
        &mut self,
        source: Option<ValueId>,
        lo: ValueId,
        hi: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = match self.rep(result) {
            Ok(Rep::Place(id)) => id,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
            _ => unreachable!("an inline slice result has its list carrier"),
        };
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let kind = if let Some(source) = source {
            let Some(Pointee::Place(from_place)) =
                self.e.pointee_of(self.b.values[source.index()]).cloned()
            else {
                return None;
            };
            let from = self.address(AddressBase::Value(source), &[], from_place, n);
            CarrierKind::Slice { from, lo, hi }
        } else {
            CarrierKind::Empty
        };
        self.inst(Inst::Carrier { to, kind }, n);
        Some(self.pointer(to, n))
    }

    pub(in crate::body) fn inline_from_bytes(
        &mut self,
        array: TyId,
        source: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let count = self.inline_byte_count(array)?;
        let Rep::Place(result_row) = self.rep_at(result, n)? else {
            unreachable!("Option of an inline array is a place");
        };
        let item = scalar(Scalar::U8);
        let carrier = self.list_carrier(item, n)?;
        let len = self.carrier_word(source, carrier, SeqWord::Len, n);
        let word = Ty::Scalar(Scalar::U64);
        let size = self.konst(word, count, n)?;
        let fits = self.list_compare(CompareOp::Eq, len, size, n);
        let (yes, no, done) = (
            self.new_block(&[]),
            self.new_block(&[]),
            self.new_block(&[]),
        );
        let out = self.new_slot(PlaceTy::Declared(result_row), n);
        self.list_branch(fits, yes, no, n);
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
        if count != 0 {
            self.charge_work(table::COPY, size, n)?;
            let zero = self.konst(word, 0, n)?;
            let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
            let from = self.carrier_deref_index(source, carrier, zero, byte, n);
            let to = self.address(
                AddressBase::Address(out),
                &[Step::CaseField { case: 1, field: 0 }, Step::Index(zero)],
                byte,
                n,
            );
            self.inst(
                Inst::Copy {
                    to,
                    from,
                    len: hirsel_core_ir::CopyLen::Elements(size),
                    transfer: Transfer::Plain,
                },
                n,
            );
        }
        self.jump(done, &[], n);
        self.start(done);
        Some(self.pointer(out, n))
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
