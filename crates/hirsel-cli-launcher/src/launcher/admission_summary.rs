//! The authority and resource limits a verified release presents for approval.
use super::*;

pub(super) fn old_recipe(ad: &Admission, old: &[u8]) -> Result<Recipe, Failure> {
    let key = <[u8; 32]>::try_from(old)
        .map_err(|_| Failure::Invalid("the old assembly name is not 32 bytes".into()))?;
    ad.records
        .assembly(ContentHash(key))
        .and_then(|record| record.read_recipe(&ad.code))
        .map_err(|e| Failure::Invalid(format!("old assembly: {e}")))
}

pub(super) fn summary(
    ad: &Admission,
    rel: &RuntimeRelease,
    old: Option<&[u8]>,
) -> Result<Summary, Failure> {
    let recipe = rel.recipe();
    crate::launcher::sealed::Entry::check_recipe(&recipe.launch.grants)
        .map_err(|why| Failure::Denied(why.to_string()))?;
    let mut summary = Summary {
        bindings: rel.entry_bindings().map_err(Failure::Invalid)?,
        root_limit: recipe.launch.root_limit,
        target: recipe.launch.target.clone(),
        n_place: recipe.launch.n_place,
        ..Summary::default()
    };
    if let Some(raw) = &recipe.launch.sizing {
        let evidence = crate::sizing::read(raw).map_err(|e| Failure::Invalid(e.to_string()))?;
        if let Some(root) = evidence.root_limit
            && root != recipe.launch.root_limit
        {
            return Err(Failure::Invalid(format!(
                "sizing proof root {root} B differs from the recipe root {} B",
                recipe.launch.root_limit
            )));
        }
        summary.sizing = Some(raw.clone());
    }
    let predecessor = old.map(|key| old_recipe(ad, key)).transpose()?;
    if let Some(old) = &predecessor {
        summary.old_root_limit = old.launch.root_limit;
    }
    summary.grants = grant_diff(predecessor.as_ref(), recipe);
    Ok(summary)
}
