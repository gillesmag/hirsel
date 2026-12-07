//! CAP-8 issue/delivery seam. Host adapters and scripted adapters use the same ABI.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use hirsel_rt_kernel::{Context, cause, causes, tasks::ProviderDelivery};

pub use hirsel_core_ids::host_op::*;

use hirsel_rt_kernel::provider::*;

/// Whether the compiler provider serves `operation`.
pub fn compiler_operation(operation: u8) -> bool {
    matches!(
        operation,
        CHECK_LIBRARY
            | COMPILE_MODULE
            | COMPILER_EVALUATE
            | ADMIT_MODULE
            | COMPILER_READ_SOURCE
            | COMPILER_LIBRARY_PIPE
            | COMPILER_CHECK_LIBRARY_INPUT
    )
}

/// The error tag of an exhausted random tape or a withdrawn provide cell
/// (MEM-24): `admit` turns it into `Bounds` at issue.
pub const TAPE_BOUNDS: u8 = 255;

/// Root designations are distinct from derived object keys and aligned rule pointers.
pub const PORT_ROOT: u64 = 1 << 63;

/// The outcome of an operation on a withdrawn cell, which `admit` turns into
/// `Bounds` at issue.
pub const WITHDRAWN: Outcome = Outcome {
    value: 0,
    error: IoError {
        tag: TAPE_BOUNDS,
        code: 0,
    },
    written: 0,
    status: 0,
    kind: 0,
};

/// A hand's operation on a withdrawn cell fails with `Bounds` (MEM-24).
/// # Safety
/// Context is running.
pub unsafe fn withdrawn(context: *mut Context, site: u64) -> Outcome {
    unsafe { bounds(context, site) }
}

/// An operand outside what its operation admits stops the run with `Bounds`.
/// # Safety
/// Context is running.
pub unsafe fn bounds(context: *mut Context, site: u64) -> Outcome {
    // SAFETY: a running context records the cause.
    unsafe { causes::record(&mut *context, cause::Cause::new(cause::BOUNDS, site)) };
    Outcome::CANCELLED
}

/// What a retired word designates: its closes succeed and every other
/// operation fails with Bounds at issue.
pub struct Retired(pub Provider);
// SAFETY: the provider has no state.
unsafe impl Sync for Retired {}
pub static RETIRED: Retired = Retired(Provider {
    state: std::ptr::null_mut(),
    wait: retired_wait,
    issue: retired_issue,
    resume: retired_issue,
    abort: retired_abort,
    deliver: retired_deliver,
});
unsafe extern "C" fn retired_wait(_: *mut u8, _: *mut Request, _: u64) -> Wait {
    Wait::default()
}
unsafe extern "C" fn retired_issue(_: *mut u8, request: *mut Request, _: u64) -> Step {
    // SAFETY: the caller pins the request.
    let outcome = match unsafe { (*request).operation } {
        CLOSE | CLOSE_CELL | CLOSE_SERVED | CLOSE_CALL | RELEASE => Outcome::default(),
        _ => WITHDRAWN,
    };
    Step {
        outcome,
        ..Step::default()
    }
}
unsafe extern "C" fn retired_abort(_: *mut u8, _: *mut Request, _: u64, _: u8) -> Outcome {
    Outcome::default()
}
unsafe extern "C" fn retired_deliver(_: *mut u8, _: *mut Request, outcome: Outcome) -> Outcome {
    outcome
}

/// Whether `provider` is the retired word's.
pub fn retired(provider: &Provider) -> bool {
    std::ptr::fn_addr_eq(provider.issue, RETIRED.0.issue)
}

#[cfg(feature = "prof")]
#[unsafe(export_name = "hirsel_rt_provider_os_owns")]
fn os_owns(provider: &Provider) -> bool {
    crate::os::owns(provider)
}

/// # Safety
/// As for `issue`, after a parked task received its turn.
#[unsafe(export_name = "hirsel_rt_provider_issue_parked")]
#[inline]
unsafe fn issue_parked(provider: &Provider, request: *mut Request, token: u64) -> Step {
    #[cfg(feature = "prof")]
    let _callback =
        hirsel_rt_kernel::prof::Callback::begin(token, hirsel_rt_kernel::prof::Phase::Issue);
    unsafe { issue(provider, request, token) }
}

/// # Safety
/// Provider and request obey the pinned callback contract for a first issue.
#[unsafe(export_name = "hirsel_rt_provider_issue")]
#[inline]
pub unsafe fn issue(provider: &Provider, request: *mut Request, token: u64) -> Step {
    unsafe {
        #[cfg(any(feature = "charge-observation", feature = "unit-check"))]
        if hirsel_rt_kernel::io_sweep::enabled()
            && let Some(step) = sweep_issue(provider, &*request)
        {
            return step;
        }
        if (*request).operation == SCRAM {
            #[cfg(feature = "record")]
            let live = !hirsel_rt_kernel::recording::owns(provider);
            #[cfg(not(feature = "record"))]
            let live = true;
            if live {
                crate::scram::issue(&*request);
            }
        }
        (provider.issue)(provider.state, request, token)
    }
}

