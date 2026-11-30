//! The directory and run-owned operations that outlive a worker turn.
use super::*;

pub(super) struct RunState {
    #[cfg(feature = "prof")]
    pub(super) prof_id: u64,
    pub(super) timers: TimerHeap<TaskKey>,
    pub(super) next: u64,
    pub(super) test_chooser: Option<TestChooser>,
    pub(super) provider: SchedulerProvider,
    #[cfg(any(test, feature = "testing"))]
    pub(super) script: Option<Arc<hirsel_rt_kernel::schedule_script::ScheduleScript>>,
    pub(super) readies: Arc<Readies>,
    pub(super) cancels: Vec<TaskKey>,
    #[cfg(feature = "record")]
    pub(super) outside_cancels: Vec<TaskKey>,
    #[cfg(feature = "record")]
    pub(super) tape: Option<Group>,
    pub(super) net: *mut hirsel_core_net::Sockets,
    pub(super) shared: hirsel_rt_kernel::tasks::shared_receives::Slot,
    pub(super) probes_left: u32,
    pub(super) tasks: Box<Continuations>,
    pub(super) parked: WaitArms<TaskKey>,
    pub(super) lang: *mut crate::units_lang::LangUnit,
    pub(super) lang_owned: bool,
}

impl RunState {
    pub(super) fn mount(self, first: bool, vacate: bool) -> Scheduler {
        Scheduler {
            share_heap: true,
            runnable: ReadyQueues::new(),
            stacks: Default::default(),
            spare_task: None,
            idle: ptr::null_mut(),
            mounted: usize::from(first),
            vacates: vacate,
            warm: ptr::null_mut(),
            #[cfg(feature = "prof")]
            prof_id: self.prof_id,
            timers: self.timers,
            next: self.next,
            test_chooser: self.test_chooser,
            provider: self.provider,
            #[cfg(any(test, feature = "testing"))]
            script: self.script,
            readies: self.readies,
            cancels: self.cancels,
            #[cfg(feature = "record")]
            outside_cancels: self.outside_cancels,
            #[cfg(feature = "record")]
            tape: self.tape,
            net: self.net,
            shared: self.shared,
            probes_left: self.probes_left,
            tasks: self.tasks,
            parked: self.parked,
            lang: self.lang,
            lang_owned: self.lang_owned,
        }
    }

    pub(super) fn park(worker: Scheduler) -> Self {
        Self {
            #[cfg(feature = "prof")]
            prof_id: worker.prof_id,
            timers: worker.timers,
            next: worker.next,
            test_chooser: worker.test_chooser,
            provider: worker.provider,
            #[cfg(any(test, feature = "testing"))]
            script: worker.script,
            readies: worker.readies,
            cancels: worker.cancels,
            #[cfg(feature = "record")]
            outside_cancels: worker.outside_cancels,
            #[cfg(feature = "record")]
            tape: worker.tape,
            net: worker.net,
            shared: worker.shared,
            probes_left: worker.probes_left,
            tasks: worker.tasks,
            parked: worker.parked,
            lang: worker.lang,
            lang_owned: worker.lang_owned,
        }
    }
}
