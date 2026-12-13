pub fn select(
    module: &crate::Module,
    target: impl Into<hirsel_core_layout::BuildTarget>,
) -> std::borrow::Cow<'_, crate::Module> {
    use crate::{Inst, LayoutQuery, Terminator};
    let targeted = |i: &Inst| {
        matches!(
            i,
            Inst::LayoutConst {
                query: LayoutQuery::Target,
                ..
            }
        )
    };
    if !module
        .functions
        .iter()
        .filter_map(|f| f.body.as_ref())
        .any(|b| b.insts.iter().any(targeted))
    {
        return std::borrow::Cow::Borrowed(module);
    }
    let mut module = module.clone();
    let index = target.into().index() as u64;
    for body in module.functions.iter_mut().filter_map(|f| f.body.as_mut()) {
        let mut reads = std::collections::BTreeSet::new();
        for inst in &mut body.insts {
            if let Inst::LayoutConst {
                result,
                query: LayoutQuery::Target,
            } = *inst
            {
                reads.insert(result);
                *inst = Inst::Const {
                    result,
                    bits: index,
                };
            }
        }
        for term in &mut body.terminators {
            if let Terminator::Switch {
                value,
                arms,
                otherwise,
            } = *term
                && reads.contains(&value)
            {
                let arms = arms.get(&body.pools.arms).expect("switch arms are pooled");
                let chosen = arms
                    .iter()
                    .find(|a| a.value == index)
                    .map_or(otherwise, |a| a.edge);
                *term = Terminator::Jump(chosen);
            }
        }
    }
    std::borrow::Cow::Owned(module)
}

pub fn unsupported(module: &crate::Module, function: crate::FuncId) -> Option<String> {
    use crate::{Callee, Inst, Static};
    let body = module.functions[function.index()].body.as_ref()?;
    for block in &body.blocks {
        let start = block.insts.start as usize;
        let insts = block.insts.get(&body.insts)?;
        for (i, inst) in insts.iter().enumerate() {
            let Inst::Call { call } = *inst else { continue };
            let Callee::Direct(f) = body.calls[call.index()].callee else {
                continue;
            };
            let instance = &module.instances[module.functions[f.index()].instance.index()];
            if !instance.definition.is_core("target.unsupported") {
                continue;
            }
            let anchor = body.inst_anchors[start + i];
            let why = insts[..i]
                .iter()
                .zip(&body.inst_anchors[start..start + i])
                .rev()
                .find_map(|(inst, at)| match (inst, *at == anchor) {
                    (Inst::ReadStatic { data, .. }, true) => Some(*data),
                    _ => None,
                })
                .and_then(|data| match &module.statics[data.index()] {
                    Static::Bytes { bytes, .. } => {
                        Some(String::from_utf8_lossy(bytes).into_owned())
                    }
                    Static::Aggregate { .. } | Static::Computed { .. } => None,
                });
            return Some(why.unwrap_or_default());
        }
    }
    None
}
