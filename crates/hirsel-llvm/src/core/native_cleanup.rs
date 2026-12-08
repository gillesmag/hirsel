//! Native LLVM module construction and shared cleanup objects.
use super::*;

/// Lower one owned unit directly into a native module of `context`.
#[cfg(hirsel_lazy_core)]
pub(crate) fn emit_native_module_in_context(
    module: &Module,
    target: Target,
    context: std::rc::Rc<crate::construction::Context>,
    roles: &hirsel_core_ir::roles::Facts,
    observe_charge: bool,
    debug_lines: bool,
    neutral: &BTreeSet<hirsel_core_ids::ContentHash>,
    versions: Option<&versions::Program>,
) -> Result<crate::construction::NativeModule> {
    let mut native = native_module(
        module,
        target,
        context,
        observe_charge,
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        EmissionFacts {
            symbols: None,
            roles: Some(roles),
            neutral: Some(neutral),
            prepay_step_trees: true,
            release_sites: false,
            versions,
            no_jump_tables: module.pack_module,
        },
    )?;
    native.share_cleanup(target);
    Ok(native)
}

#[cfg(hirsel_lazy_core)]
pub(super) fn native_module(
    module: &Module,
    target: Target,
    context: std::rc::Rc<crate::construction::Context>,
    observe_charge: bool,
    source: SourceEmission,
    provided: EmissionFacts<'_>,
) -> Result<crate::construction::NativeModule> {
    lower_native_module(
        module,
        target,
        context,
        observe_charge,
        source,
        provided,
        false,
    )
}

#[cfg(hirsel_lazy_core)]
fn lower_native_module(
    module: &Module,
    target: Target,
    context: std::rc::Rc<crate::construction::Context>,
    observe_charge: bool,
    source: SourceEmission,
    provided: EmissionFacts<'_>,
    function_sections: bool,
) -> Result<crate::construction::NativeModule> {
    let facts = facts_enabled();
    let function_sections = match target.object_format() {
        hirsel_core_layout::ObjectFormat::Elf => function_sections,
        hirsel_core_layout::ObjectFormat::MachO => false,
    };
    let mut native = sink::native::NativeSink::new(context);
    native.no_jump_tables = provided.no_jump_tables;
    if function_sections {
        native.named_metadata("hirsel.function_sections", &[]);
    }
    emit_module(
        Cow::Borrowed(module),
        target,
        observe_charge,
        facts,
        source,
        provided,
        &mut native,
    )?;
    if let Some(dir) = hirsel_core_ids::dev_diag::DevDiag::LlvmPrintedOracle.get() {
        let mut text = sink::TextSink::default();
        text.no_jump_tables = provided.no_jump_tables;
        if function_sections {
            text.named_metadata("hirsel.function_sections", &[]);
        }
        printed_oracle(
            std::path::Path::new(&dir),
            module,
            &native.print().map_err(Error::Llvm)?,
            false,
            text,
            |text| {
                emit_module(
                    Cow::Borrowed(module),
                    target,
                    observe_charge,
                    facts,
                    source,
                    provided,
                    text,
                )
                .map(|_| ())
            },
        )?;
    }
    native.finish().map_err(Error::Llvm)
}

#[cfg(hirsel_lazy_core)]
impl super::Optimization {
    pub(super) fn codegen(self) -> hirsel_core_ids::CodegenProfile {
        hirsel_core_ids::CodegenProfile::native_default(matches!(self, Self::Speed))
    }
}

/// Emit the caller object and publish the cleanup definitions it imports.
#[cfg(hirsel_lazy_core)]
pub fn emit_instance(
    module: &Module,
    symbols: &[String],
    target: Target,
    profile: hirsel_core_ids::CodegenProfile,
    observe_charge: bool,
    pack: bool,
    test_hooks: bool,
    cache: &mut dyn source::CleanupObjects,
) -> Result<Vec<u8>> {
    let _ice = hirsel_core_ids::ice::enter(hirsel_core_ids::ice::Phase::Llvm, None);
    let context = std::rc::Rc::new(crate::construction::Context::new().map_err(Error::Llvm)?);
    let mut native = lower_native_module(
        module,
        target,
        context,
        observe_charge,
        SourceEmission {
            batch_steps: true,
            test_hooks,
            relocatable_sites: true,
            debug_lines: true,
            fixed_sites: &[],
        },
        EmissionFacts {
            symbols: Some(symbols),
            no_jump_tables: pack,
            ..EmissionFacts::default()
        },
        pack,
    )?;
    native
        .extract_cleanup(target, profile, cache)
        .map_err(Error::Llvm)?;
    crate::loader::compile_module(native, profile, target).map_err(Error::Llvm)
}
