//! P3 uses the archive pin verified by FFI-3. An unreviewed pin can still
//! build as a standalone Foreign image, but cannot enter a Linux Place.
use crate::code_admission::AdmissionError;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::Recipe;
use hirsel_core_layout::{Os, Target};

#[derive(Clone, Debug, serde::Serialize)]
pub(super) struct ArchiveAudit {
    target: String,
    archive: ContentHash,
    evidence: Option<&'static Requirements>,
}

/// Requirements found in a trusted review of the whole native closure.
#[derive(Debug, serde::Serialize)]
struct Requirements {
    direct_loads: &'static [&'static str],
    transitive_loads: &'static [&'static str],
    indirect_loads: &'static [&'static str],
    executable_allocations: &'static [&'static str],
}

impl ArchiveAudit {
    pub(super) fn admitted(target: &str, archive: ContentHash) -> Self {
        // No native archive has qualified against the installed static kit.
        Self {
            target: target.to_owned(),
            archive,
            evidence: None,
        }
    }

    pub(super) fn require_p3(&self) -> Result<(), AdmissionError> {
        if match Target::from_triple(&self.target).map(Target::os) {
            Some(Os::Linux) => true,
            Some(Os::Macos | Os::Ios) | None => false,
        } {
            let reason = match self.evidence {
                None => "no qualified late-load closure audit",
                Some(requirements)
                    if requirements.direct_loads.is_empty()
                        && requirements.transitive_loads.is_empty()
                        && requirements.indirect_loads.is_empty()
                        && requirements.executable_allocations.is_empty() =>
                {
                    return Ok(());
                }
                Some(_) => "the closure requires late loads or executable allocation",
            };
            return Err(AdmissionError::Refused(format!(
                "FFI-3: P3 refuses native archive sha256 {} for {}: {reason}",
                self.archive, self.target
            )));
        }
        Ok(())
    }
}

/// A retained assembly can survive a launcher upgrade. Reapply the same
/// trusted review to the exact native target pins in its verified recipe.
pub fn require_stored_p3(recipe: &Recipe) -> Result<(), AdmissionError> {
    for leaf in &recipe.foreign_modules {
        if leaf.wasm().is_some() {
            continue;
        }
        let row = leaf
            .targets()
            .iter()
            .find(|row| row.target == recipe.launch.target)
            .ok_or(AdmissionError::Binding("missing native archive target"))?;
        ArchiveAudit::admitted(&row.target, row.archive.hash).require_p3()?;
    }
    Ok(())
}
