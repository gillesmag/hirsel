use super::{Run, hirsel_core_capability_provider};
use hirsel_rt_kernel::tasks::clock;

impl Run {
    pub(super) fn now(&mut self) -> u64 {
        let provider = unsafe { hirsel_core_capability_provider(&*self.context, self.clock) };
        unsafe {
            clock::monotonic_ns().saturating_sub(hirsel_rt_host::os::epoch((*provider).state))
        }
    }
}
