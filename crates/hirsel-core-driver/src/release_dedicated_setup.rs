//! Shared Dedicated executable assembly setup and cache-key derivation so
//! `assemble_over` and launcher cache lookups compute identical identities.
use super::*;

pub(super) struct DedicatedSetup {
    pub(super) options: NativeOptions,
    pub(super) target: hirsel_core_layout::Target,
    pub(super) tools: crate::tool_inputs::Toolchain,
    pub(super) link: crate::tool_inputs::LinkRecipe,
    pub(super) optimised: bool,
    pub(super) emitter: ContentHash,
    pub(super) image: ContentHash,
    pub(super) codegen: ContentHash,
    pub(super) fingerprint: ContentHash,
    pub(super) link_closure: ContentHash,
}

pub(super) fn dedicated_setup(
    recipe: &Recipe,
    link_archives: &LinkArchives,
    is_place: bool,
    options: NativeOptions,
    std: Option<&StdSide>,
) -> Result<DedicatedSetup, NativeStop> {
    let target = hirsel_core_layout::Target::from_triple(&options.target)
        .filter(|_| options.backend.supports_target(&options.target))
        .ok_or_else(|| {
            NativeStop::Entry(format!("unsupported recipe target {}", options.target))
        })?;
    let (tools, link) = match &options.observed {
        Some(observed) => observed.as_ref().clone(),
        None => crate::tool_inputs::toolchain(&options.link, &options.target, &options.runtime)?,
    };
    let system = link_archives.system_libraries();
    if is_place && options.output_kind == OutputKind::Executable {
        crate::tool_inputs::system::require_place(&options.target, &system)?;
        link_archives.require_place_p3(options.compiler, &link, tools.runtime)?;
    }
    let link = link_archives
        .link_recipe(options.compiler, &link, tools.runtime, options.output_kind)
        .with_system(&system)?;
    let optimised = options.llvm_release();
    if optimised != std.is_some() {
        return Err(NativeStop::Entry(
            "an optimised LLVM build, and only one, assembles over a release std".into(),
        ));
    }
    // Native bodies and lent std code can operate on the same live Map.
    let emitter = emitter(&options, tools.runtime, &target)?;
    use std::os::unix::ffi::OsStrExt;
    let image = archive::toolchain_image(&options, tools.image)?;
    let codegen = key(
        "hirsel.release-codegen.v1",
        &(
            std.map(|std| std.key),
            // The bodies the program imports shape its code.
            std.and_then(StdSide::lent_key),
            (emitter, optimised.then_some(options.instance_limit)),
            tools.environment,
            options.output_kind,
        ),
    )?;
    let fingerprint = key(
        "hirsel.assembly-environment.v4",
        &(
            codegen,
            image,
            tools.runtime,
            link.identity,
            options.debug_lines,
            options.recording,
            options.place_allowance,
            options.stack_reserve,
            options
                .exec_grants
                .iter()
                .map(|grant| {
                    grant
                        .workdir
                        .as_ref()
                        .map(|path| path.as_os_str().as_bytes())
                })
                .collect::<Vec<_>>(),
            &options.replay,
            options
                .logical_charge_report
                .as_ref()
                .map(|path| path.as_os_str().as_bytes()),
        ),
    )?;
    let link_closure =
        crate::foreign_archive::late_load::link_closure(link.identity, tools.runtime);
    Ok(DedicatedSetup {
        options,
        target,
        tools,
        link,
        optimised,
        emitter,
        image,
        codegen,
        fingerprint,
        link_closure,
    })
}

impl crate::code_admission::RuntimeRelease {
    /// For non-optimised (Cranelift) Dedicated builds, compute `(toolchain, link_closure)`
    /// directly from the admitted closure without reading any bodies. Returns `Ok(None)`
    /// for optimised LLVM builds, which resolve `std_side` in `assemble_image_or_cached`.
    pub fn dedicated_assembly_key(
        &self,
        options: &NativeOptions,
    ) -> Result<Option<(ContentHash, ContentHash)>, NativeStop> {
        let main = self.recipe().serve().expect("admitted Serve");
        let annex = &self.closure.export.units[&main.identity].annex;
        let parameters = annex
            .1
            .as_deref()
            .ok_or_else(|| NativeStop::Entry("Serve lacks startup parameters".into()))?;
        let (launched, _) = launch_options(self.recipe(), parameters, None, options)?;
        if launched.llvm_release() {
            return Ok(None);
        }
        let is_place = crate::native_entry::reaches_place(
            self.closure
                .export
                .addresses
                .keys()
                .map(|identity| &identity.definition),
            |package| self.recipe().toolchain.contains(package),
        );
        let setup = dedicated_setup(self.recipe(), &self.link_archives, is_place, launched, None)?;
        Ok(Some((setup.fingerprint, setup.link_closure)))
    }
}
