use super::*;
use hirsel_rt_kernel::cause;

/// `provide.payload(c, field, mut out)`: append the field's bytes while the
/// call is unsettled (a settled call's caller storage is gone: nothing); a
/// short spare capacity raises Bounds before copying anything.
/// # Safety
/// Context is running, `call` is a live `Call` key and `out` a live mutable
/// Bytes carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_call_payload(
    context: *mut Context,
    call: u64,
    field: u64,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { hirsel_core_call_payload_prefix(context, call, field, u64::MAX, out, site) }
}

/// `provide.payload_prefix(c, field, max, mut out)`: append at most `max`
/// bytes of an unsettled call's field and return the omitted byte count in `value`.
/// # Safety
/// Context is running, `call` is a live `Call` key and `out` a live mutable
/// Bytes carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_call_payload_prefix(
    context: *mut Context,
    call: u64,
    field: u64,
    max: u64,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded; an unsettled call's caller is parked, so its request
    // and the bytes it borrows are pinned.
    unsafe {
        #[cfg(feature = "record")]
        let recorded = {
            use crate::tape::dir_calls;
            let (provider, id) = files(context).registry.resolve(call);
            let mut args = Vec::new();
            hirsel_tape_format::put_varint(&mut args, field);
            hirsel_tape_format::put_varint(&mut args, max);
            hirsel_tape_format::put_varint(
                &mut args,
                (*out).capacity.saturating_sub((*out).len) as u64,
            );
            let args = hirsel_tape_format::Args::of(&args);
            if let Some(outcome) = dir_calls::payload(&provider, id, args.clone(), field, |from| {
                append(context, site, max, &mut *out, from)
            }) {
                return outcome;
            }
            dir_calls::recorded(&provider, id).map(|call| (call, args))
        };
        let (port, id, _) = transport::call_of(context, call);
        let port = lock(port);
        let c = &port.calls[&id];
        let settled = c.finished || c.answer.is_some();
        let outcome = if settled {
            Outcome::default()
        } else {
            append(
                context,
                site,
                max,
                &mut *out,
                field_bytes(port.vocab, c, field),
            )
        };
        drop(port);
        #[cfg(feature = "record")]
        if let Some((call, args)) = recorded {
            use hirsel_tape_format::{CallAction, CallResult};
            let result = if settled {
                CallResult::Settled
            } else {
                CallResult::Success(0)
            };
            call.observe(CallAction::Payload, args, result);
        }
        outcome
    }
}

unsafe fn append(
    context: *mut Context,
    site: u64,
    max: u64,
    out: &mut Buffer,
    from: &[u8],
) -> Outcome {
    let count = (from.len() as u64).min(max) as usize;
    // SAFETY: the input is pinned and disjoint from the caller's writable spare.
    unsafe {
        if out.capacity.saturating_sub(out.len) < count {
            causes::record(&mut *context, cause::Cause::new(cause::BOUNDS, site));
            return Outcome::CANCELLED;
        }
        if count != 0 {
            ptr::copy_nonoverlapping(from.as_ptr(), out.data.add(out.len), count);
            out.len += count;
        }
        Outcome {
            value: (from.len() - count) as u64,
            written: count as u64,
            ..Outcome::default()
        }
    }
}
