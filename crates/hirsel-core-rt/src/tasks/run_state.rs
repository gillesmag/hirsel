//! The directory and run-owned operations that outlive a worker turn.
use super::*;

pub(super) struct RunState {
    pub(super) timers: TimerHeap<TaskKey>,
    pub(super) next: u64,
    pub(super) readies: Readies,
    pub(super) probes_left: u32,
    pub(super) tasks: MountedDirectory,
    pub(super) parked: WaitArms<TaskKey>,
    pub(super) lang: *mut crate::units_lang::LangUnit,
    pub(super) lang_owned: bool,
    pub(super) operations: Option<Box<RunOperations>>,
}

#[derive(Default)]
pub(super) struct RunOperations {
    pub(super) test_chooser: Option<TestChooser>,
    pub(super) provider: SchedulerProvider,
    #[cfg(any(test, feature = "testing"))]
    pub(super) script: Option<Arc<hirsel_rt_kernel::schedule_script::ScheduleScript>>,
    pub(super) cancels: Vec<TaskKey>,
    #[cfg(feature = "record")]
    pub(super) outside_cancels: Vec<TaskKey>,
    #[cfg(feature = "record")]
    pub(super) tape: Option<Group>,
    pub(super) net: *mut hirsel_core_net::Sockets,
    pub(super) shared: hirsel_rt_kernel::tasks::shared_receives::Slot,
}

impl RunOperations {
    pub(super) fn active(&self) -> bool {
        #[cfg(feature = "record")]
        if self.tape.is_some() || !self.outside_cancels.is_empty() {
            return true;
        }
        #[cfg(any(test, feature = "testing"))]
        if self.script.is_some() {
            return true;
        }
        !self.net.is_null()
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

impl RunState {
    pub(super) fn mount(
        mut self,
        first: bool,
        vacate: bool,
    ) -> (Scheduler, Option<Box<RunOperations>>) {
        let operations = self
            .operations
            .as_deref_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        (
            Scheduler {
                share_heap: true,
                runnable: ReadyQueues::new(),
                stacks: Default::default(),
                spare_task: None,
                idle: ptr::null_mut(),
                mounted: usize::from(first),
                vacates: vacate,
                warm: ptr::null_mut(),
                timers: self.timers,
                next: self.next,
                test_chooser: operations.test_chooser,
                provider: operations.provider,
                #[cfg(any(test, feature = "testing"))]
                script: operations.script,
                readies: self.readies,
                cancels: operations.cancels,
                #[cfg(feature = "record")]
                outside_cancels: operations.outside_cancels,
                #[cfg(feature = "record")]
                tape: operations.tape,
                net: operations.net,
                shared: operations.shared,
                probes_left: self.probes_left,
                tasks: self.tasks,
                parked: self.parked,
                lang: self.lang,
                lang_owned: self.lang_owned,
            },
            self.operations,
        )
    }

    pub(super) fn park(mut worker: Scheduler, storage: Option<Box<RunOperations>>) -> Self {
        worker.timers.release_inactive();
        worker.parked.release_inactive();
        let operations = RunOperations {
            test_chooser: worker.test_chooser,
            provider: worker.provider,
            #[cfg(any(test, feature = "testing"))]
            script: worker.script,
            cancels: worker.cancels,
            #[cfg(feature = "record")]
            outside_cancels: worker.outside_cancels,
            #[cfg(feature = "record")]
            tape: worker.tape,
            net: worker.net,
            shared: worker.shared,
        };
        Self {
            operations: operations.store(storage),
            timers: worker.timers,
            next: worker.next,
            readies: worker.readies,
            probes_left: worker.probes_left,
            tasks: worker.tasks,
            parked: worker.parked,
            lang: worker.lang,
            lang_owned: worker.lang_owned,
        }
    }
}
