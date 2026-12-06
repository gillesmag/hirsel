//! NET-11 delivery. The host seam names who owns libc's resolver: the
//! launcher on Linux and macOS, this process on iOS.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::{
    os_net::{Operations, signal},
    provider::*,
    resolve::{ResolveRequest, append, spare},
};
use hirsel_core_net::{
    Name,
    resolver::{Answer, Failure},
};
use hirsel_rt_kernel::provider::deadline::{DeadlineSite, Due};
use hirsel_rt_kernel::provider::*;
use hirsel_rt_kernel::tasks::Outside;
use std::sync::{Arc, Mutex};

pub(crate) static OPERATIONS: Operations = Operations {
    bind_resolver: Some(|request, broker| {
        // SAFETY: the owning adapter pins this request's extension through delivery.
        let extension = unsafe { &mut *(*request).path.cast_mut().cast::<ResolveRequest>() };
        extension.broker.clone_from(broker);
    }),
    step,
    abort,
    adopt_listener: crate::os_net::no_listener,
};

pub(crate) struct Job {
    completion: Arc<Mutex<Completion>>,
}

pub struct Completion {
    active: Option<Outside>,
    answer: Option<Answer>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.completion
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
            .take();
    }
}

unsafe fn step(request: *mut Request, token: u64, first: bool) -> Step {
    // SAFETY: RESOLVE pins its adapter extension and writable List[Ip].
    let (request, resolve) = unsafe {
        let request = &mut *request;
        let resolve = &mut *request.path.cast_mut().cast::<ResolveRequest>();
        (request, resolve)
    };
    // SAFETY: the adapter pins the optional clock for the request.
    let due = unsafe { DeadlineSite::Provider.query(resolve.network.until, token) };
    if due == Due::Passed {
        return done(abandon(resolve, ABORT_DEADLINE));
    }
    let deadline = due.host();
    if first {
        #[expect(clippy::unwrap_used, reason = "authorize sets the name before issue")]
        let parsed = resolve.name.as_ref().unwrap();
        match parsed {
            Name::Ip(address) => {
                let count = usize::from(spare(&request.buffer) != 0);
                let addresses = &std::slice::from_ref(address)[..count];
                // SAFETY: write at most one address into a spare slot.
                return done(unsafe { append(&mut request.buffer, addresses) });
            }
            Name::Dns(_) => {}
        }
        // SAFETY: the adapter pins the name, which authorize parsed as DNS.
        let name = unsafe { crate::tls::bytes(&resolve.raw_name) };
        #[expect(clippy::unwrap_used, reason = "authorize parsed these bytes as UTF-8")]
        let name = std::str::from_utf8(name).unwrap().to_owned();
        let mut submit = Submit { token, name };
        // SAFETY: submission is synchronous, does not yield, and the helper
        // receives owned data. Spawn on the host stack, like file sync.
        let outcome = unsafe {
            hirsel_rt_kernel::tasks::host_operation(
                (&raw mut submit).cast(),
                request,
                submit_on_stack,
            )
        };
        if outcome.error != IoError::OK {
            return done(outcome);
        }
    } else {
        #[expect(
            clippy::unwrap_used,
            reason = "a pending step follows the submit that set its job"
        )]
        let job = resolve.job.as_ref().unwrap();
        let answer = job
            .completion
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .answer
            .take();
        if let Some(answer) = answer {
            resolve.job.take();
            return done(match answer {
                // SAFETY: the worker bounded its answer by this request's spare.
                Ok(addresses) => unsafe { append(&mut request.buffer, &addresses) },
                Err(Failure::Denied) => signal(1),
                Err(Failure::Transport(code)) => other(code),
                Err(Failure::Resolver(code)) => resolver_error(code),
            });
        }
    }
    Step {
        kind: STEP_PENDING,
        deadline_ns: deadline.unwrap_or(0),
        ..Step::default()
    }
}

struct Submit {
    token: u64,
    name: String,
}

unsafe extern "C" fn submit_on_stack(state: *mut u8, request: *mut Request) -> Outcome {
    // SAFETY: step pins the arguments until this callback returns.
    let (submit, capacity, resolve) = unsafe {
        let submit = &mut *state.cast::<Submit>();
        let request = &mut *request;
        let resolve = &mut *request.path.cast_mut().cast::<ResolveRequest>();
        (submit, spare(&request.buffer), resolve)
    };
    let token = submit.token;
    let name = std::mem::take(&mut submit.name);
    // Authorize admitted this name under a Resolve rule, and startup refuses a
    // run whose Resolve rules have no resolver.
    #[expect(
        clippy::expect_used,
        reason = "startup refuses Resolve rules without a resolver"
    )]
    let lookup = resolve
        .broker
        .net()
        .expect("a run with a Resolve rule has a resolver");
    let completion = Arc::new(Mutex::new(Completion {
        active: Some(Outside::begin()),
        answer: None,
    }));
    let result = completion.clone();
    let helper = hirsel_core_net::pool::submit(move || {
        let answer = lookup(&name, capacity);
        let mut result = result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = result.active.take() {
            result.answer = Some(answer);
            active.complete(token);
        }
    });
    match helper {
        Ok(()) => {
            resolve.job = Some(Job { completion });
            Outcome::default()
        }
        Err(error) => other(error.raw_os_error().unwrap_or(libc::EAGAIN)),
    }
}

unsafe fn abort(request: *mut Request, _: u64, reason: u8) -> Outcome {
    // SAFETY: the scheduler exclusively owns the pinned adapter during abort.
    let resolve = unsafe { &mut *(*request).path.cast_mut().cast::<ResolveRequest>() };
    abandon(resolve, reason)
}

fn abandon(resolve: &mut ResolveRequest, reason: u8) -> Outcome {
    resolve.job.take();
    signal(if reason == ABORT_CANCEL { 7 } else { 6 })
}

fn done(outcome: Outcome) -> Step {
    Step {
        outcome,
        ..Step::default()
    }
}

fn other(code: i32) -> Outcome {
    Outcome {
        error: IoError {
            tag: 8,
            code: code as u32,
        },
        ..Outcome::default()
    }
}

fn resolver_error(code: i32) -> Outcome {
    if code == libc::EAI_AGAIN {
        signal(3)
    } else {
        other(code)
    }
}
