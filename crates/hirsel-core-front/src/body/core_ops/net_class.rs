use super::*;

/// `core.net.AddressClass`'s case count: `hirsel_core_net::AddressClass`'s order.
const CLASSES: u32 = 17;

impl Cx<'_, '_, '_> {
    /// `net.class(ip)` (NET-18): the run time's table answers the case number.
    pub(super) fn runtime_net_class(
        &mut self,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let ty = self.p.fns[f].params[0].ty;
        let (_, at) = self.runtime_place(ty, vals[0], n)?;
        let args = self.net_ip(at, n)?.map(Arg::Value);
        let [class, ..] = self.runtime_row(RtOp::Host(HostOp::NetClass), &args, n)?;
        let id = self.runtime_type(result, n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let join = self.new_block(&[]);
        for case in 0..CLASSES - 1 {
            let on = self.runtime_compare(Ty::Scalar(Scalar::U64), class, u64::from(case), n)?;
            let yes = self.new_block(&[]);
            let no = self.new_block(&[]);
            self.runtime_branch(on, yes, no, n);
            self.start(yes);
            self.inst(Inst::SetCase { address: to, case }, n);
            self.jump(join, &[], n);
            self.start(no);
        }
        self.inst(
            Inst::SetCase {
                address: to,
                case: CLASSES - 1,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }

    /// `net.denials(n)` (NET-18): the provider's refusal counts, `not_public`
    /// in the outcome's value and `own_address` in its written count.
    pub(super) fn runtime_net_denials(
        &mut self,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u = Ty::Scalar(Scalar::U64);
        let missing = self.new_slot(PlaceTy::Value(u), n);
        let ptr = self.pointer(missing, n);
        let row = self.runtime_outputs::<8>(
            RtOp::Host(HostOp::NetDenials),
            &[Arg::Value(vals[0]?), Arg::Value(ptr)],
            n,
        )?;
        let id = self.runtime_type(result, n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        self.runtime_store(to, &[Step::Field(0)], u, row[0], n);
        self.runtime_store(to, &[Step::Field(1)], u, row[3], n);
        let count = self.read_bits(missing, u, n);
        self.runtime_store(to, &[Step::Field(2)], u, count, n);
        let (last_ty, last) = self.net_field(result, to, 3, n)?;
        let join = self.new_block(&[]);
        let absent = self.new_block(&[]);
        let present = self.new_block(&[]);
        let empty = self.runtime_compare(Ty::Scalar(Scalar::U32), row[2], 0, n)?;
        self.runtime_branch(empty, absent, present, n);
        self.start(absent);
        self.inst(
            Inst::SetCase {
                address: last,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(present);
        self.inst(
            Inst::SetCase {
                address: last,
                case: 1,
            },
            n,
        );
        let TyKind::Adt(_, types) = self.t.kind(last_ty) else {
            return None;
        };
        let miss_ty = types[0];
        let miss =
            self.runtime_field(last, &[Step::CaseField { case: 1, field: 0 }], miss_ty, n)?;
        let (_, dir) = self.net_field(miss_ty, miss, 0, n)?;
        let (addr_ty, addr) = self.net_field(miss_ty, miss, 1, n)?;
        self.net_store_address(addr, addr_ty, &row[4..], n);
        for case in 0..3 {
            let on =
                self.runtime_compare(Ty::Scalar(Scalar::U32), row[2], u64::from(case + 1), n)?;
            let yes = self.new_block(&[]);
            let no = self.new_block(&[]);
            self.runtime_branch(on, yes, no, n);
            self.start(yes);
            self.inst(Inst::SetCase { address: dir, case }, n);
            self.jump(join, &[], n);
            self.start(no);
        }
        self.inst(
            Inst::SetCase {
                address: dir,
                case: 3,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }
}