#[cfg(any(feature = "charge-observation", feature = "unit-check"))]
unsafe fn sweep_issue(provider: &Provider, request: &Request) -> Option<Step> {
    let operation = request.operation;
    let error = match operation {
        OPEN | READ | WRITE | TRY_LOCK | TRY_LOCK_SHARED | UNLOCK | MKDIR | MKDTEMP | MKSTEMP
        | REMOVE | REMOVE_TREE | STDOUT | STDERR | RENAME | RENAME_DIR | SYNC | SYNC_DIR
        | READ_AT | WRITE_AT | ZERO_AT | ZERO_EXTENSION | DIR_WINDOWS_BACKED | OPEN_DIR
        | ENTRIES | NEXT_ENTRIES | STAT | STAT_FILE => {
            // SAFETY: the provider issue contract pins the OS file request.
            if crate::os::owns(provider)
                && !unsafe { crate::os::path::request_path_allowed(request) }
            {
                return None;
            }
            IoError::from_errno(libc::EIO)
        }
        EXEC_SPAWN | EXEC_WAIT | EXEC_SIGNAL | EXEC_RESIZE => {
            crate::exec_runtime::failure(4, libc::EIO as u32).error
        }
        STDIN_READ | STDIN_SECRET => crate::stdin::other(libc::EIO as u32).error,
        PLACES_CALL => IoError::from_errno(libc::EIO),
        CRED_FETCH => crate::cred::sweep_error(),
        // The OS checks public-only destinations against its live addresses.
        // That provider probes after this check, in its first connect attempt.
        CONNECT if std::ptr::fn_addr_eq(provider.issue, crate::os::ISSUE) => return None,
        op if net_operation(op) || unix_operation(op) || udp_operation(op) => {
            crate::os_net::error(libc::EIO).error
        }
        // Clock/random and virtual bookkeeping have no typed I/O error.
        _ => return None,
    };
    let attempt_key = if matches!(operation, LISTEN | UDP_BIND | UDP_BIND_GROUP) {
        request.path.addr()
    } else {
        std::ptr::from_ref(request).addr()
    };
    hirsel_rt_kernel::io_sweep::issue(
        request,
        attempt_key,
        Outcome {
            error,
            ..Outcome::default()
        },
    )
}

/// # Safety
/// All pointers and buffer extents are the emitter's live borrowed operands, and
/// the provider is installed. Callbacks obey the operation's custody contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host(
    context: *mut Context,
    provider: *const Provider,
    request: *mut Request,
) -> Outcome {
    // SAFETY: forwarded caller contract.
    unsafe {
        drive_with(context, provider, request, None, |provider, request| {
            crate::net::authorize(context, provider, request)
        })
    }
}

/// A clock read (WALL_MS, MONO_NS or BOOT_NS). On the OS provider this call form runs
/// its `wait`, `issue` and `deliver` bodies directly: a clock read never waits,
/// parks or is a cancellation point, so it takes no token and no pending state,
/// and reads on the task's stack (`os::clock`). Every other provider takes
/// `drive`. Either form passes the same entry and replay boundary (CAP-5, CAP-8).
/// # Safety
/// Same contract as `hirsel_core_host`, for a clock request.
#[inline(always)]
pub(crate) unsafe fn clock(
    context: *mut Context,
    provider: *const Provider,
    request: *mut Request,
) -> Outcome {
    // SAFETY: forwarded caller contract.
    unsafe {
        if !crate::os::owns(&*provider) {
            return drive(context, provider, request, None);
        }
        hirsel_rt_kernel::process::deny_describe_capability(context);
        hirsel_rt_kernel::tasks::before_provider_entry();
        #[cfg(feature = "unit-check")]
        crate::os::probe::note_outside(crate::os::probe::WAIT, request, 0);
        let outcome = crate::os::clock((*provider).state, request);
        #[cfg(feature = "unit-check")]
        {
            let answer = crate::os::probe::answer(&outcome);
            crate::os::probe::note(crate::os::probe::ISSUE, request, answer);
            crate::os::probe::note(crate::os::probe::DELIVER, request, answer);
        }
        outcome
    }
}

/// Run one operation through C, W, I and D. Returns the outcome `deliver`
/// returned and records in `issued` the one the provider produced (issue,
/// resume or abort); or returns Cancelled, recording nothing, when the
/// operation ended before issue: in C, cancelled in W, or refused for bounds.
/// Nothing recorded means the provider never saw the operation issued, so
/// whatever it would have consumed is still the caller's (host_file CLOSE).
/// # Safety
/// Same contract as `hirsel_core_host`.
#[inline(always)]
pub unsafe fn drive(
    context: *mut Context,
    provider: *const Provider,
    request: *mut Request,
    issued: Option<&mut Option<Outcome>>,
) -> Outcome {
    // SAFETY: forwarded, for operations that need no Net authorization.
    unsafe { drive_with(context, provider, request, issued, |_, _| None) }
}

