use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn runtime_scram(
        &mut self,
        op: HostOp,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u = Ty::Scalar(Scalar::U64);
        let k = Ty::Scalar(Scalar::U8);
        let mut args = vec![Arg::Value(self.runtime_key(vals[0]?, n))];
        let send = op == HostOp::ScramSha256;
        let before_until = if send { 6 } else { vals.len() };
        for (i, &value) in vals.iter().enumerate().take(before_until).skip(1) {
            // The SCRAM exchange's `s` is a `Secret` carrier (TLS-5).
            args.push(Arg::Value(if send && i == 1 {
                self.runtime_key(value?, n)
            } else {
                value?
            }));
        }
        if send {
            let until = self.net_until(self.p.fns[f].params[6].ty, vals[6]?, n)?;
            args.extend(until.map(Arg::Value));
        }
        if op == HostOp::ScramVerify {
            self.consume(vals[0], n);
        }
        let [value, error, code, written] = self.runtime_row(RtOp::Host(op), &args, n)?;
        if op == HostOp::ScramVerify {
            return self.runtime_nonzero(u, value, n);
        }
        if send {
            let maximum = self.konst(k, 5, n)?;
            let valid = self.test(CompareOp::Le, error, maximum, n);
            self.raise_unless(valid, value, written, n);
        }
        let ok = self.runtime_compare(k, error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                {
                    cx.runtime_store(at, &[], u, value, n);
                }
            },
            |cx, to, ty| {
                let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                else {
                    return;
                };
                let join = cx.new_block(&[]);
                let last = if send { 4 } else { 3 };
                for case in 0..last {
                    let on = cx
                        .runtime_compare(k, error, u64::from(case + 1), n)
                        .unwrap();
                    let yes = cx.new_block(&[]);
                    let no = cx.new_block(&[]);
                    cx.runtime_branch(on, yes, no, n);
                    cx.start(yes);
                    cx.inst(Inst::SetCase { address: at, case }, n);
                    cx.jump(join, &[], n);
                    cx.start(no);
                }
                cx.inst(
                    Inst::SetCase {
                        address: at,
                        case: last,
                    },
                    n,
                );
                if send && let Some((net_ty, net)) = cx.net_case_field(ty, at, 4, 0, n) {
                    let tag = cx.value(k);
                    cx.inst(
                        Inst::Convert {
                            result: tag,
                            flag: None,
                            operand: written,
                            mode: ConvertMode::Truncate,
                        },
                        n,
                    );
                    cx.runtime_net_error(net, net_ty, tag, code, n);
                }
                cx.jump(join, &[], n);
                cx.start(join);
            },
        )
    }
}
