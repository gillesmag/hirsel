//! The four `telemetry` sink rows (TEL-1). The capability selects nothing at the
//! row: the runtime writes to the executing unit's sink.
use super::*;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn telemetry(
        &mut self,
        f: usize,
        name: &str,
        types: &[TyId],
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<()> {
        if !self.live() {
            return None;
        }
        let word = |cx: &mut Self, i: usize| {
            let ty = cx.p.fns[f].params[i].ty;
            let (_, at) = cx.runtime_place(ty, vals[i], n)?;
            cx.net_read_field(ty, at, 0, n)
        };
        let (op, args) = match name {
            "emit" => {
                let name = word(self, 1)?;
                let [data, len] = self.telemetry_record(types[0], vals[2], n)?;
                (RtOp::TelemetryEmit, vec![name, data, len])
            }
            "open" => (RtOp::TelemetryOpen, vec![word(self, 1)?]),
            "close" => {
                let (span, name) = (word(self, 1)?, word(self, 2)?);
                let [data, len] = self.telemetry_record(types[0], vals[3], n)?;
                (RtOp::TelemetryClose, vec![span, name, data, len])
            }
            "add" => (RtOp::TelemetryAdd, vec![word(self, 1)?, vals[2]?]),
            _ => unreachable!("the builtin arity table names the telemetry rows"),
        };
        let args: Vec<_> = args.into_iter().map(Arg::Value).collect();
        self.runtime_row(op, &args, n)?;
        Some(())
    }

    /// The address and held size of a plain record.
    fn telemetry_record(
        &mut self,
        ty: TyId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<[ValueId; 2]> {
        let len = self.layout_size(ty, false, n)?;
        let (_, at) = self.runtime_place(ty, value, n)?;
        Some([self.pointer(at, n), len])
    }
}
