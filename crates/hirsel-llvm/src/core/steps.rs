//! Exact step batching. A reservation covers the bound and the current slice.
//! Fast copies refund their unexecuted suffix; short windows keep checked work.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
mod neutral_runtime;
mod regions;
mod window;
use neutral_runtime::neutral_runtime;
pub(super) use regions::{Region, batch};

fn next(body: &Body, block: usize) -> Option<Vec<usize>> {
    let edge = |e: EdgeId| body.edges[e.index()].target.index();
    Some(match &body.terminators[block] {
        Terminator::Jump(e) => vec![edge(*e)],
        Terminator::Branch { yes, no, .. } => vec![edge(*yes), edge(*no)],
        _ => return None,
    })
}
/// Whether `f`'s ABI is scalar: no destination and only scalar parameters and results.
pub(super) fn read_by_callers(module: &Module, f: FuncId) -> bool {
    let signature = &module.signatures[module.functions[f.index()].signature.index()];
    signature.dest.is_none()
        && signature
            .params
            .iter()
            .all(|p| matches!(p, Param::Value(Ty::Scalar(_))))
        && signature.results.iter().all(|t| matches!(t, Ty::Scalar(_)))
}
fn inert_field(
    module: &Module,
    field: &hirsel_core_layout::FieldTy,
    seen: &mut BTreeSet<usize>,
) -> bool {
    use hirsel_core_layout::FieldTy::*;
    match field {
        Inline(t) => inert_drop(module, t.index(), seen),
        Seq(e) | Columns(e) | Array(e, _) => inert_field(module, e, seen),
        Map(_, _) | Box(_) => false,
        // Counted payloads are shareable; their cleanup runs no user code.
        Rc(_) | Arc(_) => true,
        OwnFn | Handle(_) => false,
        _ => true,
    }
}
fn inert_drop(module: &Module, ty: usize, seen: &mut BTreeSet<usize>) -> bool {
    if !seen.insert(ty) {
        return true;
    }
    let shape = &module.types[ty];
    if shape.finalizer.is_some() {
        return false;
    }
    match &shape.body {
        hirsel_core_layout::Body::Record(fs) => fs.iter().all(|f| inert_field(module, &f.ty, seen)),
        hirsel_core_layout::Body::Variant(cs) => cs
            .iter()
            .flat_map(|c| &c.fields)
            .all(|f| inert_field(module, &f.ty, seen)),
    }
}
pub(super) fn neutral_inst(module: &Module, body: &Body, inst: &Inst, neutral: &[bool]) -> bool {
    match *inst {
        Inst::Step { .. } => false,
        Inst::Drop { ty, .. } => inert_drop(module, ty.index(), &mut BTreeSet::new()),
        Inst::Call { call } => match body.calls[call.index()].callee {
            Callee::Direct(f) => neutral[f.index()],
            Callee::Runtime(op) => neutral_runtime(op),
            Callee::Indirect(_) | Callee::PackExport(_) => false,
        },
        _ => true,
    }
}
pub(super) fn neutral_functions(
    module: &Module,
    program: Option<&BTreeSet<hirsel_core_ids::ContentHash>>,
) -> Vec<bool> {
    let mut neutral = module
        .functions
        .iter()
        .enumerate()
        .map(|(i, _)| {
            program.is_some_and(|known| known.contains(&module.code_identity(FuncId(i as u32))))
        })
        .collect::<Vec<_>>();
    loop {
        let mut changed = false;
        for (i, f) in module.functions.iter().enumerate() {
            if !neutral[i]
                && f.body.as_ref().is_some_and(|b| {
                    b.insts
                        .iter()
                        .all(|inst| neutral_inst(module, b, inst, &neutral))
                })
            {
                neutral[i] = true;
                changed = true;
            }
        }
        if !changed {
            return neutral;
        }
    }
}
#[cfg(hirsel_lazy_core)]
pub(super) fn program_neutral(modules: &[&Module]) -> BTreeSet<hirsel_core_ids::ContentHash> {
    let mut known = BTreeSet::new();
    loop {
        let before = known.len();
        for module in modules {
            let neutral = neutral_functions(module, Some(&known));
            for (i, accepted) in neutral.iter().enumerate() {
                if *accepted {
                    known.insert(module.code_identity(FuncId(i as u32)));
                }
            }
        }
        if known.len() == before {
            return known;
        }
    }
}
fn region_inst(module: &Module, body: &Body, inst: &Inst, neutral: &[bool]) -> bool {
    matches!(inst, Inst::Step { .. }) || neutral_inst(module, body, inst, neutral)
}

