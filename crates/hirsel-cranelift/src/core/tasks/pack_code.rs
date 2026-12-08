//! PACK-14 runtime row emission for Cranelift.
use super::*;

impl Function<'_, '_, '_> {
    pub(super) fn pack_code_op(
        &mut self,
        op: RtOp,
        call: &CallSite,
        inputs: usize,
        args: &[Value],
        outputs: &mut [Value],
    ) -> Result<usize> {
        Ok(match op {
            RtOp::LaunchTarget { .. }
            | RtOp::ServingFields { .. }
            | RtOp::PrepareFields { .. }
            | RtOp::ClassInstallFields { .. } => {
                let symbol = if matches!(op, RtOp::PrepareFields { .. }) {
                    hirsel_core_prepare_fields
                } else if matches!(op, RtOp::ClassInstallFields { .. }) {
                    hirsel_core_class_install_fields
                } else if matches!(op, RtOp::ServingFields { .. }) {
                    hirsel_core_serving_fields
                } else {
                    hirsel_core_launch_target
                };
                self.c_call(symbol, &[P, P], &[], &[self.context, args[0]])?;
                0
            }
            RtOp::InstalledBindings { output } => {
                let hash = self.input.abi_closure(output).hash.0;
                let mut operands = vec![self.context, args[0], args[1]];
                operands.extend(
                    hash.as_chunks::<8>()
                        .0
                        .iter()
                        .map(|bytes| self.b.ins().iconst(types::I64, i64::from_le_bytes(*bytes))),
                );
                let status = self.c_call(
                    hirsel_core_installed_bindings,
                    &[P, P, U, U, U, U, U],
                    &[K],
                    &operands,
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::AdoptBindings { .. } => {
                let status = self.c_call(
                    hirsel_core_adopt_bindings,
                    &[P, P, U, U],
                    &[K],
                    &[self.context, args[0], args[1], args[2]],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::ReleaseBindings => {
                self.c_call(
                    hirsel_core_release_bindings,
                    &[P, U],
                    &[],
                    &[self.context, args[0]],
                )?;
                0
            }
            RtOp::RunnerCompute { .. }
            | RtOp::RunnerGranted { .. }
            | RtOp::RunnerQuery { .. }
            | RtOp::RunnerTransactLocal { .. }
            | RtOp::RunnerTransactServe { .. }
            | RtOp::RunnerTransactResume { .. }
            | RtOp::RunnerTransactTrigger { .. }
            | RtOp::RunnerTransactAttempt { .. }
            | RtOp::RunnerFencedAttempt { .. } => {
                let operation = op.binding_operation().unwrap();
                let abi = [P, P, U, U, P, P, P];
                let arguments = [
                    self.context,
                    args[0],
                    args[1],
                    args[2],
                    args[3],
                    args[4],
                    args[5],
                ];
                let n = inputs + 1;
                let status = self.c_call(operation.symbol(), &abi[..n], &[K], &arguments[..n])?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::IngressRight | RtOp::SeatRight => {
                let symbol = match op {
                    RtOp::IngressRight => hirsel_core_ingress_right,
                    RtOp::SeatRight => hirsel_core_seat_right,
                    _ => unreachable!(
                        "the enclosing arm selected one of the two launch privilege operations"
                    ),
                };
                outputs[0] =
                    self.c_call(symbol, &[P, U, U], &[U], &[self.context, args[0], args[1]])?[0];
                1
            }
            RtOp::FrontSession | RtOp::LifecycleSession | RtOp::StartupScratch => {
                let symbol = match op {
                    RtOp::FrontSession => hirsel_core_front_session,
                    RtOp::LifecycleSession => hirsel_core_lifecycle_session,
                    RtOp::StartupScratch => hirsel_core_startup_scratch,
                    _ => unreachable!("the enclosing arm selected a startup or session operation"),
                };
                outputs[0] = self.c_call(symbol, &[P], &[U], &[self.context])?[0];
                1
            }
            RtOp::CodeBind => {
                outputs[0] = self.c_call(hirsel_core_code_bind, &[P], &[P], &[args[0]])?[0];
                1
            }
            RtOp::CodeLoad => {
                outputs[0] = self.c_call(
                    hirsel_core_code_load,
                    &[U, P, P, P, K, P, P, P],
                    &[K],
                    &args[..8],
                )?[0];
                1
            }
            RtOp::CodeShare => {
                outputs[0] = self.c_call(hirsel_core_code_share, &[P], &[P], &[args[0]])?[0];
                1
            }
            RtOp::CodeSlotNew => {
                outputs[0] = self.c_call(hirsel_core_code_slot_new, &[U], &[P], &[args[0]])?[0];
                1
            }
            RtOp::CodeActivate => {
                outputs[0] =
                    self.c_call(hirsel_core_code_activate, &[P, U, P, P], &[K], &args[..4])?[0];
                1
            }
            RtOp::CodeDispatchBegin => {
                outputs[0] = self.c_call(
                    hirsel_core_code_dispatch_begin,
                    &[P, P],
                    &[P],
                    &[args[0], args[1]],
                )?[0];
                1
            }
            RtOp::CodeDispatchEnd => {
                self.c_call(hirsel_core_code_dispatch_end, &[U], &[], &[args[0]])?;
                0
            }
            RtOp::CodeIdentity => {
                self.c_call(hirsel_core_code_identity, &[P, P], &[], &[args[0], args[1]])?;
                0
            }
            RtOp::CodeRevision => {
                outputs[0] = self.c_call(
                    hirsel_core_code_revision,
                    &[P, P],
                    &[K],
                    &[args[0], args[1]],
                )?[0];
                1
            }
            _ => unreachable!("non-code RtOp passed to pack_code_op"),
        })
    }
}
