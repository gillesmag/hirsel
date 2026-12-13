#![cfg(target_os = "linux")]
use super::*;
use crate::launcher::handover::cross_kernel::{Recovery, Supervisor};

impl ChildSupervisor {
    pub(in crate::launcher) fn export_tcp(
        &mut self,
        poll: &Readiness,
        launch: &Launch,
        id: u64,
        recovery: &mut Recovery<'_>,
        supervisor: &mut impl Supervisor,
        notices: &mut Vec<ChildNotice>,
    ) {
        let old = launch.child();
        let outcome = match participant(self.children.get_mut(&old)) {
            Ok((endpoint, process)) if process.group.is_some() => {
                recovery.export(&self.broker, launch, id, endpoint, process, supervisor)
            }
            Ok(_) => Outcome::BeforeCommit(Refused::Fence),
            Err(e) => Outcome::BeforeCommit(e),
        };
        Self::report_handover(old, id, outcome, notices, |child, notices| {
            self.complete_child_exit(poll, child, notices)
        });
    }

    pub(in crate::launcher) fn claim_tcp(
        &mut self,
        launch: &Launch,
        id: u64,
        recovery: &mut Recovery<'_>,
        supervisor: &mut impl Supervisor,
    ) -> Event {
        let new = launch.child();
        let result = match participant(self.children.get_mut(&new)) {
            Ok((endpoint, process)) if process.group.is_some() => {
                recovery.restore(&mut self.broker, launch, id, endpoint, process, supervisor)
            }
            Ok(_) => Claim::Unavailable(Refused::Fence),
            Err(e) => Claim::Unavailable(e),
        };
        Self::claim_event(new, id, result)
    }
}