#[inline(always)]
pub(crate) unsafe fn drive_with(
    context: *mut Context,
    provider: *const Provider,
    request: *mut Request,
    issued: Option<&mut Option<Outcome>>,
    authorize: impl FnOnce(&Provider, &mut Request) -> Option<Outcome>,
) -> Outcome {
    // SAFETY: forwarded; the stackful form always ends with an outcome.
    unsafe {
        let delivery = ProviderDelivery {
            issued,
            aborted: None,
        };
        #[expect(
            clippy::unreachable,
            reason = "the stackful form always ends with an outcome"
        )]
        let outcome = admit::<false>(context, provider, request, delivery, authorize)
            .unwrap_or_else(|| unreachable!("a stackful operation never returns parked"));
        outcome
    }
}

/// Drives a row that returns cancellation as an error value.
/// # Safety
/// Same contract as `drive`.
pub(crate) unsafe fn drive_cancellable(
    context: *mut Context,
    provider: *const Provider,
    request: *mut Request,
    aborted: IoError,
) -> Outcome {
    // SAFETY: forwarded; the stackful form always ends with an outcome.
    unsafe {
        let delivery = ProviderDelivery {
            issued: None,
            aborted: Some(aborted),
        };
        #[expect(
            clippy::unreachable,
            reason = "the stackful form always ends with an outcome"
        )]
        let outcome = admit::<false>(context, provider, request, delivery, |_, _| None)
            .unwrap_or_else(|| unreachable!("a stackful operation never returns parked"));
        outcome
    }
}
/// A Net operation in the returnable form (`net::returnable_op`): the same
/// entry, replay boundary, cancellation, bounds and authorization as
/// `hirsel_core_host`, once. None means it parked in the task's frame record.
/// # Safety
/// As `hirsel_core_host`; the request lives in the current task's frame record.
pub(crate) unsafe fn returnable(
    context: *mut Context,
    provider: *const Provider,
    request: *mut Request,
) -> Option<Outcome> {
    // SAFETY: forwarded caller contract.
    unsafe {
        admit::<true>(
            context,
            provider,
            request,
            ProviderDelivery::default(),
            |provider, request| crate::net::authorize(context, provider, request),
        )
    }
}
#[inline(always)]
unsafe fn admit<const RETURNABLE: bool>(
    context: *mut Context,
    provider: *const Provider,
    request: *mut Request,
    delivery: ProviderDelivery<'_>,
    authorize: impl FnOnce(&Provider, &mut Request) -> Option<Outcome>,
) -> Option<Outcome> {
    // SAFETY: exclusively borrowed task context/request for this operation.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let operation = (*request).operation;
        #[cfg(feature = "record")]
        if operation == PORT_NEXT {
            hirsel_rt_kernel::tasks::before_port_next_entry(&*provider);
        } else {
            hirsel_rt_kernel::tasks::before_provider_entry();
        }
        let site = (*request).site;
        if cancellation_point(operation) {
            if let Some(error) = delivery.aborted {
                if hirsel_rt_kernel::tasks::check_abort(context, site) {
                    return Some(Outcome {
                        error,
                        ..Default::default()
                    });
                }
            } else if hirsel_rt_kernel::tasks::check_cancel(context, site) != 0 {
                return Some(Outcome::CANCELLED);
            }
            let request = &*request;
            if (operation == RANDOM && request.buffer.capacity == 0)
                || (matches!(operation, MKDTEMP | MKSTEMP)
                    && request.buffer.capacity.saturating_sub(request.buffer.len) < 32)
                || (operation == NEXT_ENTRIES
                    && request.buffer.capacity.saturating_sub(request.buffer.len)
                        < hirsel_core_ids::dir_port::ENTRY_RECORD_MAX)
                || (operation == WRITE_AT
                    && request
                        .offset()
                        .checked_add(request.buffer.len as u64)
                        .is_none())
            {
                causes::record(&mut *context, cause::Cause::new(cause::BOUNDS, site));
                return Some(Outcome::CANCELLED);
            }
        }
        if operation == ZERO_AT {
            let request = &*request;
            let at = request.offset();
            let len = request.zero_len();
            let error = if !matches!(request.mode, 1 | 3 | 4 | MODE_DURABLE | MODE_DIRECT) {
                libc::EACCES
            } else if request.mode == MODE_DIRECT
                && (!at.is_multiple_of(DIRECT_ALIGNMENT) || !len.is_multiple_of(DIRECT_ALIGNMENT))
            {
                libc::EINVAL
            } else if at.checked_add(len).is_none_or(|end| end > i64::MAX as u64) {
                libc::EFBIG
            } else {
                0
            };
            if error != 0 {
                return Some(Outcome {
                    error: IoError::from_errno(error),
                    ..Outcome::default()
                });
            }
        }
        if (*request).mode == MODE_READ_DEVICE && matches!(operation, READ | READ_AT) {
            let r = &*request;
            let b = &r.buffer;
            let align = DEVICE_READ_EXTENT as usize;
            if operation != READ_AT
                || !r.offset().is_multiple_of(u64::from(DEVICE_READ_EXTENT))
                || !b.data.wrapping_add(b.len).addr().is_multiple_of(align)
                || !b.capacity.saturating_sub(b.len).is_multiple_of(align)
            {
                return Some(Outcome {
                    error: IoError::from_errno(libc::EINVAL),
                    ..Outcome::default()
                });
            }
        }
        if operation == WRITE_AT && (*request).mode == MODE_DIRECT {
            let request = &*request;
            let aligned = |n: u64| n.is_multiple_of(DIRECT_ALIGNMENT);
            if !aligned(request.offset())
                || !aligned(request.buffer.len as u64)
                || !aligned(request.buffer.data.addr() as u64)
            {
                return Some(Outcome {
                    error: IoError::from_errno(libc::EINVAL),
                    ..Outcome::default()
                });
            }
        }
        if (operation == READ_AT && !matches!((*request).mode, 0 | 4 | MODE_READ_DEVICE))
            || (operation == WRITE_AT
                && !matches!((*request).mode, 1 | 3 | 4 | MODE_DURABLE | MODE_DIRECT))
        {
            return Some(Outcome {
                error: IoError::from_errno(libc::EACCES),
                ..Outcome::default()
            });
        }
        if crate::provider::retired(&*provider)
            && !matches!(
                operation,
                CLOSE | RELEASE | CLOSE_CALL | CLOSE_SERVED | CLOSE_CELL
            )
        {
            return Some(crate::provider::withdrawn(context, site));
        }
        if matches!(operation, CONNECT | LISTEN | RESOLVE | EXEC_SPAWN)
            && !crate::port::grant_live(&*provider, (*request).handle)
        {
            return Some(crate::provider::withdrawn(context, site));
        }
        if let Some(refusal) = authorize(&*provider, &mut *request) {
            return Some(refusal);
        }
        let outcome = if RETURNABLE {
            hirsel_rt_kernel::tasks::provider_operation_returnable(context, &*provider, request)
        } else {
            Some(hirsel_rt_kernel::tasks::provider_operation(
                context, &*provider, request, delivery,
            ))
        };
        // An exhausted random tape or a withdrawn provide cell (MEM-24) fails
        // with Bounds; a replay sees the recorded answer and fails alike.
        outcome.map(|o| {
            if o.error.tag == TAPE_BOUNDS {
                withdrawn(context, site)
            } else {
                o
            }
        })
    }
}

