use crate::provider;
use hirsel_rt_kernel::provider::{Outcome, Provider, Request, Step, Wait};

/// A provider installed on a task. Its raw callback table stays inside the boundary.
/// Capture installs the recording provider here. Offline replay installs its substitute.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub(crate) struct ProviderPort(Provider);

impl ProviderPort {
    #[inline(always)]
    pub(crate) fn borrow(provider: &Provider) -> &Self {
        // SAFETY: the port is transparent over Provider with identical validity.
        // Borrow the installed table until a parked operation needs to own it.
        unsafe { &*std::ptr::from_ref(provider).cast::<Self>() }
    }

    pub(crate) fn is_served(&self) -> bool {
        hirsel_rt_kernel::cell::owns(&self.0)
    }

    #[cfg(feature = "prof")]
    pub(crate) fn is_os(&self) -> bool {
        crate::os::owns(&self.0)
    }

    #[cfg(feature = "record")]
    pub(crate) fn driven_by(&self, group: hirsel_rt_kernel::recording::group::Group) -> bool {
        group.drives_replay(self.0)
    }

    #[inline(always)]
    pub(crate) fn has_os_callbacks(&self) -> bool {
        std::ptr::fn_addr_eq(self.0.wait, crate::os::WAIT)
            && std::ptr::fn_addr_eq(self.0.deliver, provider::DELIVER)
    }

    /// # Safety
    /// The operation pins the request. DIRECT requires `has_os_callbacks`.
    #[inline(always)]
    pub(crate) unsafe fn wait<const DIRECT: bool>(
        &self,
        request: *mut Request,
        token: u64,
    ) -> Wait {
        if DIRECT {
            unsafe { crate::os::wait(self.0.state, request, token) }
        } else {
            unsafe { (self.0.wait)(self.0.state, request, token) }
        }
    }

    /// # Safety
    /// The task owns the request and has reached issue.
    #[inline(always)]
    pub(crate) unsafe fn issue(&self, request: *mut Request, token: u64) -> Step {
        unsafe { provider::issue(&self.0, request, token) }
    }

    /// # Safety
    /// The issued request remains pinned until delivery.
    #[inline(always)]
    pub(crate) unsafe fn resume(&self, request: *mut Request, token: u64) -> Step {
        unsafe { (self.0.resume)(self.0.state, request, token) }
    }

    /// # Safety
    /// The scheduler owns the pinned operation at its abort transition.
    #[inline(always)]
    pub(crate) unsafe fn abort(&self, request: *mut Request, token: u64, reason: u8) -> Outcome {
        unsafe { (self.0.abort)(self.0.state, request, token, reason) }
    }

    /// # Safety
    /// The task pins the completed request. DIRECT requires `has_os_callbacks`.
    #[inline(always)]
    pub(crate) unsafe fn deliver<const DIRECT: bool>(
        &self,
        request: *mut Request,
        outcome: Outcome,
    ) -> Outcome {
        if DIRECT {
            unsafe { provider::deliver(self.0.state, request, outcome) }
        } else {
            unsafe { (self.0.deliver)(self.0.state, request, outcome) }
        }
    }
}
