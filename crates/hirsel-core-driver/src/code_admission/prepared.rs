//! Resolve recipe inputs against the host's selected installation before Need.
use super::*;
use crate::installation::Installed;

/// The installation whose prepared libraries a recipe may name, and the identity
/// of the running compiler those libraries must have been prepared by.
pub(super) enum HostInstallation<'a> {
    Current(CompilerIdentity),
    Selected(&'a Installed, CompilerIdentity),
}

impl HostInstallation<'_> {
    pub(super) fn resolve(
        self,
        recipe: &Recipe,
        budget: &Debit<'_>,
    ) -> Result<Option<PreparedObjects>, AdmissionError> {
        if recipe.prepared.is_empty() {
            return Ok(None);
        }
        let refusal = || AdmissionError::Binding("prepared library digest");
        let [expected] = recipe.prepared.as_slice() else {
            return Err(refusal());
        };
        let current;
        let (installed, compiler) = match self {
            Self::Current(compiler) => {
                current = Installed::discover(&hirsel_host_tools::compiler_executable()?)?;
                (current.as_ref().ok_or_else(refusal)?, compiler)
            }
            Self::Selected(installed, compiler) => (installed, compiler),
        };
        let library =
            installed.prepared_objects(compiler, &recipe.launch.target, *expected, budget)?;
        for body in &recipe.bodies {
            budget.check()?;
            if library.covers(body) {
                return Ok(Some(library));
            }
        }
        Err(AdmissionError::Binding("unused prepared library"))
    }
}

pub(super) enum VerifyCore<'a> {
    Dev(&'a mut DevFrames),
    Admission,
    #[cfg(test)]
    Strict,
}

impl VerifyCore<'_> {
    pub(super) fn check(
        &self,
        code: &hirsel_core_ir::release_recipe::BodyRef,
        body: &DecodedBody,
        prepared: Option<&PreparedObjects>,
        budget: &Debit<'_>,
    ) -> Result<(), AdmissionError> {
        match self {
            Self::Admission | Self::Dev(_)
                if body.constant_slots.is_empty()
                    && prepared.is_some_and(|library| library.covers(code)) =>
            {
                Ok(())
            }
            Self::Admission | Self::Dev(_) => Ok(hirsel_core_ir::wf::metering_with_budget(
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
    compiler: CompilerIdentity,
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
        HostInstallation::Selected(installed, compiler),
        VerifyCore::Admission,
    )
}

impl AdmissionStore {
    /// Admit the complete recipe attested by the caller on the host control
    /// socket. The returned release can proceed to assembly.
    pub fn admit(
        &self,
        compiler: CompilerIdentity,
        connection: &mut ControlConnection,
        limits: &AdmissionLimits,
        semantics: &impl BackendSemantics,
    ) -> Result<AdmittedRelease<'_>, AdmissionError> {
        self.admit_from(
            connection,
            limits,
            semantics,
            HostInstallation::Current(compiler),
        )
    }

    pub(super) fn admit_from(
        &self,
        connection: &mut ControlConnection,
        limits: &AdmissionLimits,
        semantics: &impl BackendSemantics,
        host: HostInstallation<'_>,
    ) -> Result<AdmittedRelease<'_>, AdmissionError> {
        self.admit_exchange(
            connection,
            host,
            limits,
            deadline(limits)?,
            false,
            None,
            None,
            None,
            |_| Ok(()),
            |root, bytes, recipe, reservation, held| {
                verify_release(
                    root,
                    bytes,
                    recipe,
                    &reservation.objects,
                    held,
                    semantics,
                    VerifyCore::Admission,
                    reservation.prepared.as_ref(),
                    |kind, object, budget| reservation.read(kind, object, budget),
                )
            },
        )
    }
}
