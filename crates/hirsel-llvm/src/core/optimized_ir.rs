//! Standalone LLVM emission with access to intermediate stages for diagnostics.
#[cfg(not(hirsel_lazy_core))]
use super::{
    Cow, EmissionFacts, Error, Module, Optimization, Result, SourceEmission, Target, emit_module,
    facts_enabled, sink,
};
#[cfg(not(hirsel_lazy_core))]
use crate::context::{Context, Module as LlvmModule, TargetMachine};

/// The release-optimized IR text of the same native law fixture, for lowering checks.
#[doc(hidden)]
#[cfg(not(hirsel_lazy_core))]
pub fn emit_optimized_ir_for_test(
    module: &super::Module,
    target: super::Target,
) -> super::Result<String> {
    compile_observation(
        module,
        target,
        super::Optimization::Speed,
        false,
        super::SourceEmission {
            batch_steps: true,
            test_hooks: true,
            relocatable_sites: true,
            debug_lines: false,
            fixed_sites: &[],
        },
        EmissionFacts::default(),
        |llvm| llvm.text(),
        |_| (),
    )
    .map(|(_, ir)| ir)
}

/// Exclusive compilation stages, for the developer measurement entry.
#[derive(Clone, Copy, Debug)]
pub enum CompilationStage {
    TextConstruction,
    TargetSetup,
    IrParse,
    Optimization,
    ObjectEmission,
    Disposal,
}

/// Observe stage boundaries without changing the generated program.
#[cfg(not(hirsel_lazy_core))]
pub fn emit_object_observed(
    module: &Module,
    opt: Optimization,
    observer: impl FnMut(CompilationStage),
) -> Result<Vec<u8>> {
    compile(module, opt, |_| (), observer).map(|(bytes, ())| bytes)
}

#[cfg(all(test, not(hirsel_lazy_core)))]
pub(crate) fn emitted_ir(module: &Module, opt: Optimization) -> Result<String> {
    compile(module, opt, |llvm| llvm.text(), |_| ()).map(|(_, ir)| ir)
}

#[cfg(not(hirsel_lazy_core))]
fn compile<R>(
    module: &Module,
    opt: Optimization,
    inspect: impl FnOnce(&LlvmModule<'_>) -> R,
    observer: impl FnMut(CompilationStage),
) -> Result<(Vec<u8>, R)> {
    compile_observation(
        module,
        Target::X86_64Linux,
        opt,
        false,
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: false,
            debug_lines: false,
            fixed_sites: &[],
        },
        EmissionFacts::default(),
        inspect,
        observer,
    )
}

#[cfg(not(hirsel_lazy_core))]
#[allow(clippy::too_many_arguments)]
pub(super) fn compile_observation<R>(
    module: &Module,
    target: Target,
    opt: Optimization,
    observe_charge: bool,
    source: SourceEmission,
    provided: EmissionFacts<'_>,
    inspect: impl FnOnce(&LlvmModule<'_>) -> R,
    mut observer: impl FnMut(CompilationStage),
) -> Result<(Vec<u8>, R)> {
    observer(CompilationStage::TextConstruction);
    let mut text = sink::TextSink::default();
    text.no_jump_tables = provided.no_jump_tables;
    emit_module(
        Cow::Borrowed(module),
        target,
        observe_charge,
        facts_enabled(),
        source,
        provided,
        &mut text,
    )?;
    let ir = text.finish();
    observer(CompilationStage::TargetSetup);
    let machine =
        TargetMachine::core(target, matches!(opt, Optimization::Speed)).map_err(Error::Llvm)?;
    observer(CompilationStage::IrParse);
    let context = Context::new();
    let module = LlvmModule::parse(&context, "hirsel-core", &ir).map_err(Error::Llvm)?;
    module.set_target(&machine);
    observer(CompilationStage::Optimization);
    if matches!(opt, Optimization::Speed) {
        module.run_core_passes(&machine).map_err(Error::Llvm)?;
    }
    observer(CompilationStage::ObjectEmission);
    let bytes = module.emit_object(&machine).map_err(Error::Llvm)?;
    let result = inspect(&module);
    observer(CompilationStage::Disposal);
    Ok((bytes, result))
}
