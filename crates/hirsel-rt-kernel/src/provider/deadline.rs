//! Where an operation's deadline stands on its Clock capability.
use super::{Buffer, Provider, Request};
use std::ptr;

pub enum DeadlineSite {
    /// The provider's OP or DONE supplies its whole transition on replay.
    Provider,
    /// An uncrossed port recomputes its own transition around this answer.
    Served { operation: u8, resume: bool },
}

impl DeadlineSite {
    /// # Safety
    /// The operation pins its clock, request and token until the wait returns.
    #[inline(always)]
    pub unsafe fn query(self, until: Option<(Provider, u64, u64)>, token: u64) -> Due {
        match self {
            Self::Provider => unsafe { sample(until, token) },
            Self::Served { operation, resume } => {
                #[cfg(feature = "record")]
                {
                    let phase = if resume {
                        hirsel_tape_format::Phase::Resume
                    } else {
                        hirsel_tape_format::Phase::Issue
                    };
                    crate::recording::observe_deadline(operation, until, phase, &mut || unsafe {
                        sample(until, token)
                    })
                }
                #[cfg(not(feature = "record"))]
                {
                    let _ = (operation, resume);
                    unsafe { sample(until, token) }
                }
            }
        }
    }
}

/// Where a network deadline stands (CONC-7): the deadline lives on its own
/// Clock's timers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Due {
    /// No deadline.
    Never,
    /// Reached: the operation times out.
    Passed,
    /// Not reached; the scheduler's timer fires at this host deadline.
    Host(u64),
    /// A replay supplies the expiry at a later scheduler pump.
    #[cfg(feature = "record")]
    RecordedHost,
    /// Not reached; the clock itself readies the operation's token when it is
    /// (a virtual clock's `advance_to`). No host timer stands in for it.
    Clock,
}
impl Due {
    pub fn host(self) -> Option<u64> {
        match self {
            Due::Host(at) => Some(at),
            _ => None,
        }
    }
}

unsafe extern "Rust" {
    /// Remove the timer a completed operation registered under its token on a
    /// provided Clock; any other provider keeps none.
    #[link_name = "hirsel_rt_provider_retire_deadline"]
    fn retire_provided(provider: &Provider, token: u64);
}

fn deadline_source(provider: Provider, clock: u64) -> Option<(Provider, u64)> {
    // Deadline scheduling is outside the program's taped clock reads.
    #[cfg(feature = "record")]
    if crate::recording::owns(&provider) {
        return crate::recording::source(&provider, clock);
    }
    Some((provider, clock))
}

/// Retire a completed operation's timer on a provided clock.
/// # Safety
/// The clock provider and handle in `until` are live.
pub unsafe fn retire_deadline(until: Option<(Provider, u64, u64)>, token: u64) {
    if let Some((provider, clock, _)) = until
        && let Some((provider, _)) = deadline_source(provider, clock)
    {
        // SAFETY: the caller pins the clock through retirement.
        unsafe { retire_provided(&provider, token) };
    }
}

/// The deadline `until` for the operation `token`. On the OS clock it is the
/// program deadline plus the provider's epoch, as `sleep_wait` converts it,
/// against a fresh host read. Any other clock answers its own SLEEP_UNTIL wait
/// for this token: ready when reached, Until in the scheduler's domain, or
/// Park, after which the clock readies the token when the deadline is reached.
/// Host time never translates another clock's reading.
unsafe fn sample(until: Option<(Provider, u64, u64)>, token: u64) -> Due {
    unsafe {
        let Some((p, clock, at)) = until else {
            return Due::Never;
        };
        let Some((p, clock)) = deadline_source(p, clock) else {
            return Due::Never;
        };
        let host = |at: u64| {
            if at <= crate::tasks::clock::monotonic_ns() {
                Due::Passed
            } else {
                Due::Host(at)
            }
        };
        if let Some(epoch) = super::os_epoch(&p) {
            return host(epoch.saturating_add(at));
        }
        let mut bytes = at.to_ne_bytes();
        let mut r = Request {
            operation: hirsel_core_ids::host_op::SLEEP_UNTIL,
            mode: 0,
            handle: clock,
            path: ptr::null(),
            path_len: 0,
            buffer: Buffer {
                data: bytes.as_mut_ptr(),
                len: 8,
                capacity: 8,
            },
            site: 0,
        };
        let w = (p.wait)(p.state, &mut r, token);
        match w.kind {
            super::WAIT_READY => Due::Passed,
            super::WAIT_UNTIL => host(w.deadline_ns),
            _ => Due::Clock,
        }
    }
}
