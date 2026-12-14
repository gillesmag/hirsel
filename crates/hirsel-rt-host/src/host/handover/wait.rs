//! Leave the Unit free while serving. A cold child has no control stream,
//! so its only wake sources are its own Clock and task cancellation.
use super::{CLIENT, Error, LAUNCH_RECORDING, Ordering, Request as Offer};
use crate::entry::capability_provider_and_handle;
use hirsel_rt_kernel::{
    Context,
    provider::{
        deadline::{DeadlineSite, Due, retire_deadline},
        *,
    },
    tasks,
};

pub(super) struct Timer(Option<(Provider, u64, u64)>, u64);
impl Timer {
    pub(super) unsafe fn new(ctx: *mut Context, kind: u8, clock: u64, deadline: u64) -> Self {
        Self(
            (kind != 0).then(|| {
                // SAFETY: the calling frame lends the clock through timer drop.
                unsafe {
                    let (p, h) = capability_provider_and_handle(ctx, clock);
                    (*p, h, deadline)
                }
            }),
            tasks::operation_token(),
        )
    }
    pub(super) fn expired(&self) -> bool {
        // SAFETY: this operation pins the grant until retirement.
        unsafe { matches!(DeadlineSite::Provider.query(self.0, self.1), Due::Passed) }
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        // SAFETY: the grant remains pinned by the calling frame.
        unsafe {
            retire_deadline(self.0, self.1);
        }
    }
}

struct Pending {
    timer: Timer,
    result: Option<Result<Offer, Error>>,
}

unsafe extern "C" fn wait(state: *mut u8, _: *mut Request, token: u64) -> Wait {
    // SAFETY: drive owns the state and lends it exclusively to each callback.
    let p = unsafe { &mut *state.cast::<Pending>() };
    p.timer.1 = token;
    // SAFETY: drive pins the clock for this wait.
    let due = unsafe { DeadlineSite::Provider.query(p.timer.0, token) };
    let mut end = due.host();
    let mut client = None;
    if !LAUNCH_RECORDING.load(Ordering::Acquire) {
        let Ok(mut c) = CLIENT.try_lock() else {
            p.result = Some(Err(Error::StaleRequest));
            return Wait::default();
        };
        if c.active.is_some() || c.incoming {
            p.result = Some(Err(Error::StaleRequest));
            return Wait::default();
        }
        if c.wire.is_some()
            && let Err(e) = c.participate()
        {
            p.result = Some(Err(e));
            return Wait::default();
        }
        client = Some(c);
    }
    if matches!(due, Due::Passed) {
        p.result = Some(Err(Error::TimedOut));
        return Wait::default();
    }
    if let Some(mut c) = client {
        if let Some(wire) = &mut c.wire {
            match wire.try_receive() {
                Ok(Some((frame, _))) => {
                    p.result = Some(c.accept_request(frame));
                    return Wait::default();
                }
                Err(e) => {
                    p.result = Some(Err(e.into()));
                    return Wait::default();
                }
                Ok(None) => {
                    let probe = tasks::clock::monotonic_ns().saturating_add(5_000_000);
                    end = Some(end.map_or(probe, |d| d.min(probe)));
                }
            }
        }
    }
    Wait {
        kind: if end.is_some() { WAIT_UNTIL } else { WAIT_PARK },
        deadline_ns: end.unwrap_or_default(),
    }
}
unsafe extern "C" fn done(_: *mut u8, _: *mut Request, _: u64) -> Step {
    Step::default()
}
unsafe extern "C" fn abort(_: *mut u8, _: *mut Request, _: u64, _: u8) -> Outcome {
    Outcome::CANCELLED
}
unsafe extern "C" fn deliver(_: *mut u8, _: *mut Request, value: Outcome) -> Outcome {
    value
}

pub(super) unsafe fn run(
    ctx: *mut Context,
    site: u64,
    kind: u8,
    clock: u64,
    deadline: u64,
) -> Result<Offer, Error> {
    // SAFETY: the task lends the context and deadline clock to this operation.
    unsafe {
        if kind != 0
            && (LAUNCH_RECORDING.load(Ordering::Acquire)
                || CLIENT.try_lock().is_ok_and(|c| c.wire.is_none()))
        {
            let outcome = crate::host_ops::hirsel_core_host_wait_until(ctx, clock, deadline, site);
            return Err(if outcome.error.tag == 0 {
                Error::TimedOut
            } else {
                Error::Aborted
            });
        }
        let mut p = Pending {
            timer: Timer::new(ctx, kind, clock, deadline),
            result: None,
        };
        let provider = Provider {
            state: (&raw mut p).cast(),
            wait,
            issue: done,
            resume: done,
            abort,
            deliver,
        };
        let mut req = Request {
            operation: hirsel_core_ids::host_op::HANDOVER_EXCHANGE,
            handle: 0,
            mode: 0,
            path: std::ptr::null(),
            path_len: 0,
            buffer: crate::net::empty_buffer(),
            site,
        };
        crate::provider::drive_cancellable(ctx, &provider, &mut req, IoError { tag: 1, code: 0 });
        p.result.unwrap_or(Err(Error::Aborted))
    }
}
