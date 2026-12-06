//! In-process `Process` stop provider for embedded Places (no SIGINT/SIGTERM signal handlers).
use hirsel_rt_host::provider::deliver;
use hirsel_rt_kernel::provider::{Outcome, Provider, Request, STEP_PENDING, Step, Wait};
use hirsel_rt_kernel::run_stop::Execution;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(super) struct StopState {
    pub(super) stopped: bool,
    pub(super) tokens: BTreeSet<u64>,
}

pub(crate) struct EmbedStopProvider {
    pub(super) state: Arc<Mutex<StopState>>,
    provider: Provider,
}

// SAFETY: `provider.state` points to the pinned `Arc<Mutex<StopState>>` inside this struct.
unsafe impl Send for EmbedStopProvider {}
unsafe impl Sync for EmbedStopProvider {}

impl EmbedStopProvider {
    pub(crate) fn new() -> Box<Self> {
        let state = Arc::new(Mutex::new(StopState::default()));
        let ptr = Arc::as_ptr(&state).cast_mut().cast();
        Box::new(Self {
            state,
            provider: Provider {
                state: ptr,
                wait: embed_stop_wait,
                issue: embed_stop_issue,
                resume: embed_stop_issue,
                abort: embed_stop_abort,
                deliver,
            },
        })
    }

    pub(crate) fn provider_ptr(&self) -> *const Provider {
        &self.provider
    }
}

pub(super) fn notify_process_stop(state: &Mutex<StopState>, owner: &Execution) {
    let tokens = {
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.stopped = true;
        std::mem::take(&mut state.tokens)
    };
    for token in tokens {
        hirsel_rt_kernel::readiness::ready_execution(&owner.generation.end, token);
    }
}

unsafe extern "C" fn embed_stop_wait(_: *mut u8, _: *mut Request, _: u64) -> Wait {
    Wait::default()
}

unsafe extern "C" fn embed_stop_issue(state: *mut u8, _: *mut Request, token: u64) -> Step {
    // SAFETY: `EmbedStopProvider` pins `Mutex<StopState>` for the whole generation.
    let mut g = unsafe { &*state.cast::<Mutex<StopState>>() }
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if g.stopped {
        Step::default()
    } else {
        g.tokens.insert(token);
        Step {
            kind: STEP_PENDING,
            ..Step::default()
        }
    }
}

unsafe extern "C" fn embed_stop_abort(
    state: *mut u8,
    _: *mut Request,
    token: u64,
    _: u8,
) -> Outcome {
    // SAFETY: `EmbedStopProvider` pins `Mutex<StopState>` for the whole generation.
    unsafe { &*state.cast::<Mutex<StopState>>() }
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .tokens
        .remove(&token);
    Outcome::CANCELLED
}
