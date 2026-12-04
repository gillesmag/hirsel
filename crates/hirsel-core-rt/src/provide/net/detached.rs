//! NET-20: a served socket's call that no task waits on. A shared receive
//! owns the request and the storage it borrows; the port holds the call as
//! any other, and its settling names the call to the shared receive instead
//! of readying a task.
use super::super::*;
use super::net_port;
use hirsel_rt_host::net::Completions;
use std::sync::Arc;

/// A detached call's token bit, which no operation's token has.
pub(in crate::provide) const DETACHED: u64 = 1 << 63;

/// Each unsettled or uncollected detached call's shared receive.
static WAKES: Mutex<BTreeMap<u64, Arc<Completions>>> = Mutex::new(BTreeMap::new());

/// A detached call settled: tell its shared receive, once.
pub(in crate::provide) fn completed(token: u64) {
    let wake = lock(&WAKES).get(&token).cloned();
    if let Some(wake) = wake {
        wake.complete(token);
    }
}

/// # Safety
/// `request` and all it borrows stay in place until `detached_collect`
/// returns the call's outcome.
#[unsafe(export_name = "hirsel_rt_port_detach")]
unsafe fn detach(
    provider: &Provider,
    request: *mut Request,
    token: u64,
    wake: &Arc<Completions>,
) -> Option<Outcome> {
    let denied = Outcome {
        error: IoError { tag: 1, code: 0 },
        ..Outcome::default()
    };
    let Some(port) = net_port(provider) else {
        return Some(denied);
    };
    let mut p = lock(port);
    // SAFETY: the shared receive pins its request.
    let call = unsafe { &*request };
    if p.vocab != Vocab::Net {
        return Some(denied);
    }
    if p.withdrawn.is_some() || p.sealed || p.stale(call) {
        return Some(p.closed);
    }
    let Some(words) = p.words(call) else {
        return Some(denied);
    };
    let id = p.next_id;
    p.next_id += 1;
    p.calls.insert(
        id,
        PortCall {
            token,
            request,
            source_handle: call.handle,
            words,
            taken: false,
            held: false,
            answer: None,
            finished: false,
            staged: Vec::new(),
            staged_packets: Vec::new(),
            secret: None,
        },
    );
    lock(&WAKES).insert(token, wake.clone());
    ready_servers(p);
    None
}

