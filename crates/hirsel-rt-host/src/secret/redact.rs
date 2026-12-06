//! `secret.redactor` (TLS-5, redaction): a held stream scrubber. Secret bytes
//! are read only inside the sink's issue, so a replay holds no matcher and
//! takes each call's output from its recording.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_net::secret_redact::{self, Redactor};

/// Tape modes of SECRET_MAC for redaction (recording.md).
pub const REDACT_ADD: u8 = 19;
pub const REDACT_FEED: u8 = 20;
pub const REDACT_FINISH: u8 = 21;
pub(crate) const CLOSE_REDACTOR: u8 = u8::MAX - 1;

pub fn is_redact_mode(mode: u8) -> bool {
    (REDACT_ADD..=REDACT_FINISH).contains(&mode)
}

pub(crate) struct State {
    /// Absent until the first issue, and throughout a replay.
    engine: Option<Redactor>,
    pub(crate) secrets: u64,
    /// Bytes read since the last finish: the public half of the stream state.
    pub(crate) fed: u64,
    charges: Vec<Charge>,
}

pub struct RedactRequest<'a> {
    state: *mut State,
    /// The secret an add reads.
    pub secret: Option<&'a Secret>,
    pub chunk: &'a [u8],
    #[cfg(feature = "record")]
    pub secrets: u64,
    pub fed: u64,
}

pub(crate) unsafe fn drop_state(handle: u64) {
    // SAFETY: a Redactor's registry record removes sole ownership before cleanup.
    drop(unsafe { Box::from_raw(handle as *mut State) });
}

/// The redaction inside its frame: the only place the matcher runs.
pub(super) unsafe fn issue(request: &mut Request) -> Outcome {
    // SAFETY: the adapter pins RedactRequest, its state and the output carrier
    // through delivery, and its pre-issue check proved the spare.
    unsafe {
        let args = &*request.path.cast::<RedactRequest<'_>>();
        let state = &mut *args.state;
        let engine = state.engine.get_or_insert_default();
        if request.mode == REDACT_ADD {
            // Only a replaying unit holds a Secret without bytes, and its tape
            // answers in place of this sink.
            let Some((added, secret)) = args
                .secret
                .and_then(|added| Some((added, added.bytes.as_deref()?)))
            else {
                return key::key_error(key::KEY_INVALID);
            };
            if !secret_redact::accepts(secret) {
                return key::key_error(key::KEY_INVALID);
            }
            let Some(class) = added.policy.redact() else {
                return key::key_error(key::KEY_INVALID);
            };
            // The limit admitted the class's matcher before this issue.
            if engine.add(secret, class).is_err() {
                return hirsel_rt_kernel::run_stop::stop_static(b"HostMemory");
            }
            return Outcome::default();
        }
        let buffer = &mut request.buffer;
        let room = if request.mode == REDACT_FEED {
            secret_redact::release(args.fed, args.chunk.len() as u64)
        } else {
            secret_redact::held(args.fed)
        } as usize;
        let spare = if room == 0 {
            &mut []
        } else {
            // The carrier is borrowed exclusively. Its spare may be uninitialized.
            std::slice::from_raw_parts_mut(buffer.data.add(buffer.len).cast(), room)
        };
        let written = if request.mode == REDACT_FEED {
            engine.feed(args.chunk, spare)
        } else {
            engine.finish(spare)
        };
        buffer.len += written;
        Outcome {
            value: written as u64,
            ..Outcome::default()
        }
    }
}

unsafe fn drive(
    context: *mut Context,
    args: &mut RedactRequest<'_>,
    mode: u8,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: the entry points pin the state, the Secret and all carriers.
    unsafe {
        let buffer = if out.is_null() {
            crate::net::empty_buffer()
        } else {
            *out
        };
        let mut request = Request {
            operation: crate::provider::SECRET_MAC,
            mode,
            handle: 0,
            path: std::ptr::from_mut(args).cast::<u8>(),
            path_len: std::mem::size_of::<RedactRequest<'_>>(),
            buffer,
            site,
        };
        let outcome = crate::secret::sink::drive_secret_sink(context, MAC_PROVIDER, &mut request);
        if !out.is_null() {
            (*out).len = request.buffer.len;
        }
        outcome
    }
}

unsafe fn state(context: *mut Context, r: u64) -> *mut State {
    unsafe { (*crate::host_file::files(context)).registry.resolve(r).1 as *mut State }
}

