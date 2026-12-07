//! An opt-in test launch's ordered guest I/O prefix.
use crate::provider::{Outcome, Request, STEP_DONE, Step};
use hirsel_core_ids::launch::{TEST_IO_ORDINAL_ENV, TEST_IO_REPORT_ENV};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

struct Sweep {
    ordinal: usize,
    prefix: Vec<[u64; 2]>,
    refused: bool,
    undelivered: Option<usize>,
    retries: Vec<(usize, bool)>,
}

static ACTIVE: OnceLock<Mutex<Option<Sweep>>> = OnceLock::new();

pub fn enabled() -> bool {
    ACTIVE.get().is_some()
}

pub struct Run(PathBuf);

impl Run {
    pub fn start() -> Option<Self> {
        let path = std::env::var_os(TEST_IO_REPORT_ENV)?;
        let ordinal = std::env::var(TEST_IO_ORDINAL_ENV).ok()?.parse().ok()?;
        let mut active = ACTIVE
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(active.is_none(), "one I/O sweep per process");
        *active = Some(Sweep {
            ordinal,
            prefix: Vec::new(),
            refused: false,
            undelivered: None,
            retries: Vec::new(),
        });
        Some(Self(path.into()))
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "sweep result the parent reads after the child exits; publishes nothing a reader trusts after a crash"
    )]
    pub fn finish(self, available: u64, handles: usize) -> io::Result<()> {
        #[expect(clippy::unwrap_used, reason = "a live Run has its sweep")]
        let active = ACTIVE
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[expect(clippy::unwrap_used, reason = "a live Run has its sweep")]
        let sweep = active.as_ref().unwrap();
        let pending = self.0.with_extension("tmp");
        let mut file = io::BufWriter::new(std::fs::File::create(&pending)?);
        for word in [available, handles as u64, 0, u64::from(sweep.refused)]
            .into_iter()
            .chain(sweep.prefix.iter().flatten().copied())
        {
            file.write_all(&word.to_le_bytes())?;
        }
        file.flush()?;
        std::fs::rename(pending, &self.0)
    }
}

impl Drop for Run {
    #[expect(clippy::unwrap_used, reason = "a live record has its sweep and key")]
    fn drop(&mut self) {
        ACTIVE
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

/// A guest operation that can try several provider issues before it returns.
/// The record lives until the original guest operation ends, even across a park.
pub struct Attempts(usize);

impl Attempts {
    pub fn enter(key: usize) -> Option<Self> {
        let mut active = ACTIVE
            .get()?
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sweep = active.as_mut()?;
        sweep.retries.push((key, false));
        Some(Self(key))
    }
}

impl Drop for Attempts {
    fn drop(&mut self) {
        #[expect(clippy::unwrap_used, reason = "a live record has its sweep and key")]
        let mut active = ACTIVE
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[expect(clippy::unwrap_used, reason = "a live record has its sweep and key")]
        let retries = &mut active.as_mut().unwrap().retries;
        #[expect(clippy::unwrap_used, reason = "a live record has its sweep and key")]
        let index = retries.iter().position(|&(key, _)| key == self.0).unwrap();
        retries.swap_remove(index);
    }
}

/// Whether an I/O operation issuing in the current guest task is refused.
fn probe(operation: u8, site: u64, request: Option<(usize, usize)>) -> bool {
    let Some(active) = ACTIVE.get() else {
        return false;
    };
    let context = crate::tasks::current_context();
    // SAFETY: a current task pins its context on this thread. Run teardown
    // has no current task, and drop/finalizer I/O must always finish.
    if context.is_null() || unsafe { (*context).finalizing != 0 } {
        return false;
    }
    let mut active = active
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(sweep) = active.as_mut().filter(|sweep| !sweep.refused) else {
        return false;
    };
    if let Some((_, attempt_key)) = request
        && let Some((_, counted)) = sweep
            .retries
            .iter_mut()
            .find(|(key, _)| *key == attempt_key)
        && std::mem::replace(counted, true)
    {
        return false;
    }
    sweep.prefix.push([u64::from(operation), site]);
    if sweep.prefix.len() != sweep.ordinal {
        return false;
    }
    sweep.refused = true;
    sweep.undelivered = request.map(|(request, _)| request);
    true
}

pub fn synchronous(operation: u8, site: u64) -> bool {
    probe(operation, site, None)
}

/// Synthesize completion without entering the provider.
pub fn issue(request: &Request, attempt_key: usize, outcome: Outcome) -> Option<Step> {
    let identity = std::ptr::from_ref(request).addr();
    probe(
        request.operation,
        request.site,
        Some((identity, attempt_key)),
    )
    .then_some(Step {
        kind: STEP_DONE,
        outcome,
        deadline_ns: 0,
    })
}

/// Consume the synthetic completion. No provider owns it, so it cannot
/// publish bytes at delivery or take custody of a consumed handle.
pub(crate) fn take_undelivered(request: *const Request) -> bool {
    let Some(active) = ACTIVE.get() else {
        return false;
    };
    let mut active = active
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(sweep) = active.as_mut() else {
        return false;
    };
    if sweep.undelivered == Some(request.addr()) {
        sweep.undelivered = None;
        true
    } else {
        false
    }
}
