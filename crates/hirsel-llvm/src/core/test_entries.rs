//! Emission entry points for native law fixtures in other crates. Each turns
//! the test hooks (admission probe, drop trace) on explicitly: `cfg!(test)`
//! holds only in this crate's own unit tests.

use super::*;

/// Source-law diagnostic control with exactly the requested producer facts.
#[doc(hidden)]
pub fn emit_ir_for_test_with_facts(
    module: &Module,
    target: Target,
    observe_charge: bool,
    debug_lines: bool,
    facts: bool,
) -> Result<String> {
    emit_ir_target_with_role_facts(
        module,
        target,
        observe_charge,
        facts,
        SourceEmission {
            batch_steps: true,
            test_hooks: true,
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        None,
    )
}
/// Native law fixture: admission injection and cleanup traces are explicit,
/// independent of which crate owns the source law.
#[doc(hidden)]
pub fn emit_ir_for_test(
    module: &Module,
    target: Target,
    observe_charge: bool,
    debug_lines: bool,
    roles: Option<&hirsel_core_ir::roles::Facts>,
) -> Result<String> {
    emit_ir_target_with_role_facts(
        module,
        target,
        observe_charge,
        facts_enabled(),
        SourceEmission {
            batch_steps: true,
            test_hooks: true,
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        roles,
    )
}
/// The direct engine's object for the same native law fixture.
#[doc(hidden)]
pub fn emit_object_for_test(
    module: &Module,
    target: Target,
    optimization: Optimization,
    observe_charge: bool,
    debug_lines: bool,
) -> Result<Vec<u8>> {
    emit_object_site_binding(
        module,
        target,
        optimization,
        observe_charge,
        SourceEmission {
            batch_steps: true,
            test_hooks: true,
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        EmissionFacts::default(),
    )
}
/// [`emit_object_for_target`] with the native fixture harness's test hooks.
#[doc(hidden)]
pub fn emit_object_for_target_test(
    module: &Module,
    target: Target,
    opt: Optimization,
    observe_charge: bool,
    sites: &[u64],
) -> Result<Vec<u8>> {
    emit_object_site_binding(
        module,
        target,
        opt,
        observe_charge,
        SourceEmission {
            batch_steps: true,
            test_hooks: true,
            relocatable_sites: false,
            debug_lines: false,
            fixed_sites: sites,
        },
        EmissionFacts::default(),
    )
}
