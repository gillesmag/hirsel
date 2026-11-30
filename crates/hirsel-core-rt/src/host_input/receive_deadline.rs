use crate::tasks;
use hirsel_rt_kernel::Context;
use std::ptr;

/// One timed receive, shared by channels and inboxes. A provider outside the
/// runtime can use the same request token on each retry.
pub(crate) struct ReceiveDeadline {
    clock: u64,
    at: u64,
    token: u64,
}

impl ReceiveDeadline {
    pub(crate) fn new(clock: u64, at: u64) -> Self {
        Self {
            clock,
            at,
            token: 0,
        }
    }

    /// False means the deadline has passed. True means a wake retired the
    /// registrations and the caller must poll again. An error is a host failure.
    /// # Safety
    /// The running task pins its context, clock and wait queue across the call.
    pub(crate) unsafe fn park(
        &mut self,
        context: *mut Context,
        queue: *mut tasks::Waiters,
        id: u64,
        site: u64,
    ) -> Result<bool, u8> {
        // SAFETY: the clock and wait queue remain live until the call returns.
        unsafe {
            let provider = *hirsel_rt_kernel::entry::capability::hirsel_core_capability_provider(
                context, self.clock,
            );
            let handle = hirsel_rt_kernel::entry::capability::hirsel_core_capability_handle(
                context, self.clock,
            );
            #[cfg(feature = "record")]
            let recorded = hirsel_rt_kernel::recording::owns(&provider);
            #[cfg(not(feature = "record"))]
            let recorded = false;
            if recorded {
                let observed = hirsel_rt_kernel::provider::clock_row::hirsel_core_host_clock(
                    context,
                    hirsel_core_ids::host_op::MONO_NS,
                    self.clock,
                    ptr::null_mut(),
                    0,
                    site,
                );
                if observed.status != 0 {
                    return Err(observed.status);
                }
                if observed.value >= self.at {
                    return Ok(false);
                }
            }
            #[cfg(feature = "record")]
            let source = if recorded {
                hirsel_rt_kernel::recording::source(&provider, handle)
            } else {
                Some((provider, handle))
            };
            #[cfg(not(feature = "record"))]
            let source = Some((provider, handle));
            let deadline = channel_deadline(source, self.at, recorded, &mut self.token);
            Ok(deadline.is_some_and(|deadline| tasks::park_channel(queue, id, deadline, recorded)))
        }
    }
}

/// # Safety
/// A non-null source pins its Clock provider and local handle.
unsafe fn channel_deadline(
    source: Option<(hirsel_rt_kernel::provider::Provider, u64)>,
    at: u64,
    recorded: bool,
    token: &mut u64,
) -> Option<tasks::ChannelDeadline> {
    use tasks::ChannelDeadline;
    // SAFETY: the source and its handle are live until retirement.
    unsafe {
        let Some((provider, handle)) = source else {
            #[cfg(feature = "record")]
            return Some(ChannelDeadline::Recorded);
            #[cfg(not(feature = "record"))]
            unreachable!("an untaped clock always has a provider");
        };
        if let Some(clock) = hirsel_rt_kernel::tasks::channel_clock::of(&provider, handle) {
            return Some(ChannelDeadline::Cell(clock, at));
        }
        if let Some(epoch) = hirsel_rt_kernel::provider::os_epoch(&provider) {
            let at = epoch.saturating_add(at);
            return (recorded || at > hirsel_rt_kernel::tasks::clock::monotonic_ns())
                .then_some(ChannelDeadline::Host(at));
        }

        let mut bytes = at.to_ne_bytes();
        let mut request = hirsel_rt_kernel::provider::Request {
            operation: hirsel_core_ids::host_op::SLEEP_UNTIL,
            mode: 0,
            handle,
            path: ptr::null(),
            path_len: 0,
            buffer: hirsel_rt_kernel::provider::Buffer {
                data: bytes.as_mut_ptr(),
                len: bytes.len(),
                capacity: bytes.len(),
            },
            site: 0,
        };
        if *token == 0 {
            *token = tasks::operation_token();
        }
        let wait = (provider.wait)(provider.state, &mut request, *token);
        match wait.kind {
            hirsel_rt_kernel::provider::WAIT_READY if recorded => Some(ChannelDeadline::Host(
                hirsel_rt_kernel::tasks::clock::monotonic_ns(),
            )),
            hirsel_rt_kernel::provider::WAIT_READY => None,
            hirsel_rt_kernel::provider::WAIT_UNTIL => Some(ChannelDeadline::Host(wait.deadline_ns)),
            _ => hirsel_rt_kernel::run_stop::stop_static(b"UnsupportedClock"),
        }
    }
}
