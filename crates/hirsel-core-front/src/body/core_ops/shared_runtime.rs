use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// The net operations lowered apart from `runtime_net`'s common shape.
    pub(super) fn runtime_net_apart(
        &mut self,
        op: HostOp,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        Some(match op {
            HostOp::SharedReceive
            | HostOp::SharedAdd
            | HostOp::SharedRemove
            | HostOp::SharedTake
            | HostOp::SharedAddWriter
            | HostOp::SharedRemoveWriter
            | HostOp::SharedSend
            | HostOp::SharedCommit
            | HostOp::SharedWritable
            | HostOp::SharedWatch
            | HostOp::SharedReserve
            | HostOp::SharedCredit
            | HostOp::SharedAddCredit
            | HostOp::SharedForget => self.runtime_shared(op, vals, result, n),
            HostOp::NetClass => self.runtime_net_class(f, vals, result, n),
            HostOp::NetDenials => self.runtime_net_denials(vals, result, n),
            _ => return None,
        })
    }

    /// NET-20: the shared receive's non-waiting operations.
    fn runtime_shared(
        &mut self,
        op: HostOp,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u = Ty::Scalar(Scalar::U64);
        let operands = match op {
            // The sender is borrowed; the run time keeps its own.
            HostOp::SharedReceive => vec![self.runtime_handle(vals[0]?, n), vals[1]?],
            HostOp::SharedAdd | HostOp::SharedAddWriter | HostOp::SharedAddCredit => {
                let mut operands = vec![
                    self.runtime_key(vals[0]?, n),
                    self.runtime_key(vals[1]?, n),
                    vals[2]?,
                ];
                if op == HostOp::SharedAddCredit {
                    operands.push(vals[3]?);
                }
                // The half is consumed on every edge: a refused one is closed.
                self.consume(vals[1], n);
                operands
            }
            HostOp::SharedRemove
            | HostOp::SharedRemoveWriter
            | HostOp::SharedTake
            | HostOp::SharedForget => {
                vec![self.runtime_key(vals[0]?, n), vals[1]?]
            }
            // The bytes are borrowed for the call: the run time keeps none.
            HostOp::SharedSend | HostOp::SharedCommit => {
                vec![self.runtime_key(vals[0]?, n), vals[1]?, vals[2]?, vals[3]?]
            }
            HostOp::SharedCredit => vec![self.runtime_key(vals[0]?, n), vals[1]?, vals[2]?],
            HostOp::SharedWritable => vec![self.runtime_key(vals[0]?, n)],
            // The inbox or client is borrowed for the call.
            HostOp::SharedWatch => vec![
                self.runtime_key(vals[0]?, n),
                self.runtime_handle(vals[1]?, n),
                vals[2]?,
            ],
            HostOp::SharedReserve => vec![
                self.runtime_key(vals[0]?, n),
                self.runtime_handle(vals[1]?, n),
                vals[2]?,
                vals[3]?,
            ],
            _ => unreachable!(),
        };
        let args = operands.into_iter().map(Arg::Value).collect::<Vec<_>>();
        let values = self.runtime_outputs::<8>(RtOp::Host(op), &args, n)?;
        let (value, error, code, written) = (values[0], values[1], values[2], values[3]);
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                let Some(payload) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                else {
                    return;
                };
                match op {
                    HostOp::SharedReceive | HostOp::SharedSend => {
                        cx.runtime_store(payload, &[], u, value, n);
                    }
                    HostOp::SharedTake | HostOp::SharedWritable => {
                        cx.runtime_store(payload, &[Step::Field(0)], u, value, n);
                        cx.runtime_store(payload, &[Step::Field(1)], u, written, n);
                    }
                    _ => {}
                }
            },
            |cx, to, ty| {
                if let Some(payload) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(payload, ty, error, code, n);
                }
            },
        )
    }
}
