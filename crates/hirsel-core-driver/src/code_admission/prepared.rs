//! Resolve recipe inputs against the host's selected installation before Need.
use super::*;
use crate::installation::Installed;

pub(super) enum HostInstallation<'a> {
    Current,
    Selected(&'a Installed),
}

impl HostInstallation<'_> {
    pub(super) fn resolve(
        self,
        recipe: &Recipe,
        budget: &Debit<'_>,
    ) -> Result<Option<PreparedLibrary>, AdmissionError> {
        if recipe.prepared.is_empty() {
            return Ok(None);
        }
        let refusal = || AdmissionError::Binding("prepared library digest");
        let [expected] = recipe.prepared.as_slice() else {
            return Err(refusal());
        };
        let current;
        let installed = match self {
            Self::Current => {
                current = Installed::discover(&hirsel_host_tools::compiler_executable()?)?;
                current.as_ref().ok_or_else(refusal)?
            }
            Self::Selected(installed) => installed,
        };
        let (digest, library) = installed
            .prepared_library(&recipe.launch.target)?
            .ok_or_else(refusal)?;
        if digest != *expected {
            return Err(refusal());
        }
        for body in &recipe.bodies {
            budget.check()?;
            if library.covers(body) {
                return Ok(Some(library));
            }
        }
        Err(AdmissionError::Binding("unused prepared library"))
    }
}

pub(super) enum VerifyCore {
    Admission,
    #[cfg(test)]
    Strict,
}

impl VerifyCore {
    pub(super) fn check(
        &self,
        body: &DecodedBody,
        prepared: Option<&PreparedLibrary>,
        budget: &Debit<'_>,
    ) -> Result<(), AdmissionError> {
        match self {
            Self::Admission if prepared.is_some() && body.constant_slots.is_empty() => Ok(()),
            Self::Admission => Ok(hirsel_core_ir::wf::metering_with_budget(
                &body.module,
                budget,
            )?),
            #[cfg(test)]
            Self::Strict => Ok(hirsel_core_ir::wf::metering_strict_with_budget(
                &body.module,
                budget,
            )?),
        }
    }
}

/// Admit disk objects with the installation selected by an embedding host.
pub fn admit_local_installed(
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
    installed: &Installed,
) -> Result<VerifiedRelease, AdmissionError> {
    admit_local_with_verifier(
        store,
        root,
        limits,
        semantics,
        HostInstallation::Selected(installed),
        VerifyCore::Admission,
    )
}
