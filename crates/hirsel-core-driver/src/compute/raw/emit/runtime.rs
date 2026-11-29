use super::*;

impl Code<'_> {
    pub(super) fn runtime(
        &mut self,
        op: RtOp,
        args: &[Arg],
        results: &[ValueId],
        fail: Option<BlockId>,
        site: &str,
    ) -> Result<()> {
        let arg = |i: usize| match args[i] {
            Arg::Address(ptr) => a(ptr),
            Arg::Value(id) => v(id),
        };
        let mut result =
            |i, expr: String| writeln!(self.out, "{} = {expr};", v(results[i])).unwrap();
        match op {
            RtOp::IsolateEnter => {
                result(0, format!("isolate_enter(&{})", v(results[1])));
                writeln!(self.out, "if (stopped()) return;").unwrap();
            }
            RtOp::IsolateLeave => writeln!(self.out, "close_isolation(0);").unwrap(),
            RtOp::IsolateCatch => {
                result(0, "isolate_catch()".into());
                writeln!(self.out, "if (!{}) {{ {} }}", v(results[0]), failure(fail)).unwrap();
            }
            RtOp::CauseValue => result(0, arg(0)),
            RtOp::CauseNext => result(
                0,
                format!("(uintptr_t)((Cell *)(uintptr_t){})->next", arg(0)),
            ),
            RtOp::StepEnter => {
                result(0, format!("enter_steps({})", arg(0)));
                writeln!(self.out, "if (stopped()) return;").unwrap();
            }
            RtOp::StepLeave => writeln!(self.out, "leave_steps();").unwrap(),
            RtOp::StepCatch => result(0, "catch_steps()".into()),
            RtOp::WorkSteps => writeln!(
                self.out,
                "if (!work_steps({}, {}, {}, {site})) {{ {} }}",
                arg(0),
                arg(1),
                arg(2),
                failure(fail)
            )
            .unwrap(),
            RtOp::ZeroBytes => writeln!(self.out,"if (!fits({},{})) {{ invocation.status=2; return; }} if ({}) __builtin_memset((void *)(uintptr_t){},0,{});",arg(1),arg(2),arg(2),arg(1),arg(2)).unwrap(),
            RtOp::StaticString => {
                result(0, arg(0));
                result(1, "0".into());
            }
            RtOp::StaticFrozen => {
                result(0, arg(0));
                result(1, arg(1));
            }
            RtOp::ShareStaticFrozen => result(
                0,
                format!(
                    "{} == {}ull",
                    arg(0),
                    hirsel_core_layout::FROZEN_STATIC_UNCHARGED
                ),
            ),
            RtOp::ByteCapacity { .. } => result(0, arg(0)),
            RtOp::ResourceOrigin { .. } | RtOp::DropStaticStrings | RtOp::ReleaseStaticBytes => {}
            _ => {
                return Err(io::Error::other(format!(
                    "unavailable compute runtime symbol {op:?}"
                )));
            }
        }
        Ok(())
    }
}
