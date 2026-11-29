//! Callback dispatch for the provider installed on a pinned operation.
use super::{Outcome, Provider, Request, Step, Wait};

/// The concrete host fast path retains direct calls to its own wait and
/// delivery functions. Other installed providers use their own table.
pub trait HostCallbacks: Copy {
    const WAIT: unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Wait;
    const DELIVER: unsafe extern "C" fn(*mut u8, *mut Request, Outcome) -> Outcome;
    #[cfg(feature = "prof")]
    fn owns(provider: &Provider) -> bool;
    /// # Safety
    /// The caller owns the borrowed request and has reached its issue transition.
    unsafe fn issue(provider: &Provider, request: *mut Request, token: u64) -> Step;
    /// # Safety
    /// As for issue, after a parked task received its turn.
    unsafe fn issue_parked(provider: &Provider, request: *mut Request, token: u64) -> Step;
}

/// A provider installed on a task. Its raw callback table stays inside the boundary.
/// Capture installs the recording provider here. Offline replay installs its substitute.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct ProviderPort<H: HostCallbacks>(Provider, std::marker::PhantomData<H>);

impl<H: HostCallbacks> ProviderPort<H> {
    #[inline(always)]
    pub fn borrow(provider: &Provider) -> &Self {
        // SAFETY: the port is transparent over Provider with identical validity.
        // Borrow the installed table until a parked operation needs to own it.
        unsafe { &*std::ptr::from_ref(provider).cast::<Self>() }
    }

    pub fn is_served(&self) -> bool {
        crate::cell::owns(&self.0)
    }

    #[cfg(feature = "prof")]
    pub fn is_os(&self) -> bool {
        H::owns(&self.0)
    }

    #[cfg(feature = "record")]
    pub fn driven_by(&self, group: crate::recording::group::Group) -> bool {
        group.drives_replay(self.0)
    }

    #[inline(always)]
    pub fn has_os_callbacks(&self) -> bool {
        std::ptr::fn_addr_eq(self.0.wait, H::WAIT)
            && std::ptr::fn_addr_eq(self.0.deliver, H::DELIVER)
    }

    /// # Safety
    /// The operation pins the request. DIRECT requires `has_os_callbacks`.
    #[inline(always)]
    pub unsafe fn wait<const DIRECT: bool>(&self, request: *mut Request, token: u64) -> Wait {
        if DIRECT {
            unsafe { (H::WAIT)(self.0.state, request, token) }
        } else {
            unsafe { (self.0.wait)(self.0.state, request, token) }
        }
    }

    /// # Safety
    /// The task owns the request and has reached issue.
    #[inline(always)]
    pub unsafe fn issue(&self, request: *mut Request, token: u64) -> Step {
        unsafe { H::issue(&self.0, request, token) }
    }

    /// # Safety
    /// The issued request remains pinned until delivery.
    #[inline(always)]
    pub unsafe fn resume(&self, request: *mut Request, token: u64) -> Step {
        unsafe { (self.0.resume)(self.0.state, request, token) }
    }

    /// # Safety
    /// The scheduler owns the pinned operation at its abort transition.
    #[inline(always)]
    pub unsafe fn abort(&self, request: *mut Request, token: u64, reason: u8) -> Outcome {
        unsafe { (self.0.abort)(self.0.state, request, token, reason) }
    }

    /// # Safety
    /// The task pins the completed request. DIRECT requires `has_os_callbacks`.
    #[inline(always)]
    pub unsafe fn deliver<const DIRECT: bool>(
        &self,
        request: *mut Request,
        outcome: Outcome,
    ) -> Outcome {
        if DIRECT {
            unsafe { (H::DELIVER)(self.0.state, request, outcome) }
        } else {
            unsafe { (self.0.deliver)(self.0.state, request, outcome) }
        }
    }
}

impl<H: HostCallbacks> super::operation::Issue for ProviderPort<H> {
    #[inline(always)]
    unsafe fn issue_parked(&self, request: *mut Request, token: u64) -> Step {
        unsafe { H::issue_parked(&self.0, request, token) }
    }
}
