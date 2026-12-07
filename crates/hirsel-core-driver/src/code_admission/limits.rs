use super::{AdmissionError, AdmissionLimits, Limit};
use hirsel_core_ir::decode::{DecodeBudget, DecodeLimits};
use std::time::Instant;

/// Local loading still parses disk input under CA4's decoder. Size limits
/// follow the process allowance. Bound recursive decoder stack use explicitly.
pub fn local_admission_limits() -> AdmissionLimits {
    AdmissionLimits {
        recipe_bytes: usize::MAX,
        closure_objects: usize::MAX,
        object_bytes: u64::MAX,
        decoded_bytes: usize::MAX,
        members: usize::MAX,
        edges: usize::MAX,
        nesting: 512,
        outstanding: 0,
        timeout: None,
    }
}

/// The budget for re-reading code this host already holds, bounded by the admitting
/// envelope's stated `decoded_bytes` and decoder nesting rather than current settings.
pub(crate) fn listed_budget(decoded_bytes: u64) -> DecodeBudget {
    budget(
        &AdmissionLimits {
            decoded_bytes: usize::try_from(decoded_bytes).unwrap_or(usize::MAX),
            ..local_admission_limits()
        },
        None,
    )
}

/// The budget for re-reading code this host already holds. The admission envelope
/// governs only new admissions (launch.md), so a re-read is bounded by the decoder
/// nesting, each object's listed length and the process allowance.
pub(crate) fn local_budget() -> DecodeBudget {
    budget(&local_admission_limits(), None)
}

// Keep decoder stack use bounded independently of the launcher's byte and work grants.
pub const DECODER_NESTING: usize = hirsel_core_ir::decode::NESTING;

/// The control-only launcher's admission bounds, a test and embedding fixture. A launcher
/// started with a platform host instead uses its declared admission envelope.
pub fn control_limits() -> AdmissionLimits {
    AdmissionLimits {
        recipe_bytes: 16 << 20,
        closure_objects: 196_608,
        object_bytes: 2 << 30,
        decoded_bytes: 2 << 30,
        members: 65_536,
        edges: 4 << 20,
        nesting: DECODER_NESTING,
        outstanding: 196_608,
        timeout: None,
    }
}

pub(super) fn deadline(limits: &AdmissionLimits) -> Result<Instant, AdmissionError> {
    limits
        .timeout
        .and_then(|timeout| Instant::now().checked_add(timeout))
        .ok_or_else(|| AdmissionError::limit(Limit::Deadline))
}

pub(super) fn budget(limits: &AdmissionLimits, deadline: Option<Instant>) -> DecodeBudget {
    DecodeBudget::new(DecodeLimits {
        bytes: limits.decoded_bytes,
        members: limits.members,
        slots: limits.edges,
        depth: limits.nesting,
        deadline,
    })
}
