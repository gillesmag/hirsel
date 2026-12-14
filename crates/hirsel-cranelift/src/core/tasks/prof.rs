use super::*;

impl Function<'_, '_, '_> {
    pub(super) fn prof_join(&mut self, op: RtOp, args: &[Value]) -> Result<usize> {
        match op {
            RtOp::ProfMark => {
                self.c_call(
                    hirsel_core_prof_mark,
                    &[U, U, U, U, U, U, U],
                    &[],
                    &args[..7],
                )?;
            }
            RtOp::ProfLink => {
                self.c_call(hirsel_core_prof_link, &[U, U, U, U], &[], &args[..4])?;
            }
            RtOp::ProfUnitState => {
                self.c_call(hirsel_core_prof_unit_state, &[U, U, U, U], &[], &args[..4])?;
            }
            RtOp::ProfCount => {
                self.c_call(hirsel_core_prof_count, &[U, U, U, U], &[], &args[..4])?;
            }
            _ => unreachable!("only profiling join marker rows"),
        }
        Ok(0)
    }
}
