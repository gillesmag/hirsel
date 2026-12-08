use super::RtOp;

impl RtOp {
    pub fn binding_operation(self) -> Option<hirsel_core_ids::binding::BindingOperation> {
        use hirsel_core_ids::binding::BindingOperation;
        Some(match self {
            RtOp::RunnerCompute { .. } => BindingOperation::Compute,
            RtOp::RunnerGranted { .. } => BindingOperation::Granted,
            RtOp::RunnerTransactLocal { .. } => BindingOperation::TransactLocal,
            RtOp::RunnerTransactServe { .. } => BindingOperation::TransactServe,
            RtOp::RunnerTransactResume { .. } => BindingOperation::TransactResume,
            RtOp::RunnerTransactTrigger { .. } => BindingOperation::TransactTrigger,
            RtOp::RunnerTransactAttempt { .. } => BindingOperation::TransactAttempt,
            RtOp::RunnerQuery { .. } => BindingOperation::Query,
            RtOp::RunnerFencedAttempt { .. } => BindingOperation::FencedAttempt,
            _ => return None,
        })
    }
}
