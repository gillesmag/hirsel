//! Prepare the release unit before its emitters read individual body frames.

use super::*;

/// Lower one std unit on this thread. The constructing LLVM context remains
/// local to its caller, as for a borrowed Core program. When `bound_inlining`
/// is true, cap `always_inline` helpers at [`inlining::PARTITION_ALWAYS_LIMIT`]
/// to match partitioned release compilation.
#[cfg(hirsel_lazy_core)]
pub(crate) fn emit_std_unit(
    module: Module,
    roles: &hirsel_core_ir::roles::Facts,
    target: Target,
    observe_charge: bool,
    bound_inlining: bool,
    neutral: &BTreeSet<hirsel_core_ids::ContentHash>,
    scratch: impl Fn() -> std::io::Result<std::fs::File> + Sync,
) -> Result<crate::construction::NativeModule> {
    with_prepared_bounded(
        module,
        None,
        bound_inlining,
        roles,
        target,
        observe_charge,
        false,
        neutral,
        scratch,
        |prepared, _| prepared.visit(0, &|visit| (visit.lower)().map(|(module, _)| module)),
    )
    .map_err(|stop| match stop {
        Stop::Lower(error) | Stop::Each(error) => error,
    })
}

#[cfg(hirsel_lazy_core)]
#[allow(clippy::too_many_arguments)]
pub(super) fn with_prepared<R, E>(
    module: Module,
    partition: Option<(&hirsel_core_ids::PackageId, usize)>,
    roles: &hirsel_core_ir::roles::Facts,
    target: Target,
    observe_charge: bool,
    number_sites: bool,
    neutral: &BTreeSet<hirsel_core_ids::ContentHash>,
    scratch: impl Fn() -> std::io::Result<std::fs::File> + Sync,
    with: impl FnOnce(Prepared<'_>, usize) -> std::result::Result<R, Stop<E>>,
) -> std::result::Result<R, Stop<E>> {
    with_prepared_bounded(
        module,
        partition,
        false,
        roles,
        target,
        observe_charge,
        number_sites,
        neutral,
        scratch,
        with,
    )
}

#[cfg(hirsel_lazy_core)]
#[allow(clippy::too_many_arguments)]
fn with_prepared_bounded<R, E>(
    module: Module,
    partition: Option<(&hirsel_core_ids::PackageId, usize)>,
    bound_inlining: bool,
    roles: &hirsel_core_ir::roles::Facts,
    target: Target,
    observe_charge: bool,
    number_sites: bool,
    neutral: &BTreeSet<hirsel_core_ids::ContentHash>,
    scratch: impl Fn() -> std::io::Result<std::fs::File> + Sync,
    with: impl FnOnce(Prepared<'_>, usize) -> std::result::Result<R, Stop<E>>,
) -> std::result::Result<R, Stop<E>> {
    let versions = match target.arch() {
        hirsel_core_layout::Arch::X86_64 => Some(versions::program(&[&module])),
        hirsel_core_layout::Arch::Aarch64 => None,
    };
    let source = SourceEmission {
        batch_steps: true,
        test_hooks: cfg!(test),
        relocatable_sites: true,
        debug_lines: true,
        fixed_sites: &[],
    };
    let provided = EmissionFacts {
        symbols: None,
        roles: Some(roles),
        neutral: Some(neutral),
        prepay_step_trees: true,
        release_sites: number_sites,
        versions: versions.as_ref(),
        no_jump_tables: module.pack_module,
    };
    let recipes = hirsel_core_layout::compute(&module.types).expect("producer layouts");
    let debug_items = number_sites.then(|| std::sync::Arc::<[_]>::from(module.items.clone()));
    let mut module = prepare(Cow::Owned(module), &recipes, source, provided);
    let facts = facts_enabled();
    let mut analyses = Analyses::new(&module, &recipes, source, provided, facts, observe_charge);
    let plan = partition
        .and_then(|(own, bound)| partitions(&module, &analyses.items.function_symbols, own, bound));
    if plan.is_some() || bound_inlining {
        analyses.bound_partition_inlining(&module);
    }
    // Exposure can grow a body past the bound. Count it after preparation
    // and before sealing replaces the bodies with empty rows.
    let oversized = partition.and_then(|(_, bound)| {
        (plan.is_some() && module.pack_module && module.coverage.is_none()).then(|| {
            bodies(&module, None)
                .filter(|(_, body)| body.insts.len() > bound)
                .count()
        })
    });
    let bodies = bodies::Bodies::seal(module.to_mut(), scratch()?)?;
    let printed = hirsel_core_ids::dev_diag::DevDiag::LlvmPrintedOracle.get();
    let count = plan.as_ref().map_or(1, Vec::len);
    let prepared = Prepared {
        module: &module,
        recipes: &recipes,
        analyses: &analyses,
        roles,
        plan: plan.as_deref(),
        oversized,
        bodies: &bodies,
        scratch: &scratch,
        debug_items: debug_items.as_ref(),
        printed: printed.as_deref(),
        target,
        observe_charge,
        number_sites,
        facts,
        source,
        provided,
    };
    with(prepared, count)
}

/// Start the largest packed partitions first, including indivisible functions
/// larger than the bound. Link order is the same at every worker count.
pub(super) fn order_packed(
    module: &Module,
    symbols: &[String],
    owned: &[bool],
    plan: &mut [Vec<FuncId>],
) {
    let instructions = |f: FuncId| {
        module.functions[f.index()]
            .body
            .as_ref()
            .unwrap()
            .insts
            .len()
    };
    plan.sort_by_cached_key(|members| {
        std::cmp::Reverse(members.iter().copied().map(instructions).sum::<usize>())
    });
    if hirsel_core_ids::dev_diag::DevDiag::TraceRequestPhases
        .get()
        .is_some_and(|v| v == "1")
    {
        for (index, members) in plan.iter().enumerate() {
            let mut rows = String::new();
            for &f in members {
                let key = &module.instances[module.functions[f.index()].instance.index()];
                let args: Vec<_> = key
                    .arguments
                    .iter()
                    .map(|t| &module.types[t.index()].name)
                    .collect();
                writeln!(
                    rows,
                    "hirsel-llvm-member {index} {} {} {} {} {} {} {args:?}",
                    instructions(f),
                    owned[f.index()],
                    module.code_variants.contains_key(&f),
                    symbols[f.index()],
                    key.definition,
                    key.dictionaries.len()
                )
                .unwrap();
            }
            eprint!("{rows}");
        }
    }
}

/// Each oversize body is alone in its partition, and `order_packed` puts
/// them first. Return its reservation only after the entire visit (including
/// projection and object publication) has finished, even on a cache hit.
pub(super) fn visit_in_order<R: Send, E: Send>(
    prepared: &Prepared<'_>,
    count: usize,
    schedule: &crate::ReleaseSchedule,
    each: &(dyn Fn(Visit<'_>) -> std::result::Result<R, E> + Sync),
) -> std::result::Result<Vec<R>, Stop<E>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let workers = schedule.workers + schedule.grow_after.len();
    if prepared.printed.is_some() || workers == 1 || count == 1 {
        return (0..count)
            .map(|partition| prepared.visit(partition, each))
            .collect();
    }
    let parent = hirsel_core_ids::ice::Parent::capture();
    let completed = AtomicUsize::new(0);
    hirsel_guard::in_order_growing(
        hirsel_guard::Pool {
            threads: workers,
            stack: WORKER_STACK,
        },
        schedule.workers,
        (0..count).collect(),
        |partition| {
            partition < prepared.oversized.unwrap_or(0)
                && schedule
                    .grow_after
                    .binary_search(&(completed.fetch_add(1, Ordering::AcqRel) + 1))
                    .is_ok()
        },
        |partition| {
            let _ice = parent.enter();
            prepared.visit(partition, each)
        },
    )
}
