//! `foreign.guest_exit` and `foreign.guest_trap` call the engine's guest-stop
//! entries by name; a stop always fails the import (FFI-12).
use super::*;
use hirsel_core_layout::abi_layout::contained_v3::{GUEST_EXIT_SYMBOL, GUEST_TRAP_SYMBOL};

impl Function<'_, '_, '_> {
    pub(super) fn guest_stop(
        &mut self,
        op: RtOp,
        code: Value,
        fail: Option<BlockId>,
    ) -> Result<usize> {
        let (name, params, args): (_, &[Ty], &[Value]) = match op {
            RtOp::GuestExit => (GUEST_EXIT_SYMBOL, &[P, W], &[self.context, code]),
            _ => (GUEST_TRAP_SYMBOL, &[P], &[self.context]),
        };
        let status =
            self.calls
                .c_named(self.object, &mut self.b, name, None, params, &[K], args)?[0];
        self.call_failure(status, fail)?;
        Ok(0)
    }
}
