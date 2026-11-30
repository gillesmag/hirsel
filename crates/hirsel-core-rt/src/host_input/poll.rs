use crate::tasks::{Readies, Scheduler, stop};
use hirsel_rt_kernel::Context;
use hirsel_rt_kernel::tasks::clock::HostDeadline;

impl Scheduler {
    pub(in crate::tasks) fn poll_net(&mut self, timeout: i32) {
        if !self.net.is_null() && crate::units::running().is_some() {
            let readies = &self.readies;
            let net = self.net;
            // SAFETY: the run pins its registry; no task runs during polling.
            crate::units::take_xready(|id, flags| unsafe {
                (*net).dispatch(id, flags, |token| readies.posted.enqueue(token))
            });
            // The unit pool's poller holds every unit's sockets.
            return;
        }
        if !self.net.is_null() {
            let readies = &self.readies;
            // SAFETY: the run pins its shared registry; no task runs during
            // polling, and the only dispatcher is already awake.
            if unsafe { (*self.net).poll(timeout, |token| readies.posted.enqueue(token)) }.is_err()
            {
                stop::record_static(b"HostPoll");
            }
        }
    }
}

/// Wait until this registered token is ready or its deadline passes.
/// # Safety
/// The direct ABI caller pins its context and socket registry throughout the wait.
pub(in crate::tasks) unsafe fn wait_alone(
    context: *mut Context,
    readies: &Readies,
    token: u64,
    deadline: Option<u64>,
) -> bool {
    crate::code::worker_park();
    loop {
        // SAFETY: the direct ABI caller pins the registry during this wait.
        let files = unsafe { (*context).host_files.existing() };
        if crate::units::running().is_some() {
            // mc-units-untied: the unit parks; its worker runs other units.
            if !files.is_null() {
                // SAFETY: the unit's own registry, pinned through this wait.
                unsafe {
                    let sockets = &mut (*files);
                    sockets
                        .poll(0, |token| readies.push(token))
                        .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostPoll"));
                    crate::units::take_xready(|id, flags| {
                        sockets.dispatch(id, flags, |token| readies.push(token))
                    });
                }
            }
            if readies.posted.take_if_pending(token) {
                return true;
            }
            if deadline.is_some_and(HostDeadline::expired) {
                return false;
            }
            crate::units::park(deadline);
            continue;
        }
        if !files.is_null() {
            // SAFETY: direct ABI caller pins its registry through this wait.
            unsafe { (*files).poll(0, |token| readies.push(token)) }
                .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostPoll"));
        }
        if readies.posted.take_if_pending(token) {
            return true;
        }
        let network = readies
            .net
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        if network {
            if deadline.is_some_and(HostDeadline::expired) {
                return false;
            }
            unsafe {
                (*files).poll(HostDeadline::poll_timeout(deadline), |token| {
                    readies.push(token)
                })
            }
            .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostPoll"));
            continue;
        }
        match deadline {
            Some(at) => {
                let remaining = HostDeadline(at).remaining();
                if remaining.is_zero() {
                    return false;
                }
                std::thread::park_timeout(remaining);
            }
            None => std::thread::park(),
        }
    }
}
