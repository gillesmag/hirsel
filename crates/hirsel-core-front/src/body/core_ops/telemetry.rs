//! The `telemetry` sink rows (TEL-1). The capability selects nothing at the row: a
//! write goes to the executing unit's sink, and a read names the sink it reads.
use super::*;

/// The most bytes a record's body holds (CAP-11); the runtime drops a longer one.
const RECORD_BYTES: u64 = 240;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn telemetry(
        &mut self,
        f: usize,
        name: &str,
        types: &[TyId],
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        if matches!(name, "emit" | "close") {
            self.telemetry_bound(types[0], n);
        }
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
            "attach" => {
                let mut bounds = Vec::with_capacity(6);
                for value in &vals[1..7] {
                    bounds.push((*value)?);
                }
                (RtOp::TelemetryAttach, bounds)
            }
            // The reader's buffer is a `mut` plain value: its address and held size.
            "drain" => {
                let len = self.layout_size(types[0], false, n)?;
                (RtOp::TelemetryDrain, vec![vals[1]?, vals[2]?, len])
            }
            "cell" => (RtOp::TelemetryCell, vec![vals[1]?, vals[2]?]),
            _ => unreachable!("the builtin arity table names the telemetry rows"),
        };
        let args: Vec<_> = args.into_iter().map(Arg::Value).collect();
        let results = self.runtime_row(op, &args, n)?;
        Some(matches!(name, "attach" | "drain" | "cell").then(|| results[0]))
    }

    /// CAP-11: a record's type is closed and holds at most [`RECORD_BYTES`].
    fn telemetry_bound(&mut self, ty: TyId, n: NodeId) {
        if has_param(&self.t, ty) {
            self.refuse(
                "CAP-11",
                n,
                "a telemetry record's type names a type parameter, so its size is not known here",
            );
            return;
        }
        let bytes = match self.rep(ty) {
            Ok(Rep::Scalar(Ty::Scalar(s))) => s.size(),
            Ok(Rep::Scalar(Ty::Vector(v))) => v.size(),
            Ok(Rep::Scalar(Ty::Ptr)) => hirsel_core_layout::POINTER,
            Ok(Rep::Place(id)) => self.e.size(id),
            // An empty record holds nothing; a type with no layout is reported where
            // its size is read.
            Ok(Rep::None) | Err(_) => 0,
        };
        if bytes > RECORD_BYTES {
            self.refuse(
                "CAP-11",
                n,
                format!("a telemetry record holds {bytes} bytes, past the limit of {RECORD_BYTES}"),
            );
        }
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
