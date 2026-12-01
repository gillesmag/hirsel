use hirsel_core_ir::RtOp;

/// The results of a telemetry row. The evaluator attaches no sink: each write row is
/// the unconfigured return, attach is refused memory (2), and every read is empty.
pub(super) fn unhosted(op: RtOp) -> Option<Vec<u64>> {
    Some(match op {
        RtOp::TelemetryEmit | RtOp::TelemetryOpen | RtOp::TelemetryClose | RtOp::TelemetryAdd => {
            vec![]
        }
        RtOp::TelemetryAttach => vec![2],
        RtOp::TelemetryDrain | RtOp::TelemetryCell => vec![0],
        _ => return None,
    })
}