/// `deliver` as a provider callback, for recognising the OS provider's own.
pub(crate) const DELIVER: unsafe extern "C" fn(*mut u8, *mut Request, Outcome) -> Outcome = deliver;
/// Delivery for the OS provider. Recorders replace it to capture result bytes.
/// Never inlined, so it has one address and `DELIVER` recognises it: a small
/// function is otherwise copied into each codegen unit that names it.
/// # Safety
/// Same borrowed request and state contract as Provider::deliver.
#[unsafe(export_name = "hirsel_rt_provider_os_deliver")]
#[inline(never)]
pub unsafe extern "C" fn deliver(_: *mut u8, _request: *mut Request, result: Outcome) -> Outcome {
    #[cfg(feature = "unit-check")]
    crate::os::probe::note(
        crate::os::probe::DELIVER,
        _request,
        crate::os::probe::answer(&result),
    );
    result
}

/// Callbacks for test providers whose operations are always Ready and Done:
/// the scheduler never resumes or aborts them (REPLAY-SPEC section 3).
#[cfg(feature = "unit-check")]
pub mod immediate {
    use super::*;
    pub unsafe extern "C" fn wait(_: *mut u8, _: *mut Request, _: u64) -> Wait {
        Wait::default()
    }
    #[expect(clippy::unreachable, reason = "immediate ops never pend")]
    pub unsafe extern "C" fn resume(_: *mut u8, _: *mut Request, _: u64) -> Step {
        unreachable!("an immediate provider never answers Pending")
    }
    #[expect(clippy::unreachable, reason = "immediate ops never pend")]
    pub unsafe extern "C" fn abort(_: *mut u8, _: *mut Request, _: u64, _: u8) -> Outcome {
        unreachable!("an immediate provider never answers Pending")
    }
}
