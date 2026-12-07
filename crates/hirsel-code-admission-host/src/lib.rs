//! Host inputs for release admission, shared by the driver and Store retain.
#[cfg(test)]
hirsel_guard::install!();

use hirsel_code_admission::{AdmissionError, AdmissionLimits, publication::AdmittedPublication};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_ir::release_recipe::ForeignLeaf;
use hirsel_pkg::publication_closure::Key;
use std::io::BufRead;

pub mod contained;
pub mod prepared;
pub mod registration;

pub fn admit_publication(
    compiler: CompilerIdentity,
    input: impl BufRead,
    root: Key,
    limits: &AdmissionLimits,
) -> Result<AdmittedPublication, AdmissionError> {
    hirsel_code_admission::publication::admit_publication(
        input,
        root,
        limits,
        |recipe, budget| prepared::resolve_publication(compiler, recipe, budget),
        compile_recipe_module,
    )
}

pub fn compile_recipe_module(
    leaf: &ForeignLeaf,
    pin: ContentHash,
    bytes: &[u8],
    target: &str,
) -> Result<Vec<u8>, AdmissionError> {
    let checked = contained::admit_checked(leaf, pin.0, &pin.to_string(), bytes)?;
    contained::precompile(contained::supported_target(target)?, checked)
}
