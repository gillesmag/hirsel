//! The directory and run-owned operations that outlive a worker turn.
use super::*;

#[derive(Default)]
pub struct RunOperations {
    pub(super) timers: TimerHeap<TaskKey>,
    pub(super) parked: WaitArms<TaskKey>,
    pub(super) counters: RunCounters,
    pub(super) test_chooser: Option<TestChooser>,
    pub(super) provider: SchedulerProvider,
    #[cfg(any(feature = "unit-check", feature = "testing"))]
    pub(super) script: Option<Arc<crate::schedule_script::ScheduleScript>>,
    pub(super) cancels: Vec<TaskKey>,
    #[cfg(feature = "record")]
    pub(super) outside_cancels: Vec<TaskKey>,
    #[cfg(feature = "record")]
    pub(super) tape: Option<Group>,
    pub(super) net: *mut hirsel_rt_reactor::Sockets,
    pub(super) shared: crate::tasks::shared_receives::Slot,
}

pub(super) struct RunCounters {
    next_task: u64,
    probes_left: u32,
}

impl Default for RunCounters {
    fn default() -> Self {
        Self {
            next_task: 1,
            probes_left: LIVE_PROBE_INTERVAL,
        }
    }
}

impl RunOperations {
    pub(super) fn active(&self) -> bool {
        #[cfg(feature = "record")]
        if self.tape.is_some() || !self.outside_cancels.is_empty() {
            return true;
        }
        #[cfg(any(feature = "unit-check", feature = "testing"))]
        if self.script.is_some() {
            return true;
        }
        self.counters.next_task != 1
            || self.counters.probes_left != LIVE_PROBE_INTERVAL
            || self.timers.has_issued_arm()
            || self.parked.has_issued_arm()
            || !self.net.is_null()
            || self.shared.0.is_some()
            || !self.cancels.is_empty()
            || self.test_chooser.is_some()
            || self.provider.event.is_some()
            || !self.provider.state.is_null()
            || self.provider.reserved != 0
    }

    pub(super) fn store(self, mut slot: Option<Box<Self>>) -> Option<Box<Self>> {
        if !self.active() {
            return None;
        }
        if let Some(owner) = &mut slot {
            **owner = self;
            slot
        } else {
            Some(Box::new(self))
        }
    }
}

impl RunOperations {
    pub(super) fn mount(
        self,
        bindings: &mut RootBindings<'_>,
        readies: Readies,
        first: bool,
        vacate: bool,
    ) -> Scheduler {
        let operations = self;
        Scheduler {
            share_heap: true,
            runnable: ReadyQueues::new(),
            stacks: Default::default(),
            spare_task: None,
            idle: ptr::null_mut(),
            mounted: usize::from(first),
            vacates: vacate,
            warm: ptr::null_mut(),
            timers: operations.timers,
            next: operations.counters.next_task,
            test_chooser: operations.test_chooser,
            provider: operations.provider,
            #[cfg(any(feature = "unit-check", feature = "testing"))]
            script: operations.script,
            readies,
            cancels: operations.cancels,
            #[cfg(feature = "record")]
            outside_cancels: operations.outside_cancels,
            #[cfg(feature = "record")]
            tape: operations.tape,
            net: operations.net,
            shared: operations.shared,
            probes_left: operations.counters.probes_left,
            // SAFETY: bindings pin the directory for the whole turn.
            tasks: unsafe { MountedDirectory::bind(bindings.directory) },
            parked: operations.parked,
            lang: bindings.lang(),
            lang_owned: !bindings.owned.is_null(),
        }
    }

    pub(super) fn park(mut worker: Scheduler, storage: Option<Box<Self>>) -> Option<Box<Self>> {
        worker.timers.release_inactive();
        worker.parked.release_inactive();
        let operations = RunOperations {
            timers: worker.timers,
            parked: worker.parked,
            counters: RunCounters {
                next_task: worker.next,
                probes_left: worker.probes_left,
            },
            test_chooser: worker.test_chooser,
            provider: worker.provider,
            #[cfg(any(feature = "unit-check", feature = "testing"))]
            script: worker.script,
            cancels: worker.cancels,
            #[cfg(feature = "record")]
            outside_cancels: worker.outside_cancels,
            #[cfg(feature = "record")]
            tape: worker.tape,
            net: worker.net,
            shared: worker.shared,
        };
        operations.store(storage)
    }
}