/// # Safety
/// `request` is the request `detach` queued under `token`.
#[unsafe(export_name = "hirsel_rt_port_detached_collect")]
unsafe fn detached_collect(
    provider: &Provider,
    request: *const Request,
    token: u64,
    end: bool,
) -> Option<Outcome> {
    let port = net_port(provider)?;
    // SAFETY: the shared receive pins its request until this returns Some.
    let outcome = unsafe { settle(port, &*request, token, end) };
    if outcome.is_some() || end {
        lock(&WAKES).remove(&token);
    }
    outcome.flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provide::payload::hirsel_core_call_payload;
    use hirsel_rt_host::{host_file, net};
    use hirsel_rt_kernel::channel::{
        hirsel_core_channel_new, hirsel_core_receiver_drop, hirsel_core_sender_drop,
    };
    use hirsel_rt_kernel::tasks::{
        SchedulerProvider, hirsel_core_join, hirsel_core_spawn,
        layout::{TaskLayout, ValueLayout},
        run_root,
    };
    use hirsel_rt_kernel::{causes, context};

    const WRITER_KEY: u64 = 2;
    const SOCKET_ID: u64 = 8;
    const CLOSE_4402: &[u8] = b"\x88\x02\x11\x32";
    const TIMED_OUT_TAG: u8 = 6;
    const RESET_TAG: u8 = 5;

    fn scalar_layout(bytes: usize) -> ValueLayout {
        ValueLayout {
            bytes,
            align: bytes.max(1),
            logical: bytes as u64,
            clean: None,
        }
    }

    fn buf(bytes: &[u8]) -> Buffer {
        Buffer {
            data: bytes.as_ptr().cast_mut(),
            len: bytes.len(),
            capacity: bytes.len(),
        }
    }

    unsafe fn run_in_task(mut body: impl FnMut(*mut Context)) {
        type Body<'a> = &'a mut dyn FnMut(*mut Context);
        unsafe extern "C" fn root(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
            // SAFETY: `run_in_task` pins the closure until `run_root` returns.
            unsafe { (**input.cast::<*mut Body<'_>>())(context) };
            0
        }
        let mut ctx = context::new(2 << 20);
        let mut files = host_file::Files::default();
        ctx.host_files = files.handle().into();
        causes::task_start(&mut ctx).unwrap();
        let mut dyn_body: Body<'_> = &mut body;
        let mut input: *mut Body<'_> = &mut dyn_body;
        // SAFETY: the closure and context stay pinned for the cooperative run.
        let status = unsafe {
            run_root(
                &mut ctx,
                root,
                (&raw mut input).cast(),
                ptr::null_mut(),
                size_of::<*mut Body<'_>>(),
                0,
                SchedulerProvider::default(),
            )
        };
        assert_eq!(status, 0);
    }

    unsafe extern "C" fn connect_task(
        context: *mut Context,
        result: *mut u8,
        input: *mut u8,
    ) -> u8 {
        // SAFETY: parent pins the Net grant handle and result slot until join.
        unsafe {
            let net_grant = input.cast::<u64>().read();
            let got = net::hirsel_core_host_connect(
                context,
                net_grant,
                0,
                0,
                0x7f00_0001,
                80,
                0,
                0,
                0,
                0,
            );
            assert_eq!(got.error, IoError::OK);
            result.cast::<u64>().write(got.value);
        }
        0
    }

    /// Open a `provide.net` socket, lend its write half to a `SharedReceive`, and
    /// return `(net_grant, served_port, shared, sender, receiver)` for deterministic
    /// lockstep server+holder tests on the same task.
    unsafe fn open_served_writer(
        context: *mut Context,
    ) -> (
        u64,
        u64,
        u64,
        *mut hirsel_rt_kernel::channel::Channel,
        *mut hirsel_rt_kernel::channel::Channel,
    ) {
        // SAFETY: caller runs inside an initialized task context.
        unsafe {
            let pair = hirsel_core_provide_net(context, 65536, 0);
            assert_eq!(pair.status, 0);
            let (net_grant, served) = (pair.value, pair.written);
            let mut arg = net_grant;
            let layout = TaskLayout {
                input: scalar_layout(8),
                result: scalar_layout(8),
            };
            let spawned = hirsel_core_spawn(
                context,
                0,
                65536,
                (&raw mut arg).cast(),
                connect_task,
                layout,
                0,
            );
            assert!(!spawned.task.is_null());

            let next = hirsel_core_port_next(context, served, 0);
            assert_eq!((next.status, next.written), (0, 1));
            assert_eq!(
                hirsel_core_call_word(context, next.value, 0, 0).value,
                NET_CONNECT
            );
            let replied = hirsel_core_port_reply(
                context,
                served,
                next.value,
                R_SOCKET,
                SOCKET_ID,
                0,
                0,
                0x7f00_0001,
                80,
                0,
                0,
            );
            assert_eq!((replied.status, replied.value), (0, 0));

            let mut socket = 0u64;
            let joined = hirsel_core_join(context, spawned.task, (&raw mut socket).cast(), 0);
            assert_eq!(joined.status, 0);

            let split = net::hirsel_core_net_split(context, socket, 0);
            assert_eq!(split.error, IoError::OK);
            net::hirsel_core_socket_drop(context, split.value);
            // Acknowledge the Released(Read) notice so later port_next calls see only sends.
            let rel = hirsel_core_port_next(context, served, 0);
            assert_eq!(
                hirsel_core_call_word(context, rel.value, 0, 0).value,
                NET_RELEASED
            );
            let ack =
                hirsel_core_port_reply(context, served, rel.value, R_DONE, 0, 0, 0, 0, 0, 0, 0);
            assert_eq!((ack.status, ack.value), (0, 0));

            let notes = hirsel_core_channel_new(context, 4, scalar_layout(8), 0);
            let shared = net::hirsel_core_host_shared_receive(context, notes.sender, 7, 0);
            assert_eq!(shared.error, IoError::OK);
            let added = net::hirsel_core_host_shared_add_writer(
                context,
                shared.value,
                split.written,
                WRITER_KEY,
                0,
            );
            assert_eq!(added.error, IoError::OK);
            (
                net_grant,
                served,
                shared.value,
                notes.sender,
                notes.receiver,
            )
        }
    }

    unsafe fn next_send(context: *mut Context, served: u64, expected: &[u8]) -> u64 {
        // SAFETY: caller runs inside an initialized task context with a live served port.
        unsafe {
            let next = hirsel_core_port_next(context, served, 0);
            assert_eq!((next.status, next.written), (0, 1));
            assert_eq!(
                hirsel_core_call_word(context, next.value, 0, 0).value,
                NET_SEND
            );
            assert_eq!(
                hirsel_core_call_word(context, next.value, 1, 0).value,
                SOCKET_ID
            );
            let mut raw = vec![0u8; expected.len() + 16];
            let mut out = Buffer {
                data: raw.as_mut_ptr(),
                len: 0,
                capacity: raw.len(),
            };
            assert_eq!(
                hirsel_core_call_payload(context, next.value, 1, &mut out, 0).status,
                0
            );
            assert_eq!(
                hirsel_core_call_payload(context, next.value, 2, &mut out, 0).status,
                0
            );
            assert_eq!(&raw[..out.len], expected);
            next.value
        }
    }

    #[test]
    fn served_shared_send_replaces_unsettled_blocked_write_with_close_4402() {
        // SAFETY: self-contained scheduler run.
        unsafe {
            run_in_task(|context| {
                let (net_grant, served, shared, sender, receiver) = open_served_writer(context);
                let empty = buf(b"");

                // 1. Normal partial-write & ordered backpressure still work unchanged.
                let p = buf(b"hel");
                let t = buf(b"lo");
                assert_eq!(
                    net::hirsel_core_host_shared_send(context, shared, WRITER_KEY, &p, &t, 0)
                        .error
                        .tag,
                    TIMED_OUT_TAG
                );
                assert_eq!(
                    net::hirsel_core_host_shared_writable(context, shared, 0)
                        .error
                        .tag,
                    TIMED_OUT_TAG
                );
                let hello = next_send(context, served, b"hello");
                assert_eq!(
                    hirsel_core_port_reply(context, served, hello, R_COUNT, 3, 0, 0, 0, 0, 0, 0)
                        .value,
                    0
                );
                let woke = net::hirsel_core_host_shared_writable(context, shared, 0);
                assert_eq!(
                    (woke.error, woke.value, woke.written),
                    (IoError::OK, WRITER_KEY, 3)
                );
                assert_eq!(
                    net::hirsel_core_host_shared_writable(context, shared, 0)
                        .error
                        .tag,
                    TIMED_OUT_TAG
                );

                // 2. Direct replacement: a blocked private write is withdrawn under the port
                // lock and replaced by Close 4402 without removing the writer (no EOF).
                let private = buf(b"\x82\x02ok");
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &private, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                let blocked_private = next_send(context, served, b"\x82\x02ok");

                let close = buf(CLOSE_4402);
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &close, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                // Server trying to commit the superseded private frame sees Withdrawn (value == 1).
                assert_eq!(
                    hirsel_core_port_reply(
                        context,
                        served,
                        blocked_private,
                        R_COUNT,
                        4,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0
                    )
                    .value,
                    1
                );
                let close_call = next_send(context, served, CLOSE_4402);
                assert_eq!(
                    hirsel_core_port_reply(
                        context, served, close_call, R_COUNT, 4, 0, 0, 0, 0, 0, 0
                    )
                    .value,
                    0
                );
                let woke = net::hirsel_core_host_shared_writable(context, shared, 0);
                assert_eq!(
                    (woke.error, woke.value, woke.written),
                    (IoError::OK, WRITER_KEY, 4)
                );
                assert_eq!(
                    net::hirsel_core_host_shared_writable(context, shared, 0)
                        .error
                        .tag,
                    TIMED_OUT_TAG
                );

                // 3. Chained replacement: superseding twice leaves only the final Close 4402 live.
                let first = buf(b"one");
                let second = buf(b"two");
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &first, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                let c1 = next_send(context, served, b"one");
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &second, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                let c2 = next_send(context, served, b"two");
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &close, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                let c3 = next_send(context, served, CLOSE_4402);
                assert_eq!(
                    hirsel_core_port_reply(context, served, c1, R_COUNT, 3, 0, 0, 0, 0, 0, 0).value,
                    1
                );
                assert_eq!(
                    hirsel_core_port_reply(context, served, c2, R_COUNT, 3, 0, 0, 0, 0, 0, 0).value,
                    1
                );
                assert_eq!(
                    hirsel_core_port_reply(context, served, c3, R_COUNT, 4, 0, 0, 0, 0, 0, 0).value,
                    0
                );
                let woke = net::hirsel_core_host_shared_writable(context, shared, 0);
                assert_eq!(
                    (woke.error, woke.value, woke.written),
                    (IoError::OK, WRITER_KEY, 4)
                );

                // 4. Empty-buffer withdrawal clears the blocked send (`Ok(0)`) with no wake,
                // then a subsequent in-band Close 4402 succeeds without EOF.
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &private, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                let withdrawn_send = next_send(context, served, b"\x82\x02ok");
                let cleared = net::hirsel_core_host_shared_send(
                    context, shared, WRITER_KEY, &empty, &empty, 0,
                );
                assert_eq!((cleared.error, cleared.value), (IoError::OK, 0));
                assert_eq!(
                    hirsel_core_port_reply(
                        context,
                        served,
                        withdrawn_send,
                        R_COUNT,
                        4,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0
                    )
                    .value,
                    1
                );
                assert_eq!(
                    net::hirsel_core_host_shared_writable(context, shared, 0)
                        .error
                        .tag,
                    TIMED_OUT_TAG
                );
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &close, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                let after_clear = next_send(context, served, CLOSE_4402);
                assert_eq!(
                    hirsel_core_port_reply(
                        context,
                        served,
                        after_clear,
                        R_COUNT,
                        4,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0
                    )
                    .value,
                    0
                );
                let woke = net::hirsel_core_host_shared_writable(context, shared, 0);
                assert_eq!(
                    (woke.error, woke.value, woke.written),
                    (IoError::OK, WRITER_KEY, 4)
                );

                // 5. EOF (Released) is still emitted only when the writer is actually removed.
                assert_eq!(
                    net::hirsel_core_host_shared_remove_writer(context, shared, WRITER_KEY, 0)
                        .error,
                    IoError::OK
                );
                let rel = hirsel_core_port_next(context, served, 0);
                assert_eq!(
                    hirsel_core_call_word(context, rel.value, 0, 0).value,
                    NET_RELEASED
                );
                assert_eq!(
                    hirsel_core_port_reply(context, served, rel.value, R_DONE, 0, 0, 0, 0, 0, 0, 0)
                        .value,
                    0
                );

                net::hirsel_core_socket_drop(context, shared);
                hirsel_core_sender_drop(sender);
                hirsel_core_receiver_drop(context, receiver);
                let _ = net_grant;
            });
        }
    }

    #[test]
    fn served_shared_send_preserves_already_settled_wake_on_race() {
        // SAFETY: self-contained scheduler run.
        unsafe {
            run_in_task(|context| {
                let (net_grant, served, shared, sender, receiver) = open_served_writer(context);
                let empty = buf(b"");
                let private = buf(b"\x82\x02ok");
                let close = buf(CLOSE_4402);

                // Server commits 2 bytes BEFORE the holder tries to withdraw or replace.
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &private, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                let call = next_send(context, served, b"\x82\x02ok");
                assert_eq!(
                    hirsel_core_port_reply(context, served, call, R_COUNT, 2, 0, 0, 0, 0, 0, 0)
                        .value,
                    0
                );

                // Empty withdraw MUST report TimedOut (NOT Ok(0)) because the send already settled.
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &empty, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                // Non-empty replace MUST also report TimedOut without discarding the settled wake.
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &close, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                // The preserved wake delivers the exact 2 committed bytes.
                let woke = net::hirsel_core_host_shared_writable(context, shared, 0);
                assert_eq!(
                    (woke.error, woke.value, woke.written),
                    (IoError::OK, WRITER_KEY, 2)
                );

                // Same race when the server settled with a terminal failure (Reset):
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &private, &empty, 0
                    )
                    .error
                    .tag,
                    TIMED_OUT_TAG
                );
                let failing = next_send(context, served, b"\x82\x02ok");
                assert_eq!(
                    hirsel_core_port_reply(
                        context,
                        served,
                        failing,
                        R_FAILED,
                        u64::from(RESET_TAG),
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    )
                    .value,
                    0
                );
                assert_eq!(
                    net::hirsel_core_host_shared_send(
                        context, shared, WRITER_KEY, &empty, &empty, 0
                    )
                    .error
                    .tag,
                    RESET_TAG
                );
                let woke = net::hirsel_core_host_shared_writable(context, shared, 0);
                assert_eq!(
                    (woke.error, woke.value, woke.written),
                    (IoError::OK, WRITER_KEY, 0)
                );

                net::hirsel_core_socket_drop(context, shared);
                hirsel_core_sender_drop(sender);
                hirsel_core_receiver_drop(context, receiver);
                let _ = net_grant;
            });
        }
    }
}
