//! Run each cut under the supervisor's exclusive process custody. In particular,
//! the ordinary exit watch cannot report OLD between OfferEnd and the decision.
use super::*;
use crate::launcher::handover::{Activation, Claim, Cleanup, Endpoint, Outcome};
use crate::launcher::session::{CleanupFailure, HandoverRefusal as Refused};

fn participant(kept: Option<&mut Kept>) -> Result<(&mut Endpoint, &mut RunningChild), Refused> {
    let p = kept
        .and_then(|k| k.process.as_mut())
        .ok_or(Refused::Failed)?;
    let endpoint = p.handover.as_mut().ok_or(Refused::Failed)?;
    let running = p
        .child
        .as_mut()
        .filter(|r| r.status.is_none())
        .ok_or(Refused::Failed)?;
    // A native predecessor may have forked a duplicate outside our socket
    // table. Linux needs custody of descendants before requesting the offer.
    if !crate::host::KILL_INCLUDES_GROUP && endpoint.foreign && running.group.is_none() {
        return Err(Refused::Fence);
    }
    Ok((endpoint, running))
}

impl ChildSupervisor {
    pub(in crate::launcher) fn claim_escrow(&mut self, new: Child, id: u64) -> Event {
        let result = match participant(self.children.get_mut(&new)) {
            Ok((endpoint, process)) => self.broker.claim(&new.group, id, endpoint, process),
            Err(e) => self.broker.refused_claim(&new.group, id, e),
        };
        Self::claim_event(new, id, result)
    }

    pub(in crate::launcher) fn claim_event(new: Child, id: u64, result: Claim) -> Event {
        match result {
            Claim::Unavailable(e) => Event::HandoverRefused(new, id, e),
            Claim::Retained(e) => Event::HandoverClaimRetained(new, id, e),
            Claim::Consumed(Activation::Delivered(n)) => Event::HandoverClaimed(new, id, n),
            Claim::Consumed(Activation::Lost) => Event::HandoverClaimLost(new, id),
        }
    }

    pub(in crate::launcher) fn handover(
        &mut self,
        poll: &Readiness,
        old: Child,
        new: Option<Child>,
        id: u64,
        target: Option<(u16, u16)>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let result = (|| {
            if let Some(new) = &new {
                if old == *new || old.group != new.group {
                    return Err(Refused::Failed);
                }
                let [a, b] = self.children.get_disjoint_mut([&old, new]);
                let (old_endpoint, old_process) = participant(a)?;
                let (new_endpoint, new_process) = participant(b)?;
                Ok(self
                    .broker
                    .warm(id, old_endpoint, old_process, new_endpoint, new_process))
            } else {
                let (endpoint, process) = participant(self.children.get_mut(&old))?;
                Ok(self.broker.export(
                    old.group.clone(),
                    id,
                    target.ok_or(Refused::VersionMismatch)?,
                    endpoint,
                    process,
                ))
            }
        })()
        .unwrap_or_else(Outcome::BeforeCommit);
        Self::report_handover(old, id, result, notices, |child, notices| {
            self.complete_child_exit(poll, child, notices)
        });
    }

    pub(in crate::launcher) fn report_handover(
        old: Child,
        id: u64,
        outcome: Outcome,
        notices: &mut Vec<ChildNotice>,
        collect: impl FnOnce(&Child, &mut Vec<ChildNotice>) -> io::Result<()>,
    ) {
        let (decision, mut cleanup) = match outcome {
            Outcome::BeforeCommit(reason) => {
                notices.push(ChildNotice::Event(Event::HandoverRefused(old, id, reason)));
                return;
            }
            Outcome::Decided(decision, cleanup) => (decision, cleanup),
        };
        if cleanup == Cleanup::Pending {
            let start = notices.len();
            let collected = collect(&old, notices);
            // Only consume the exit produced by this collection, in place.
            let combined = notices[start..].iter_mut().any(|notice| {
                if let ChildNotice::Event(Event::Ended(child, end)) = notice
                    && child == &old
                {
                    *notice = ChildNotice::Event(Event::HandoverEnded(
                        old.clone(),
                        end.clone(),
                        id,
                        decision,
                    ));
                    return true;
                }
                false
            });
            cleanup = if combined {
                Cleanup::Completed
            } else if collected.is_err() {
                Cleanup::Failed(CleanupFailure::ExitCollection)
            } else {
                Cleanup::Failed(CleanupFailure::MissingExit)
            };
        }
        if let Cleanup::Failed(failure) = cleanup {
            notices.push(ChildNotice::Event(Event::HandoverCleanupFailed(
                old, id, decision, failure,
            )));
        }
    }
}

#[path = "../../host/linux/cross_kernel_supervision.rs"]
mod cross_kernel;
