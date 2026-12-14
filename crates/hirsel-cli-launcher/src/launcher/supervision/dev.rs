use super::{Child, ChildSupervisor, HostReply, Process, spawn};

impl Process {
    pub(super) fn drain_dev_trace(&mut self, ended: bool) {
        if let Some(spawn::ChildTelemetry::Dev(reader)) = &mut self.telemetry
            && let Err(error) = reader.drain(ended)
        {
            self.telemetry = None;
            eprintln!("hirsel dev: telemetry reader stopped: {error}");
        }
    }
}

impl ChildSupervisor {
    pub(in crate::launcher) fn drain_dev_trace(&mut self) {
        for kept in self.children.values_mut() {
            if let Some(process) = &mut kept.process {
                process.drain_dev_trace(false);
            }
        }
    }

    /// The process serving `child`: its own, or the pack host of the room that holds it.
    pub(in crate::launcher) fn serving_pid(&self, child: &Child) -> Option<libc::pid_t> {
        let dedicated = self
            .children
            .get(child)
            .and_then(|kept| kept.process.as_ref()?.child.as_ref())
            .map(|process| process.process.pid());
        dedicated.or_else(|| self.packs().find(|pack| pack.holds(child))?.pid())
    }
}

pub(super) fn stage_verdict(reply: &HostReply) -> Option<bool> {
    match reply {
        HostReply::Staged(..) => Some(true),
        HostReply::InstallRefused(_) => Some(false),
        HostReply::Refused(why) => {
            matches!(why.as_str(), "StageBusy" | "StageExpired").then_some(false)
        }
        _ => None,
    }
}
