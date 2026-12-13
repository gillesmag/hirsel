use super::*;

/// Positive WF results owned by one running admission verifier. Only digests
/// survive a request. The set drops a generation when it reaches its row cap.
#[derive(Default)]
pub struct BodyVerdicts(std::sync::Mutex<std::collections::HashSet<ContentHash>>);

impl BodyVerdicts {
    pub(super) fn record(&self, key: ContentHash) {
        let mut rows = self.0.lock().unwrap();
        if rows.len() == GENERATION_ROWS {
            rows.clear();
        }
        rows.insert(key);
    }
}

pub enum VerifyCore<'a> {
    Dev {
        frames: &'a mut DevFrames,
        reread: bool,
        /// Hold each pack the request reads until the Place reply (host-local I/O policy).
        hold: bool,
    },
    Admission,
    Runtime(&'a BodyVerdicts),
    Strict,
}

impl VerifyCore<'_> {
    pub(super) fn check(
        &self,
        code: &hirsel_core_ir::release_recipe::BodyRef,
        body: &DecodedBody,
        bound: Option<&[(ContentHash, ContentHash)]>,
        budget: &Debit<'_>,
        deferred: Option<&mut Vec<ContentHash>>,
    ) -> Result<(), AdmissionError> {
        if matches!(self, Self::Strict) {
            return Ok(hirsel_core_ir::wf::metering_strict_with_budget(
                &body.module,
                budget,
            )?);
        }
        let verdict = match self {
            Self::Runtime(rows) if body.constant_slots.is_empty() => Some((rows, code.body.hash)),
            Self::Runtime(rows) => bound
                .filter(|values| values.len() == body.constant_slots.len())
                .map(|values| {
                    let key = ContentHash::of_parts(
                        "hirsel.admission.bound-wf.v1",
                        std::iter::once(code.body.hash.0.as_slice())
                            .chain(values.iter().map(|(_, object)| object.0.as_slice())),
                    );
                    (rows, key)
                }),
            _ => None,
        };
        if let Some((rows, key)) = verdict
            && rows.0.lock().unwrap().contains(&key)
        {
            return Ok(budget.check()?);
        }
        hirsel_meter::trace::count("admission body WF checks", 1);
        hirsel_core_ir::wf::metering_with_budget(&body.module, budget)?;
        if let Some((rows, key)) = verdict {
            if let Some(pending) = deferred {
                pending.push(key);
            } else {
                rows.record(key);
            }
        }
        Ok(())
    }
}