#[derive(Clone, Copy)]
pub(super) struct Window {
    spent: Local,
    charged: Local,
}
#[derive(Clone)]
pub(super) enum Precharge {
    Window { spent: Value, charged: Value },
    Group { remaining: u64 },
}
impl FunctionEmitter<'_> {
    pub(super) fn step_window(&mut self) -> Window {
        let mut slot = || {
            let p = self.fresh();
            self.sink.alloca(p, &Type::I64, 8);
            p
        };
        Window {
            spent: slot(),
            charged: slot(),
        }
    }
    fn reserve_progress(&mut self, window: Window, charge: &Value) {
        self.store(&Type::I64, &int(0), &Value::Local(window.spent), 8);
        self.store(&Type::I64, charge, &Value::Local(window.charged), 8);
    }
    pub(super) fn step_refund(&mut self) {
        let refund = match self.precharge.clone() {
            None => return,
            Some(Precharge::Group { remaining: 0 }) => return,
            Some(Precharge::Group { remaining }) => int(remaining),
            Some(Precharge::Window { spent, charged }) => {
                let spent = self.load(&Type::I64, &spent, 8);
                let charged = self.load(&Type::I64, &charged, 8);
                self.bin(Binary::Sub, &Type::I64, &charged, &spent)
            }
        };
        let counter = self.step_counter();
        let left = self.load_steps(&counter);
        let left = self.bin(Binary::Add, &Type::I64, &left, &refund);
        self.store_steps(&left, &counter);
    }
    pub(super) fn prepaid_step(&mut self) -> bool {
        match self.precharge.clone() {
            None => return false,
            Some(Precharge::Group { remaining }) => {
                self.precharge = Some(Precharge::Group {
                    remaining: remaining - 1,
                });
            }
            Some(Precharge::Window { spent, .. }) => {
                let old = self.load(&Type::I64, &spent, 8);
                let next = self.bin(Binary::Add, &Type::I64, &old, &int(1));
                self.store(&Type::I64, &next, &spent, 8);
            }
        }
        true
    }
}
impl FunctionEmitter<'_> {
    pub(super) fn step_label(&self, block: usize) -> Label {
        self.step_labels
            .get(&block)
            .copied()
            .unwrap_or_else(|| Label::block(block))
    }
}
#[derive(Clone, Copy)]
pub(super) struct Group {
    pub start: usize,
    pub end: usize,
    cost: u64,
}
pub(super) fn groups(
    module: &Module,
    body: &Body,
    neutral: &[bool],
    range: PoolRange<Inst>,
) -> BTreeMap<usize, Group> {
    let insts = range.get(&body.insts).unwrap();
    let mut groups = BTreeMap::new();
    let mut at = 0;
    while at < insts.len() {
        if !matches!(insts[at], Inst::Step { .. }) {
            at += 1;
            continue;
        }
        let start = at;
        let mut end = at + 1;
        let mut cost = 1;
        at += 1;
        while at < insts.len() && region_inst(module, body, &insts[at], neutral) {
            if matches!(insts[at], Inst::Step { .. }) {
                cost += 1;
                end = at + 1;
            }
            at += 1;
        }
        if cost > 1 {
            let start = range.start as usize + start;
            let end = range.start as usize + end;
            groups.insert(start, Group { start, end, cost });
        }
    }
    groups
}
impl FunctionEmitter<'_> {
    pub(super) fn step_effect_group(
        &mut self,
        group: Group,
        location: impl Fn(Option<Anchor>) -> Option<usize>,
    ) -> Result<()> {
        let counter = self.step_counter();
        let before = self.load_steps(&counter);
        let enough = self.cmp(Predicate::Sgt, &Type::I64, &before, &int(group.cost));
        let n = self.counter();
        let fast = Label::new("step_effect_fast", n);
        let checked = Label::new("step_effect_checked", n);
        let ready = Label::new("step_effect_ready", n);
        self.likely(&enough, fast, checked);
        self.block(fast);
        let after = self.bin(Binary::Sub, &Type::I64, &before, &int(group.cost));
        self.store_steps(&after, &counter);
        // Both copies start with the same slots live.
        let live = self.live.clone();
        for prepaid in [true, false] {
            self.live = live.clone();
            self.precharge = prepaid.then_some(Precharge::Group {
                remaining: group.cost,
            });
            for index in group.start..group.end {
                let inst = &self.body.insts[index];
                self.debug_location = location(self.body.inst_anchors[index]);
                if !matches!(inst, Inst::Const { .. }) {
                    self.inst(inst, index)?;
                }
            }
            self.precharge = None;
            self.br(ready);
            if prepaid {
                self.block(checked);
            }
        }
        self.block(ready);
        Ok(())
    }
}
