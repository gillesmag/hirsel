//! The deploy CLI's audit of each `Pinned` class template against the attested code store,
//! before anything reaches a host.
use super::Upload;
use crate::operator::{ClassRoom, Code, Registration};
use hirsel_cli_output::Failure;
use hirsel_core_ids::ContentHash;

pub(super) enum TemplateAudit {
    Deploy(hirsel_core_ids::CompilerIdentity),
    Decision,
}

impl TemplateAudit {
    /// Reopen every pinned recipe under the current host limits. Only deploy
    /// proposes a registration, so it also preflights the pooled imports.
    /// A decision sends the held plan digest and verdict. The host checks
    /// PACK-7 on the actual module it assembles in either case.
    pub(super) fn check(
        self,
        registration: &Registration,
        upload: Option<&Upload>,
    ) -> Result<(), Failure> {
        for class in &registration.classes {
            let Code::Pinned(recipe) = class.code else {
                continue;
            };
            let proof = upload.ok_or_else(|| {
                Failure::input("template", "a Pinned class requires an attested code store")
            })?;
            let refused = |why: String| {
                Failure::input("template", format!("Places `{}`: {why}", class.param))
            };
            let template = hirsel_core_driver::code_admission::read_stored_recipe(
                &proof.store,
                ContentHash(recipe),
                &proof.limits,
            )
            .map_err(|why| refused(why.to_string()))?;
            let pooled = class.process_reason().is_none()
                && !matches!(class.room, Some(ClassRoom::Process))
                && registration.record.is_none();
            if let Self::Deploy(compiler) = self
                && pooled
            {
                hirsel_cli_launcher::toolchain::template_pack7(
                    compiler,
                    &proof.store,
                    ContentHash(recipe),
                    &template.launch,
                    &proof.limits,
                )
                .map_err(refused)?;
            }
        }
        Ok(())
    }
}
