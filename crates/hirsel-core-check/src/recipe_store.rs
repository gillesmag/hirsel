//! A stored recipe read back within the limits it was admitted under.
use crate::code_store::{CodeStore, ObjectKind};
use hirsel_code_admission::{AdmissionError, AdmissionLimits, Limit, LimitContext, limits};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::Recipe;
use std::io::{self, Read};

/// The bytes the code store holds for recipe `root`, checked against its name and
/// decoded within `limits`: an over-long recipe is `Limit(RecipeBytes)`, and its
/// decode is charged to the same budget an admission attempt uses.
pub fn read_stored_recipe(
    code: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
) -> io::Result<Recipe> {
    let max = limits.recipe_bytes as u64;
    let mut bytes = Vec::new();
    code.open(ObjectKind::Recipe, root)?
        .take(max.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::Error::new(
            io::ErrorKind::OutOfMemory,
            AdmissionError::limit_with(
                Limit::RecipeBytes,
                LimitContext {
                    recipe: Some(root),
                    used: Some(bytes.len() as u64),
                    limit: Some(max),
                    ..LimitContext::default()
                },
            ),
        ));
    }
    if Recipe::obsolete_root(&bytes, root) {
        return Err(hirsel_core_ir::decode::DecodeError::Unsupported("code frame version").into());
    }
    if Recipe::hash(&bytes) != root {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            AdmissionError::Hash(root),
        ));
    }
    let budget = limits::budget(limits, None);
    Ok(Recipe::decode(&bytes, &budget.debit())?)
}

/// Re-read a recipe this host admitted, bounded by its listed (admitted) length and
/// the admitting envelope's stated `decoded_bytes`: a stored recipe longer than its listed
/// length is refused as `RecipeBytes`, and a decode over `decoded_bytes` is refused as
/// `Bytes`. Each member, slot and count of the frame takes at least one byte, so the
/// length bounds them too.
pub fn read_listed_recipe(
    code: &CodeStore,
    recipe: hirsel_core_ir::release_recipe::ObjectRef,
    decoded_bytes: u64,
) -> io::Result<Recipe> {
    let len = usize::try_from(recipe.len).unwrap_or(usize::MAX);
    let limits = AdmissionLimits {
        recipe_bytes: len,
        decoded_bytes: usize::try_from(decoded_bytes).unwrap_or(usize::MAX),
        members: len,
        edges: len,
        ..limits::local_admission_limits()
    };
    read_stored_recipe(code, recipe.hash, &limits)
}
