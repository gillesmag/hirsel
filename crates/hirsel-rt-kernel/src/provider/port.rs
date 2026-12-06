//! Callback dispatch for the provider installed on a pinned operation.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::{Outcome, Provider, Request, Step, Wait};

unsafe extern "C" {
    /// The OS provider's own wait and delivery, called directly on its fast
    /// path. Each has one address, which identifies that provider's table.
    #[link_name = "hirsel_rt_provider_os_wait"]
    fn os_wait(state: *mut u8, request: *mut Request, token: u64) -> Wait;
    #[link_name = "hirsel_rt_provider_os_deliver"]
    pub(crate) fn os_deliver(state: *mut u8, request: *mut Request, outcome: Outcome) -> Outcome;
}

unsafe extern "Rust" {
    /// Issue a request the caller owns at its issue transition.
    #[link_name = "hirsel_rt_provider_issue"]
    fn issue(provider: &Provider, request: *mut Request, token: u64) -> Step;
    /// As `issue`, after a parked task received its turn.
    #[link_name = "hirsel_rt_provider_issue_parked"]
    fn issue_parked(provider: &Provider, request: *mut Request, token: u64) -> Step;
    #[cfg(feature = "prof")]
    #[link_name = "hirsel_rt_provider_os_owns"]
    safe fn os_owns(provider: &Provider) -> bool;
}

/// A provider installed on a task. Its raw callback table stays inside the boundary.
/// Capture installs the recording provider here. Offline replay installs its substitute.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct ProviderPort(Provider);

impl ProviderPort {
    #[inline(always)]
    pub fn borrow(provider: &Provider) -> &Self {
        // SAFETY: the port is transparent over Provider with identical validity.
        // Borrow the installed table until a parked operation needs to own it.
        unsafe { &*std::ptr::from_ref(provider).cast::<Self>() }
    }

    pub fn is_served(&self) -> bool {
        crate::cell::owns(&self.0)
    }

    #[cfg(feature = "record")]
    pub(crate) fn is_same_cell(&self, cell: &Provider) -> bool {
        self.is_served() && self.0.state == cell.state
    }

    /// The cell a served call on this provider is queued on, with the call's
    /// handle there: the provider itself, or during capture the served source
    /// it records.
    pub(crate) fn served_target(&self, request: &Request) -> Option<(Provider, u64)> {
        if self.is_served() {
            return Some((self.0, request.handle));
        }
        #[cfg(feature = "record")]
        if let Some(source) = self.cell_source(request.handle) {
            return Some(source);
        }
        None
    }

    /// During capture a taped clock still waits on its real cell. Replay
    /// obtains the wake from the stream and has no such source.
    #[cfg(feature = "record")]
    pub fn clock_source(&self, request: &Request) -> Option<(Provider, u64)> {
        use hirsel_core_ids::host_op::{CLOCK_IDLE, SLEEP_UNTIL, SLEEP_UNTIL_WALL};
        if !matches!(
            request.operation,
            CLOCK_IDLE | SLEEP_UNTIL | SLEEP_UNTIL_WALL
        ) {
            return None;
        }
        self.cell_source(request.handle)
    }

    #[cfg(feature = "record")]
    pub(crate) fn waits_on_local_cell(&self, request: &Request) -> bool {
        use hirsel_core_ids::host_op::PORT_NEXT;
        if request.operation == PORT_NEXT {
            self.cell_source(request.handle).is_some()
        } else {
            self.clock_source(request).is_some()
        }
    }

    #[cfg(feature = "record")]
    fn cell_source(&self, handle: u64) -> Option<(Provider, u64)> {
        if !crate::recording::owns(&self.0) {
            return None;
        }
        let source = crate::recording::source(&self.0, handle)?;
        crate::cell::owns(&source.0).then_some(source)
    }

    #[cfg(feature = "prof")]
    pub fn is_os(&self) -> bool {
        os_owns(&self.0)
    }

    #[cfg(feature = "record")]
    pub fn driven_by(&self, group: crate::recording::group::Group) -> bool {
        group.drives_replay(self.0)
    }

    #[inline(always)]
    pub fn has_os_callbacks(&self) -> bool {
        type Deliver = unsafe extern "C" fn(*mut u8, *mut Request, Outcome) -> Outcome;
        std::ptr::fn_addr_eq(self.0.wait, os_wait as unsafe extern "C" fn(_, _, _) -> _)
            && std::ptr::fn_addr_eq(self.0.deliver, os_deliver as Deliver)
    }

    /// # Safety
    /// The operation pins the request. DIRECT requires `has_os_callbacks`.
    #[inline(always)]
    pub unsafe fn wait<const DIRECT: bool>(&self, request: *mut Request, token: u64) -> Wait {
        if DIRECT {
            unsafe { os_wait(self.0.state, request, token) }
        } else {
            unsafe { (self.0.wait)(self.0.state, request, token) }
        }
    }

    /// # Safety
    /// The task owns the request and has reached issue.
    #[inline(always)]
    pub unsafe fn issue(&self, request: *mut Request, token: u64) -> Step {
        unsafe { issue(&self.0, request, token) }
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
            unsafe { os_deliver(self.0.state, request, outcome) }
        } else {
            unsafe { (self.0.deliver)(self.0.state, request, outcome) }
        }
    }

    /// # Safety
    /// The task owns the pinned request and its right to issue this operation.
    #[inline(always)]
    pub unsafe fn issue_parked(&self, request: *mut Request, token: u64) -> Step {
        unsafe { issue_parked(&self.0, request, token) }
    }
}

/// Whether `provider_operation` calls the OS provider's own callbacks directly. Test builds can force the pointer calls (`OS_DIRECT`) and count
/// the direct operations (`OS_DIRECT_CALLS`);
/// `provider_s0_tests::s0_os_callbacks_by_identity_match_the_pointer_calls`
/// compares both forms with a forwarding wrapper.
#[inline(always)]
pub fn own_callbacks(identical: bool) -> bool {
    #[cfg(feature = "unit-check")]
    {
        let direct = identical && crate::tasks::OS_DIRECT.get();
        if direct {
            crate::tasks::OS_DIRECT_CALLS.set(crate::tasks::OS_DIRECT_CALLS.get() + 1);
        }
        direct
    }
    #[cfg(not(feature = "unit-check"))]
    identical
}
