use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn stop(
        &mut self,
        kernel: Kernel,
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<ValueId> {
        if self.live() {
            match kernel {
                Kernel::FailCauses => {
                    let head = self.runtime_take_handle(vals[0]?, n);
                    self.consume(vals[0], n);
                    self.runtime_row(RtOp::FailCauses, &[Arg::Value(head)], n)?;
                }
                Kernel::GuestExit => {
                    self.runtime_row(RtOp::GuestExit, &[Arg::Value(vals[1]?)], n)?;
                }
                _ => {
                    self.runtime_row(RtOp::GuestTrap, &[], n)?;
                }
            }
            self.end(Terminator::Unreachable, Some(n));
        }
        None
    }
}
