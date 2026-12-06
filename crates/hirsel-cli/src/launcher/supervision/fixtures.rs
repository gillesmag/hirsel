//! Test views of the child supervisor's state.
use super::{Child, ChildSupervisor, cgroup};

impl ChildSupervisor {
    pub(in crate::launcher) fn pending_cgroup_fixture(
        &mut self,
        child: &Child,
        group: cgroup::Group,
    ) {
        self.pending.get_mut(child).unwrap().prepared.cgroup = Some(group);
    }

    /// The supervisor's process id, while it runs.
    pub(in crate::launcher) fn control_pid(&self) -> Option<libc::pid_t> {
        self.control.pid()
    }

    pub(in crate::launcher) fn has_pending_starts(&self) -> bool {
        !self.pending.is_empty() || !self.start_queue.is_empty()
    }

    pub(in crate::launcher) fn has_cgroup_root(&self) -> bool {
        self.cgroup_root.is_some()
    }

    pub(in crate::launcher) fn is_child_live(&self, child: &Child) -> bool {
        self.children
            .get(child)
            .is_some_and(|kept| kept.process.is_some())
            || self.draining.contains_key(child)
            || self.failed_cleanup.contains_key(child)
            || self.pending.contains_key(child)
            || self.start_queue.contains_key(child)
    }
}
