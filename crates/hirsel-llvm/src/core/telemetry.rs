use super::*;
use hirsel_core_ids::native_import::*;

impl FunctionEmitter<'_> {
    pub(in crate::core) fn telemetry(&mut self, op: RtOp, args: &[Value]) -> Option<Vec<Value>> {
        let name = |v: &Value| arg(Type::I32, v.clone());
        let p = |v: &Value| ptr(v.clone());
        let u = |v: &Value| word(v.clone());
        Some(match op {
            RtOp::TelemetryEmit => self.native_call(
                hirsel_core_telemetry_emit,
                &[],
                &[name(&args[0]), p(&args[1]), u(&args[2])],
            ),
            RtOp::TelemetryOpen => {
                self.native_call(hirsel_core_telemetry_open, &[], &[u(&args[0])])
            }
            RtOp::TelemetryClose => self.native_call(
                hirsel_core_telemetry_close,
                &[],
                &[u(&args[0]), name(&args[1]), p(&args[2]), u(&args[3])],
            ),
            RtOp::TelemetryAdd => self.native_call(
                hirsel_core_telemetry_add,
                &[],
                &[name(&args[0]), u(&args[1])],
            ),
            RtOp::TelemetryDrain => self.native_call(
                hirsel_core_telemetry_drain,
                &[Ty::Scalar(Scalar::U64)],
                &[u(&args[0]), u(&args[1]), p(&args[2]), u(&args[3])],
            ),
            RtOp::TelemetryCell => self.native_call(
                hirsel_core_telemetry_cell,
                &[Ty::Scalar(Scalar::U64)],
                &[u(&args[0]), u(&args[1]), u(&args[2])],
            ),
            RtOp::ProfMark => self.native_call(
                hirsel_core_prof_mark,
                &[],
                &[
                    u(&args[0]),
                    u(&args[1]),
                    u(&args[2]),
                    u(&args[3]),
                    u(&args[4]),
                    u(&args[5]),
                    u(&args[6]),
                ],
            ),
            RtOp::ProfLink => self.native_call(
                hirsel_core_prof_link,
                &[],
                &[u(&args[0]), u(&args[1]), u(&args[2]), u(&args[3])],
            ),
            RtOp::ProfUnitState => self.native_call(
                hirsel_core_prof_unit_state,
                &[],
                &[u(&args[0]), u(&args[1]), u(&args[2]), u(&args[3])],
            ),
            RtOp::ProfCount => self.native_call(
                hirsel_core_prof_count,
                &[],
                &[u(&args[0]), u(&args[1]), u(&args[2]), u(&args[3])],
            ),
            _ => return None,
        })
    }
}
