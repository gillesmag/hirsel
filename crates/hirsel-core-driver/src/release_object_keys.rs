//! Keys of recipe emitters and their unit objects.
use super::*;
use hirsel_core_ir::extent::ViewImports;

pub(super) fn emitter(
    options: &NativeOptions,
    runtime: ContentHash,
    target: &hirsel_core_layout::Target,
) -> io::Result<ContentHash> {
    let emission = environment(options, runtime)?;
    key(
        "hirsel.recipe-emitter.v2",
        &(
            &emission,
            target.cpu(),
            target.llvm_features(),
            options.codegen.optimized()
                && matches!(options.backend, Backend::Llvm)
                && hirsel_core_ids::dev_diag::DevDiag::LlvmPrintedOracle.is_set(),
        ),
    )
}

pub(super) fn unit_object_key(
    emitter: ContentHash,
    identity: &Identity,
    module: &Module,
    builtins: &[u32],
    imports: &ViewImports,
) -> io::Result<ContentHash> {
    let object = (emitter, identity, module, builtins, imports);
    match &module.coverage_rebound {
        None => key("hirsel.recipe-native-object.v2", &object),
        // An edit can move a key and keep a body and its annex.
        Some(rebound) => key("hirsel.recipe-native-object.v2", &(object, rebound)),
    }
}
