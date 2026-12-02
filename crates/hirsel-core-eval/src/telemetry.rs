use hirsel_core_ir::RtOp;

/// The results of a telemetry row. The evaluator has no sink region: each write row is
/// the unconfigured return, and every read is empty.
pub(super) fn unhosted(op: RtOp) -> Option<Vec<u64>> {
    Some(match op {
        RtOp::TelemetryEmit | RtOp::TelemetryOpen | RtOp::TelemetryClose | RtOp::TelemetryAdd => {
            vec![]
        }
        RtOp::TelemetryDrain | RtOp::TelemetryCell => vec![0],
        _ => return None,
    })
}
