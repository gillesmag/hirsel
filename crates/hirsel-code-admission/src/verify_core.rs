use super::*;

pub enum VerifyCore<'a> {
    Dev {
        frames: &'a mut DevFrames,
        reread: bool,
        /// Hold each pack the request reads until the Place reply (host-local I/O policy).
        hold: bool,
    },
    Admission,
    Strict,
}

impl VerifyCore<'_> {
    pub(super) fn check(
        &self,
        code: &hirsel_core_ir::release_recipe::BodyRef,
        body: &DecodedBody,
        prepared: Option<PreparedEvidence<'_>>,
        budget: &Debit<'_>,
    ) -> Result<(), AdmissionError> {
        match self {
            Self::Admission | Self::Dev { .. }
                if body.constant_slots.is_empty()
                    && prepared.is_some_and(|library| library.covers(code)) =>
            {
                Ok(())
            }
            Self::Admission | Self::Dev { .. } => Ok(hirsel_core_ir::wf::metering_with_budget(
                &body.module,
                budget,
            )?),
            Self::Strict => Ok(hirsel_core_ir::wf::metering_strict_with_budget(
                &body.module,
                budget,
            )?),
        }
    }
}