/// Add `s` to `state`: its policy, the work and the charge of its class, then
/// the read. Nothing before the issue depends on the secret's bytes or length.
unsafe fn add(context: *mut Context, state: *mut State, s: u64, site: u64) -> Outcome {
    unsafe {
        let secret = resolve(context, s);
        let Some(max) = secret.policy.redact() else {
            return key::key_error(key::KEY_DENIED);
        };
        // A secret joins between streams: the bytes held now were scanned
        // without it.
        if (*state).fed != 0 {
            return key::key_error(key::KEY_INVALID);
        }
        let needles = secret_redact::needle_bytes(max);
        if !hirsel_rt_kernel::steps::take_work(context, table::PARSE, &[needles], site) {
            return Outcome::CANCELLED;
        }
        let bytes = secret_redact::charge(needles, (*state).secrets == 0);
        let payer = (*context).current.payer();
        if let Err(refused) = payer.admit(Some(bytes)) {
            return key::key_capacity(bytes as usize, refused.available as usize);
        }
        // Dropped, and so refunded, when the delivery refuses the secret.
        let charge = Charge::new(payer, bytes);
        let mut args = RedactRequest {
            state,
            secret: Some(&secret),
            chunk: &[],
            #[cfg(feature = "record")]
            secrets: (*state).secrets,
            fed: 0,
        };
        let outcome = drive(context, &mut args, REDACT_ADD, std::ptr::null_mut(), site);
        if outcome.status == 0 && outcome.error == IoError::OK {
            (*state).secrets += 1;
            (*state).charges.push(charge);
        }
        outcome
    }
}

/// `secret.redactor`: a scrubber for `s`'s needles.
/// # Safety
/// Context is running and the Secret is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_redactor(
    context: *mut Context,
    s: u64,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let state = Box::into_raw(Box::new(State {
            engine: None,
            secrets: 0,
            fed: 0,
            charges: Vec::new(),
        }));
        let outcome = add(context, state, s, site);
        if outcome.status != 0 || outcome.error != IoError::OK {
            drop(Box::from_raw(state));
            return outcome;
        }
        let value = (*crate::host_file::files(context)).registry.held(
            MAC_PROVIDER,
            state as u64,
            CLOSE_REDACTOR,
        );
        Outcome {
            value,
            ..Outcome::default()
        }
    }
}

/// `secret.redactor_add`: the count of secrets the redactor now scrubs.
/// # Safety
/// Context is running, the Redactor is exclusively borrowed and the Secret is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_redactor_add(
    context: *mut Context,
    r: u64,
    s: u64,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let state = state(context, r);
        let outcome = add(context, state, s, site);
        if outcome.status != 0 || outcome.error != IoError::OK {
            return outcome;
        }
        Outcome {
            value: (*state).secrets,
            ..Outcome::default()
        }
    }
}

unsafe fn scrub(
    context: *mut Context,
    r: u64,
    chunk: Option<&[u8]>,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let state = state(context, r);
        let fed = (*state).fed;
        let len = chunk.map_or(0, |chunk| chunk.len() as u64);
        // The room a call needs follows from byte counts alone.
        let room = if chunk.is_some() {
            secret_redact::release(fed, len)
        } else {
            secret_redact::held(fed)
        };
        let spare = ((*out).capacity - (*out).len) as u64;
        if spare < room {
            return key::key_capacity(room as usize, spare as usize);
        }
        if !hirsel_rt_kernel::steps::take_work(context, table::PARSE, &[len.max(room)], site) {
            return Outcome::CANCELLED;
        }
        let mut args = RedactRequest {
            state,
            secret: None,
            chunk: chunk.unwrap_or_default(),
            #[cfg(feature = "record")]
            secrets: (*state).secrets,
            fed,
        };
        let mode = if chunk.is_some() {
            REDACT_FEED
        } else {
            REDACT_FINISH
        };
        let outcome = drive(context, &mut args, mode, out, site);
        if outcome.status == 0 && outcome.error == IoError::OK {
            (*state).fed = if chunk.is_some() { fed + len } else { 0 };
        }
        outcome
    }
}

/// `secret.redact`: read `chunk` and append the bytes it settles to `out`.
/// # Safety
/// Context is running and the Redactor is exclusively borrowed. `chunk` is
/// pinned; `out` is a pinned exclusive Bytes carrier disjoint from it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_redact(
    context: *mut Context,
    r: u64,
    chunk: *const Buffer,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe { scrub(context, r, Some(crate::tls::bytes(&*chunk)), out, site) }
}

/// `secret.redact_finish`: append every held byte to `out` and start a new stream.
/// # Safety
/// Context is running, the Redactor is exclusively borrowed and `out` is a
/// pinned exclusive Bytes carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_redact_finish(
    context: *mut Context,
    r: u64,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe { scrub(context, r, None, out, site) }
}
