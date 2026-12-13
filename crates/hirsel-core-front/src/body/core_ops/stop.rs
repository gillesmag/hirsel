//! Kernels that end the current path: `core.fail_causes` and the contained-import
//! stops `foreign.guest_exit` and `foreign.guest_trap` (FFI-12).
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
                // `vals[0]` is the GuestMemory place; the engine finds the
                // stopping invocation from the context, so only the code passes.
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
