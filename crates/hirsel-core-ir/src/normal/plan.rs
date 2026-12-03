use super::*;

/// The producer rows reached by the normal-form planner, before renumbering.
pub struct RetainedReach<'m>(ModuleOrder<'m>);

impl<'m> RetainedReach<'m> {
    /// Visit each live definition with its reachable blocks in canonical order.
    pub fn visit(
        module: &'m Module,
        root: FuncId,
        mut body: impl FnMut(FuncId, &Body, &[usize]),
    ) -> Self {
        Self(plan_metered(module, root, None, |id, order| {
            if let Some(order) = order {
                body(id, order.body, &order.blocks.order);
            }
        }))
    }

    pub fn external_functions(&self) -> impl Iterator<Item = FuncId> + '_ {
        self.0.external_functions()
    }

    pub fn layouts(&self) -> impl Iterator<Item = TypeId> + '_ {
        self.0.layouts.order.iter().map(|&ty| TypeId(ty as u32))
    }

    pub fn finalizers(&self) -> impl Iterator<Item = FuncId> + '_ {
        self.0
            .types
            .numbers
            .order
            .iter()
            .filter_map(|&ty| self.0.module.types[ty].finalizer.map(|f| FuncId(f.0)))
    }
}

impl ModuleOrder<'_> {
    pub(super) fn external_functions(&self) -> impl Iterator<Item = FuncId> + '_ {
        self.functions.order.iter().filter_map(|&row| {
            (self.live_functions[row] && self.module.functions[row].body.is_none())
                .then_some(FuncId(row as u32))
        })
    }
}

pub(super) fn plan_metered<'m>(
    module: &'m Module,
    root: FuncId,
    meter: Option<&'m PlanMeter<'m>>,
    mut visit: impl FnMut(FuncId, Option<BodyOrder<'m>>),
) -> ModuleOrder<'m> {
    let mut order = ModuleOrder::metered(module, meter);
    order.planning = true;
    order.function(root.index());
    let mut next = 0;
    let mut layouts_walked = 0;
    loop {
        while let Some(&row) = order.functions.order.get(next) {
            let body = module.functions[row]
                .body
                .as_ref()
                .map(|body| BodyOrder::metered(body, meter));
            let (_, body) = write_function(&mut order, row, body);
            visit(FuncId(row as u32), body);
            next += 1;
        }
        let mut finalizers = Vec::new();
        for &ty in &order.layouts.order[layouts_walked..] {
            if let Some(f) = module.types[ty].finalizer
                && !order.live_functions[f.0 as usize]
                && reserve(meter, &mut finalizers, 1)
                && let Some(hash) = planned_closure(module, TypeId(ty as u32), meter)
            {
                finalizers.push((hash, finalizers.len(), f));
            }
        }
        layouts_walked = order.layouts.order.len();
        if finalizers.is_empty() {
            break;
        }
        finalizers.sort_unstable_by_key(|&(hash, order, _)| (hash, order));
        for (_, _, f) in finalizers {
            order.function(f.0 as usize);
        }
    }
    let mut compact_types = Vec::new();
    for ty in order
        .functions
        .order
        .iter()
        .filter_map(|&row| module.functions[row].body.as_ref())
        .flat_map(|body| body.compact_roots.iter().map(|root| root.ty))
    {
        if reserve(meter, &mut compact_types, 1) {
            compact_types.push(ty);
        }
    }
    compact_types.sort_unstable();
    compact_types.dedup();
    let mut root_types = Vec::new();
    for ty in compact_types {
        if order
            .types
            .numbers
            .by_row
            .get(ty.index())
            .copied()
            .flatten()
            .is_none()
            && reserve(meter, &mut root_types, 1)
            && let Some(hash) = planned_closure(module, ty, meter)
        {
            root_types.push((hash, ty));
        }
    }
    root_types.sort_unstable();
    for &(_, ty) in &root_types {
        order.types.discover(ty.index(), meter);
    }
    for (_, ty) in root_types {
        if let Some(meter) = meter {
            meter.descend(|| order.write_row(GlobalRow::Type, ty.index()));
        } else {
            order.write_row(GlobalRow::Type, ty.index());
        }
    }
    for &declaration in &order.declarations.order {
        order.functions.number_metered(declaration, meter);
    }
    order.planning = false;
    order
}

#[path = "fast_reach.rs"]
mod fast_reach;
pub use fast_reach::{FastReach, FastReachView};
