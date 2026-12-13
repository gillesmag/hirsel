//! The deploy CLI's audit of each `Pinned` class template against the attested code store,
//! before anything reaches a host.
use super::Upload;
use crate::operator::{ClassRoom, Code, Registration};
use hirsel_cli_output::Failure;
use hirsel_core_ids::ContentHash;

/// Every `Pinned` template must be stored in the attested code store, and a template the host
/// would serve from a packed pool must pass the host's PACK-7 rule
/// (`hirsel_cli_launcher::toolchain::template_pack7`), refused here with the host's text.
pub(super) fn audit(
    compiler: hirsel_core_ids::CompilerIdentity,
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
        let refused =
            |why: String| Failure::input("template", format!("Places `{}`: {why}", class.param));
        let template = hirsel_core_driver::code_admission::read_stored_recipe(
            &proof.store,
            ContentHash(recipe),
            &proof.limits,
        )
        .map_err(|why| refused(why.to_string()))?;
        let pooled = class.process_reason().is_none()
            && !matches!(class.room, Some(ClassRoom::Process))
            && registration.record.is_none();
        if pooled {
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
