use hirsel_core_ir::RtOp;

pub(super) fn unhosted(op: RtOp) -> Option<Vec<u64>> {
    Some(match op {
        RtOp::TelemetryEmit
        | RtOp::TelemetryOpen
        | RtOp::TelemetryClose
        | RtOp::TelemetryAdd
        | RtOp::ProfMark
        | RtOp::ProfLink
        | RtOp::ProfUnitState
        | RtOp::ProfCount => {
            vec![]
        }
        RtOp::TelemetryDrain | RtOp::TelemetryCell => vec![0],
        _ => return None,
    })
}
