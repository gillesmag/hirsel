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

    pub(in crate::launcher) fn dedicated_pid(&self, child: &Child) -> Option<libc::pid_t> {
        let process = self.children.get(child)?.process.as_ref()?.child.as_ref()?;
        Some(process.process.pid())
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
