//! Select and read the authenticated prepared indexes from an installation.
use crate::registration::Registration;
use hirsel_code_admission::{AdmissionError, prepared::PreparedIndex};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_ir::{decode::Debit, release_recipe::Recipe};
use std::path::{Path, PathBuf};

pub fn path(root: &Path, digest: ContentHash) -> PathBuf {
    root.join("core-packages")
        .join("prepared")
        .join(digest.to_string())
}

pub fn load_index(
    root: &Path,
    registration: &Registration,
    compiler: CompilerIdentity,
    target: &str,
    expected: ContentHash,
    budget: &Debit<'_>,
) -> Result<PreparedIndex, AdmissionError> {
    let selection = registration
        .prepared
        .get(target)
        .into_iter()
        .flatten()
        .find(|selection| selection.record == expected)
        .ok_or(AdmissionError::Binding("prepared library digest"))?;
    PreparedIndex::read(
        &path(root, expected),
        compiler.0,
        target,
        expected,
        selection.image,
        budget,
    )
}

pub fn resolve_publication(
    compiler: CompilerIdentity,
    recipe: &Recipe,
    budget: &Debit<'_>,
) -> Result<Vec<PreparedIndex>, AdmissionError> {
    if recipe.prepared.is_empty() {
        return Ok(Vec::new());
    }
    let (root, registration) = Registration::discover(&hirsel_host_tools::compiler_executable()?)?
        .ok_or(AdmissionError::Binding("prepared library digest"))?;
    let mut libraries = Vec::new();
    budget.reserve(&mut libraries, recipe.prepared.len())?;
    for &digest in &recipe.prepared {
        libraries.push(load_index(
            &root,
            &registration,
            compiler,
            &recipe.launch.target,
            digest,
            budget,
        )?);
    }
    Ok(libraries)
}
