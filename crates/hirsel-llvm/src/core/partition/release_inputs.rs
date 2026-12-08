//! Prepare the release unit before its emitters read individual body frames.

use super::*;

/// Lower one std unit on this thread. The constructing LLVM context remains
/// local to its caller, as for a borrowed Core program.
#[cfg(hirsel_lazy_core)]
pub(crate) fn emit_std_unit(
    module: Module,
    roles: &hirsel_core_ir::roles::Facts,
    target: Target,
    observe_charge: bool,
    neutral: &BTreeSet<hirsel_core_ids::ContentHash>,
    scratch: impl Fn() -> std::io::Result<std::fs::File> + Sync,
) -> Result<crate::construction::NativeModule> {
    with_prepared(
        module,
        None,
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
    let analyses = Analyses::new(&module, &recipes, source, provided, facts, observe_charge);
    let plan = partition
        .and_then(|(own, bound)| partitions(&module, &analyses.items.function_symbols, own, bound));
    let bodies = bodies::Bodies::seal(module.to_mut(), scratch()?)?;
    let printed = hirsel_core_ids::dev_diag::DevDiag::LlvmPrintedOracle.get();
    let count = plan.as_ref().map_or(1, Vec::len);
    let prepared = Prepared {
        module: &module,
        recipes: &recipes,
        analyses: &analyses,
        roles,
        plan: plan.as_deref(),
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
