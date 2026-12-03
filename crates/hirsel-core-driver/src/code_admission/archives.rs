//! Verification of foreign native archives and contained Wasm modules for a recipe.
use super::{AdmissionError, ObjectKey, ObjectKind, charge_rows, require_object};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::decode::Debit;
use hirsel_core_ir::release_recipe::{ObjectRef, Recipe};
use hirsel_pkg::publication_closure::ExactClosure;

pub(super) fn check_foreign_archive_bindings(
    recipe: &Recipe,
    budget: &Debit<'_>,
    closure: &mut ExactClosure<ObjectKey>,
) -> Result<(), AdmissionError> {
    let mut visit = |archive: ObjectRef| {
        budget.check()?;
        let at = recipe
            .foreign_archives
            .binary_search_by_key(&archive.hash, |row| row.hash)
            .map_err(|_| AdmissionError::Missing(archive.hash))?;
        if recipe.foreign_archives[at].len != archive.len {
            return Err(AdmissionError::Binding(
                "inconsistent lengths for a foreign archive",
            ));
        }
        require_object(closure, ObjectKind::ForeignArchive, archive.hash)?;
        Ok(())
    };
    for leaf in &recipe.foreign_modules {
        if let Some(module) = leaf.wasm() {
            visit(module)?;
            continue;
        }
        let target = &recipe.launch.target;
        let i = leaf
            .targets()
            .binary_search_by(|row| row.target.cmp(target))
            .map_err(|_| {
                AdmissionError::Refused(format!("Missing(archive of {} for {target})", leaf.module))
            })?;
        visit(leaf.targets()[i].archive)?;
    }
    for grant in &recipe.launch.grants {
        if let Some(archive) = grant.archive {
            visit(archive)?;
        }
    }
    Ok(())
}

pub(super) fn verify_archives(
    root: ContentHash,
    recipe: &Recipe,
    budget: &Debit<'_>,
    mut load: impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
) -> Result<crate::foreign_archive::LinkArchives, AdmissionError> {
    let mut link_archives = crate::foreign_archive::LinkArchives::default();
    if recipe.has_foreign() {
        charge_rows::<crate::foreign_archive::ArchiveOrigin<'_>>(
            budget,
            recipe.foreign_modules.len(),
        )
        .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::ForeignArchive), None))?;
        for leaf in &recipe.foreign_modules {
            let target = &recipe.launch.target;
            if let Some(module) = leaf.wasm() {
                let bytes = load(ObjectKind::ForeignArchive, &module, budget).map_err(|e| {
                    e.with_limit_context(
                        Some(root),
                        Some(ObjectKind::ForeignArchive),
                        Some(module.hash),
                    )
                })?;
                let artifact = crate::foreign_archive::contained::compile_bytes(
                    leaf,
                    module.hash.0,
                    &module.hash.to_string(),
                    &bytes,
                    target,
                    None,
                )?;
                link_archives.contain(module.hash, artifact);
                continue;
            }
            let row = leaf
                .targets()
                .binary_search_by(|row| row.target.cmp(target))
                .expect("the checked archive inventory selects a row for each leaf");
            let archive = leaf.targets()[row].archive;
            link_archives
                .admit(archive, leaf, target, None, budget, || {
                    load(ObjectKind::ForeignArchive, &archive, budget)
                })
                .map_err(|e| {
                    e.with_limit_context(
                        Some(root),
                        Some(ObjectKind::ForeignArchive),
                        Some(archive.hash),
                    )
                })?;
        }
        link_archives.definitions(&budget.scratch()).map_err(|e| {
            e.with_limit_context(Some(root), Some(ObjectKind::ForeignArchive), None)
        })?;
        for archive in &recipe.foreign_archives {
            if !link_archives.contains(archive.hash) {
                load(ObjectKind::ForeignArchive, archive, budget).map_err(|e| {
                    e.with_limit_context(
                        Some(root),
                        Some(ObjectKind::ForeignArchive),
                        Some(archive.hash),
                    )
                })?;
            }
        }
    }
    Ok(link_archives)
}
