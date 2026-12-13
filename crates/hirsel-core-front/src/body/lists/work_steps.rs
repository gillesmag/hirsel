use super::*;
use hirsel_core_ids::work_steps::Work;
use hirsel_core_ir::RtOp;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn source_step(&mut self, n: NodeId) {
        if self.steps_in_source && self.live() {
            let fail = self.fail_to(n);
            self.inst(Inst::Step { fail }, n);
        }
    }
    pub(in crate::body) fn complete_iteration(&mut self, n: NodeId) {
        self.source_step(n);
        if self.steps_in_source {
            self.inst(Inst::LoopIteration, n);
        }
    }
    pub(in crate::body) fn charge_work(
        &mut self,
        work: Work,
        units: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let u64_ = Ty::Scalar(Scalar::U64);
        let shift = self.konst(u64_, u64::from(work.shift), n)?;
        let weight = self.konst(u64_, work.weight, n)?;
        self.runtime_row(
            RtOp::WorkSteps,
            &[Arg::Value(units), Arg::Value(shift), Arg::Value(weight)],
            n,
        )?;
        Some(())
    }

    pub(in crate::body) fn charge_elements(
        &mut self,
        work: Work,
        item: TyId,
        count: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let size = self.layout_size(item, true, n)?;
        let (units, _) = self.list_arith(ArithOp::Mul, ArithMode::Saturating, count, size, n);
        self.charge_work(work, units, n)
    }
}
