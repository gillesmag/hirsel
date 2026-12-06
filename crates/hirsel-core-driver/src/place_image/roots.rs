//! The rows a Place link's roots read from the factory, private Serve,
//! server adapter and binder bodies, kept in `PlaceLink` by their key.
use super::*;

/// Read what the Place link roots need from the factory, private Serve,
/// server adapter and binder bodies, decoding each.
pub(super) fn read_roots(
    key: ContentHash,
    decl: &EntryDecl,
    toolchain: &[hirsel_core_ids::PackageId],
    export: &crate::code_admission::ExportClosure<crate::code_admission::AdmittedModule>,
    [factory, install, prepare, adapter, binder]: [&Identity; 5],
) -> Result<place_members::Roots, NativeStop> {
    let abi = |id: &Identity, exit: bool, refusal: &str| {
        let module = export.units[id].module.module();
        let (abi, cleanup) =
            crate::native::entry_binding::bound_entry_abi(decl, &id.definition, module, FuncId(0))
                .map_err(NativeStop::Entry)?;
        if !exit || cleanup.is_some() {
            return Err(NativeStop::Entry(refusal.into()));
        }
        Ok(abi)
    };
    let factory = abi(
        factory,
        decl.exit,
        "serving factory must return Result[(), Exit]",
    )?;
    let install = abi(install, true, "private Serve must return Result[(), Exit]")?;
    let prepare = abi(prepare, true, "private Serve must return Result[(), Exit]")?;
    let adapter = export.units[adapter].module.module();
    let server_descriptor = adapter.descriptor_symbol(FuncId(0), &adapter.link_symbols()[0]);
    let binder = export.units[binder].module.module();
    let registration = crate::placement::activation_registration(
        binder,
        |p| toolchain.binary_search(p).is_ok(),
        &crate::code_admission::limits::local_budget().debit(),
    )
    .map_err(AdmissionError::from)?
    .expect("verified activation");
    let mut symbols = binder.link_symbols();
    let activation_descriptor = binder.descriptor_symbol(
        registration.function,
        &symbols[registration.function.index()],
    );
    Ok(place_members::Roots {
        key,
        factory,
        install,
        prepare,
        server_descriptor,
        activation_signature: normal::signature(binder, registration.function),
        activation_symbol: symbols.swap_remove(0),
        activation_descriptor,
    })
}
