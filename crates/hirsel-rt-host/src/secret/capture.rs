//! Capture one synchronous opaque media operation at the unit's replay point.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use hirsel_core_ids::host_op::MEDIA_CAPTURE;
use hirsel_rt_kernel::{
    Context,
    provider::{Buffer, Outcome, Provider, Request, STEP_DONE, Step},
};
use hirsel_tape_format::{Args, Out, Status, put_varint};

#[derive(Clone, Copy)]
pub enum Delivery {
    Ticket {
        bytes: usize,
        open: bool,
    },
    Child {
        // The refusals, as (tag, code), that are deliveries: a length `Invalid`, and for a
        // send SFrame import the registry's `Spent`. Each consumes the secret.
        refusals: &'static [(u8, u64)],
    },
    Import {
        send_key: bool,
    },
    Scalar {
        max: u64,
    },
    Packet {
        value: u64,
        bytes: usize,
        // The adapter derives the permitted reason from the pinned input:
        // 1 for short input or 2 for a tag mismatch.
        tampered: Option<u32>,
    },
    /// A public answer: `value` with `bytes` of payload, or one of `refusals` as
    /// (tag, code) with neither.
    Public {
        value: u64,
        bytes: usize,
        refusals: &'static [(u8, u64)],
    },
}

pub(crate) struct Capture<'a> {
    args: Args,
    delivery: Delivery,
    live: &'a mut dyn FnMut(&mut Buffer) -> Outcome,
}

pub const PROVIDER: Provider = Provider {
    issue: issue_live,
    ..super::MAC_PROVIDER
};

unsafe extern "C" fn issue_live(_: *mut u8, request: *mut Request, _: u64) -> Step {
    // SAFETY: the adapter pins the exclusive request and callback through delivery.
    let request = unsafe { &mut *request };
    let call = unsafe { &mut *request.path.cast_mut().cast::<Capture<'_>>() };
    Step {
        kind: STEP_DONE,
        outcome: (call.live)(&mut request.buffer),
        deadline_ns: 0,
    }
}

/// # Safety
/// The context and carrier stay live through delivery. The operation pins
/// its public inputs, and the callback only writes the carrier's spare.
pub unsafe fn issue(
    context: *mut Context,
    operation: u8,
    args: Args,
    delivery: Delivery,
    output: &mut Buffer,
    mut live: impl FnMut(&mut Buffer) -> Outcome,
    site: u64,
) -> Outcome {
    let mut call = Capture {
        args,
        delivery,
        live: &mut live,
    };
    let mut request = Request {
        operation: MEDIA_CAPTURE,
        mode: operation,
        handle: 0,
        path: (&raw mut call).cast(),
        path_len: size_of::<Capture<'_>>(),
        buffer: *output,
        site,
    };
    // SAFETY: all operands and the synchronous closure live through the call.
    let result = unsafe { super::sink::drive_secret_sink(context, PROVIDER, &mut request) };
    *output = request.buffer;
    result
}

/// Hash public inputs before any overlapping destination can be mutated.
pub fn arguments(operation: u8, spare: u64, inputs: &[&[u8]]) -> Args {
    let mut head = vec![operation];
    put_varint(&mut head, spare);
    for part in inputs {
        put_varint(&mut head, part.len() as u64);
    }
    let mut parts = Vec::with_capacity(inputs.len() + 1);
    parts.push(head.as_slice());
    parts.extend_from_slice(inputs);
    Args::of_parts(&parts)
}

/// # Safety
/// The operation is MEDIA_CAPTURE and the adapter still pins its descriptor.
pub unsafe fn canonical(request: &Request) -> Args {
    let call = unsafe { &*request.path.cast::<Capture<'_>>() };
    let output = request.buffer.capacity - request.buffer.len;
    call.args.clone().buffered([output as u64, 0])
}

/// # Safety
/// The operation is MEDIA_CAPTURE with a live descriptor.
pub unsafe fn creates_child(request: &Request) -> bool {
    let call = unsafe { &*request.path.cast::<Capture<'_>>() };
    matches!(
        call.delivery,
        Delivery::Child { .. } | Delivery::Import { .. } | Delivery::Ticket { open: true, .. }
    )
}

/// Validate the operation's complete delivery before replay touches any caller storage.
/// # Safety
/// The operation is MEDIA_CAPTURE with a live descriptor.
pub unsafe fn valid(request: &Request, answer: &Out, event: u64) -> bool {
    let call = unsafe { &*request.path.cast::<Capture<'_>>() };
    let error = answer.status.error();
    match (call.delivery, answer.status) {
        (Delivery::Ticket { open, bytes }, Status::Ok) => {
            answer.value == if open { event } else { bytes as u64 } && answer.payload.len() == bytes
        }
        (Delivery::Ticket { open, .. }, Status::Error { .. }) => {
            answer.value == 0
                && answer.payload.is_empty()
                && (error == (2, 0) || (open && error == (3, 0)))
        }

        (Delivery::Child { .. } | Delivery::Import { .. }, Status::Ok) => {
            answer.value == event && answer.payload.is_empty()
        }
        (Delivery::Import { send_key }, Status::Error { .. }) => match error {
            (5, 1) => import_capacity(answer).is_some(),
            (2, 0 | 1) | (4, 1) => answer.value == 0 && answer.payload.is_empty(),
            (4, 0) if send_key => answer.value == 0 && answer.payload.is_empty(),
            _ => false,
        },
        (Delivery::Scalar { max }, Status::Ok) => answer.value <= max && answer.payload.is_empty(),
        (Delivery::Child { refusals }, Status::Error { .. }) => {
            answer.value == 0 && refusals.contains(&error) && answer.payload.is_empty()
        }
        (
            Delivery::Packet {
                value,
                bytes,
                tampered,
            },
            Status::Ok,
        ) => tampered != Some(1) && answer.value == value && answer.payload.len() == bytes,
        (
            Delivery::Packet {
                tampered: Some(reason),
                ..
            },
            Status::Error { .. },
        ) => answer.value == 0 && error == (4, u64::from(reason)) && answer.payload.is_empty(),
        (Delivery::Public { value, bytes, .. }, Status::Ok) => {
            answer.value == value && answer.payload.len() == bytes
        }
        (Delivery::Public { refusals, .. }, Status::Error { .. }) => {
            answer.value == 0 && refusals.contains(&error) && answer.payload.is_empty()
        }
        _ => false,
    }
}

pub fn import_capacity(answer: &Out) -> Option<u64> {
    if answer.status != (Status::Error { tag: 5, code: 1 }) {
        return None;
    }
    let mut payload = hirsel_tape_format::Cursor::new(&answer.payload);
    let available = payload.varint().ok()?;
    (payload.done() && available < answer.value).then_some(available)
}
