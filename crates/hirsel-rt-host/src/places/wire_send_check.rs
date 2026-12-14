use super::{
    Binding, Call, Outgoing, Slot, carrier, hirsel_core_place_link_close,
    hirsel_core_place_link_recv, hirsel_core_place_link_send,
    wire_check::{
        buf_bytes, empty_buf, nop_diag, sync_provider, test_abort, test_deliver, test_issue,
        test_wait, view,
    },
};
use crate::provider::PLACES_CALL;
use hirsel_core_ids::launch::{GrantKind, Metadata, exchange::SourceWindow};
use hirsel_rt_kernel::{
    entry::Grant,
    process::Config,
    provider::{IoError, Outcome, Provider, Request, STEP_DONE, STEP_PENDING, Step},
    tasks::SchedulerProvider,
};
use std::{os::unix::net::UnixStream, time::Duration};

struct ParkSignal {
    state: std::sync::Mutex<(bool, u64)>,
    changed: std::sync::Condvar,
}

impl ParkSignal {
    fn new() -> Self {
        Self {
            state: std::sync::Mutex::new((false, 0)),
            changed: std::sync::Condvar::new(),
        }
    }

    fn set_parked(&self, parked: bool) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.0 = parked;
        guard.1 += 1;
        self.changed.notify_all();
    }

    fn wait_settled_parked(&self, settle: Duration) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            while !guard.0 {
                let now = std::time::Instant::now();
                assert!(now < deadline, "op 226 send did not park before deadline");
                let (next, _) = self
                    .changed
                    .wait_timeout(guard, deadline - now)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard = next;
            }
            let epoch = guard.1;
            let (next, _) = self
                .changed
                .wait_timeout(guard, settle)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
            if guard.0 && guard.1 == epoch {
                return;
            }
        }
    }
}

unsafe extern "C" fn park_notifying_issue(
    state: *mut u8,
    request: *mut Request,
    token: u64,
) -> Step {
    if unsafe { (*request).operation } != PLACES_CALL {
        return unsafe { test_issue(state, request, token) };
    }
    let mut step = unsafe { super::issue(&mut *request, token) };
    let mut notified = false;
    while step.kind == STEP_PENDING {
        if !notified && !state.is_null() {
            unsafe { &*state.cast::<ParkSignal>() }.set_parked(true);
            notified = true;
        }
        let Some(completion) = (unsafe { &*(*request).path.cast::<Call>() })
            .pending
            .as_ref()
            .map(|(c, _)| c.clone())
        else {
            if notified && !state.is_null() {
                unsafe { &*state.cast::<ParkSignal>() }.set_parked(false);
            }
            return Step {
                kind: STEP_DONE,
                outcome: Outcome {
                    error: IoError::from_errno(libc::EIO),
                    ..Outcome::default()
                },
                deadline_ns: 0,
            };
        };
        let mut ready = false;
        for _ in 0..1000 {
            if completion
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .1
                .is_some()
            {
                ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if !ready {
            if notified && !state.is_null() {
                unsafe { &*state.cast::<ParkSignal>() }.set_parked(false);
            }
            return Step {
                kind: STEP_DONE,
                outcome: Outcome {
                    error: IoError::from_errno(libc::ETIMEDOUT),
                    ..Outcome::default()
                },
                deadline_ns: 0,
            };
        }
        step = unsafe { super::step(&mut *request, token, false) };
    }
    if notified && !state.is_null() {
        unsafe { &*state.cast::<ParkSignal>() }.set_parked(false);
    }
    step
}

fn park_notifying_provider(signal: &ParkSignal) -> Provider {
    Provider {
        state: std::ptr::from_ref(signal).cast_mut().cast(),
        wait: test_wait,
        issue: park_notifying_issue,
        resume: park_notifying_issue,
        abort: test_abort,
        deliver: test_deliver,
    }
}

fn tagged_frame(seq: u64, size: usize) -> Vec<u8> {
    let mut buf = vec![0u8; size.max(8)];
    buf[..8].copy_from_slice(&seq.to_le_bytes());
    buf
}

fn frame_seq(bytes: &[u8]) -> u64 {
    #[expect(clippy::unwrap_used, reason = "unit check frames are at least 8 bytes")]
    u64::from_le_bytes(bytes[..8].try_into().unwrap())
}

#[expect(
    clippy::unwrap_used,
    reason = "a unit check stops at the first broken parked-send law"
)]
pub fn check_link_send_parking_and_cancel() -> std::io::Result<()> {
    let sync = sync_provider();
    let (client, _peer) = UnixStream::pair()?;
    let binding = Binding::start(
        client,
        vec![(0, Slot::Manager)],
        false,
        SourceWindow::DEFAULT,
        None,
    )
    .map_err(std::io::Error::other)?;
    let service = &binding.places[0].service;
    let launch_serving = Metadata::source("test", 1, false).with_serving_generation(1);

    let bind_pair = |tier1: bool, token: [u8; 16]| -> std::io::Result<(u64, u64)> {
        let (a, b) = if tier1 {
            let (s1, s2) = UnixStream::pair()?;
            (
                carrier::pump(
                    s1.into(),
                    carrier::Room::unpaid(carrier::FRAME_LIMIT as u64),
                ),
                carrier::pump(
                    s2.into(),
                    carrier::Room::unpaid(carrier::FRAME_LIMIT as u64),
                ),
            )
        } else {
            (
                carrier::meet(
                    token,
                    true,
                    carrier::Room::unpaid(carrier::FRAME_LIMIT as u64),
                ),
                carrier::meet(
                    token,
                    false,
                    carrier::Room::unpaid(carrier::FRAME_LIMIT as u64),
                ),
            )
        };
        Ok((service.bind(a), service.bind(b)))
    };

    let make_config = |provider: &Provider, grants: &[Grant]| Config {
        root_limit: 16 << 20,
        args: std::ptr::null(),
        args_len: 0,
        grants: std::ptr::null(),
        grants_len: 0,
        provider: std::ptr::from_ref(provider),
        state: std::ptr::null_mut(),
        diagnostic: nop_diag,
        describe: None,
        scheduler: SchedulerProvider::default(),
        stop_fd: -1,
        capabilities: grants.as_ptr(),
        capabilities_len: grants.len(),
        close_grants: None,
        launch: &raw const launch_serving,
        describe_output: None,
    };

    let places_handle = binding.places[0].handle();
    let main_grants = [Grant {
        kind: GrantKind::Places as u8,
        provider: &raw const sync,
        handle: places_handle,
        terminal: false,
    }];
    let main_config = make_config(&sync, &main_grants);
    let mut main_ctx = hirsel_rt_kernel::context::new(16 << 20);
    main_ctx.run = &raw const main_config;

    for (tier1, frame_size, token_wake, token_close) in [
        (false, 16usize, *b"park-wake-t0!!!!", *b"park-close-t0!!!"),
        (true, 4096usize, [0u8; 16], [0u8; 16]),
    ] {
        let (a, b) = bind_pair(tier1, token_wake)?;
        let signal = ParkSignal::new();
        let stop_sending = std::sync::atomic::AtomicBool::new(false);
        let sender_done = std::sync::atomic::AtomicBool::new(false);

        let (sent_count, drained_during_wake) =
            std::thread::scope(|scope| -> std::io::Result<_> {
                let sender = scope.spawn(|| -> std::io::Result<u64> {
                    let sender_provider = park_notifying_provider(&signal);
                    let sender_grants = [Grant {
                        kind: GrantKind::Places as u8,
                        provider: &raw const sender_provider,
                        handle: places_handle,
                        terminal: false,
                    }];
                    let sender_config = make_config(&sender_provider, &sender_grants);
                    let mut ctx = hirsel_rt_kernel::context::new(1 << 20);
                    ctx.run = &raw const sender_config;
                    for seq in 0..4096u64 {
                        let payload = tagged_frame(seq, frame_size);
                        let v = view(&payload);
                        let outcome = unsafe {
                            hirsel_core_place_link_send(&raw mut ctx, a, &raw const v, 0)
                        };
                        assert_eq!(
                            (outcome.status, outcome.error, outcome.value),
                            (0, IoError::OK, 0),
                            "parked send must wake with 0 (tier1={tier1}, seq={seq})"
                        );
                        if stop_sending.load(std::sync::atomic::Ordering::Acquire) {
                            sender_done.store(true, std::sync::atomic::Ordering::Release);
                            return Ok(seq + 1);
                        }
                    }
                    Err(std::io::Error::other(format!(
                        "send never parked within 4096 frames (tier1={tier1})"
                    )))
                });

                signal.wait_settled_parked(Duration::from_millis(25));

                let second_payload = tagged_frame(u64::MAX, frame_size);
                let second_view = view(&second_payload);
                let busy = unsafe {
                    hirsel_core_place_link_send(&raw mut main_ctx, a, &raw const second_view, 0)
                };
                assert_eq!(
                    (busy.status, busy.error, busy.value),
                    (0, IoError::OK, 10),
                    "second send while parked must answer Busy (tier1={tier1})"
                );

                stop_sending.store(true, std::sync::atomic::Ordering::Release);

                let mut next_expected = 0u64;
                loop {
                    let mut buf = empty_buf();
                    let got = unsafe {
                        hirsel_core_place_link_recv(&raw mut main_ctx, b, &raw mut buf, 0)
                    };
                    assert_eq!((got.status, got.error, got.value), (0, IoError::OK, 0));
                    assert_eq!(frame_seq(buf_bytes(&buf)), next_expected);
                    next_expected += 1;
                    if !tier1 {
                        break;
                    }
                    if sender_done.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                    if sender_done.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                }

                Ok((sender.join().unwrap()?, next_expected))
            })?;

        for expected in drained_during_wake..sent_count {
            let mut buf = empty_buf();
            let got = unsafe { hirsel_core_place_link_recv(&raw mut main_ctx, b, &raw mut buf, 0) };
            assert_eq!(
                (got.status, got.error, got.value),
                (0, IoError::OK, 0),
                "frame {expected} missing (tier1={tier1})"
            );
            assert_eq!(
                frame_seq(buf_bytes(&buf)),
                expected,
                "out-of-order frame (tier1={tier1})"
            );
        }
        let _ = unsafe { hirsel_core_place_link_close(&raw mut main_ctx, a, 3, 0) };
        let mut eof = empty_buf();
        let gone = unsafe { hirsel_core_place_link_recv(&raw mut main_ctx, b, &raw mut eof, 0) };
        assert_eq!(
            (gone.status, gone.error, gone.value),
            (0, IoError::OK, 3),
            "extra frame delivered after {sent_count} (tier1={tier1})"
        );
        let _ = unsafe { hirsel_core_place_link_close(&raw mut main_ctx, b, 3, 0) };

        let (a2, b2) = bind_pair(tier1, token_close)?;
        let signal2 = ParkSignal::new();
        let closing_peer = std::sync::atomic::AtomicBool::new(false);

        std::thread::scope(|scope| {
            let sender = scope.spawn(|| -> std::io::Result<()> {
                let sender_provider2 = park_notifying_provider(&signal2);
                let sender_grants2 = [Grant {
                    kind: GrantKind::Places as u8,
                    provider: &raw const sender_provider2,
                    handle: places_handle,
                    terminal: false,
                }];
                let sender_config2 = make_config(&sender_provider2, &sender_grants2);
                let mut ctx = hirsel_rt_kernel::context::new(1 << 20);
                ctx.run = &raw const sender_config2;
                for seq in 0..4096u64 {
                    let payload = tagged_frame(seq, frame_size);
                    let v = view(&payload);
                    let outcome =
                        unsafe { hirsel_core_place_link_send(&raw mut ctx, a2, &raw const v, 0) };
                    if closing_peer.load(std::sync::atomic::Ordering::Acquire) {
                        assert_eq!(
                            (outcome.status, outcome.error, outcome.value),
                            (0, IoError::OK, 3),
                            "peer close must wake parked send with Gone (tier1={tier1})"
                        );
                        return Ok(());
                    }
                    assert_eq!(
                        (outcome.status, outcome.error, outcome.value),
                        (0, IoError::OK, 0)
                    );
                }
                Err(std::io::Error::other(format!(
                    "send never parked before peer close (tier1={tier1})"
                )))
            });

            signal2.wait_settled_parked(Duration::from_millis(25));
            closing_peer.store(true, std::sync::atomic::Ordering::Release);
            let closed = unsafe { hirsel_core_place_link_close(&raw mut main_ctx, b2, 3, 0) };
            assert_eq!(
                (closed.status, closed.error, closed.value),
                (0, IoError::OK, 0)
            );
            sender.join().unwrap()
        })?;
        let _ = unsafe { hirsel_core_place_link_close(&raw mut main_ctx, a2, 3, 0) };
    }

    let (a3, b3) = bind_pair(false, *b"park-cancel-t0!!")?;
    let end_a3 = service.end(a3).unwrap();
    let mut filled = 0u64;
    let mut frames = Vec::new();
    let mut parked_call = loop {
        assert!(filled < 1024, "Tier 0 queue must fill before 1024 frames");
        frames.push(tagged_frame(filled, 16));
        let frame = view(frames.last().unwrap());
        let mut call = Call::new(Outgoing::Send(end_a3.clone(), frame));
        let mut row = Request {
            operation: PLACES_CALL,
            mode: 0,
            handle: binding.places[0].handle(),
            path: (&raw mut call).cast(),
            path_len: 0,
            buffer: empty_buf(),
            site: 0,
        };
        let step = unsafe { super::issue(&mut row, 1) };
        if step.kind == STEP_PENDING {
            break call;
        }
        assert_eq!(step.outcome.value, 0);
        filled += 1;
    };
    let mut parked_row = Request {
        operation: PLACES_CALL,
        mode: 0,
        handle: binding.places[0].handle(),
        path: (&raw mut parked_call).cast(),
        path_len: 0,
        buffer: empty_buf(),
        site: 0,
    };

    let probe = tagged_frame(u64::MAX, 16);
    let probe_view = view(&probe);
    let busy =
        unsafe { hirsel_core_place_link_send(&raw mut main_ctx, a3, &raw const probe_view, 0) };
    assert_eq!((busy.status, busy.error, busy.value), (0, IoError::OK, 10));

    let cancelled = unsafe { super::abort(&mut parked_row) };
    assert_eq!(
        (cancelled.status, cancelled.error, cancelled.value),
        (
            Outcome::CANCELLED.status,
            Outcome::CANCELLED.error,
            Outcome::CANCELLED.value,
        )
    );
    drop(parked_call);

    let mut first = empty_buf();
    let got = unsafe { hirsel_core_place_link_recv(&raw mut main_ctx, b3, &raw mut first, 0) };
    assert_eq!((got.status, got.error, got.value), (0, IoError::OK, 0));
    assert_eq!(frame_seq(buf_bytes(&first)), 0);

    let after = tagged_frame(filled + 1, 16);
    let after_view = view(&after);
    let sent =
        unsafe { hirsel_core_place_link_send(&raw mut main_ctx, a3, &raw const after_view, 0) };
    assert_eq!((sent.status, sent.error, sent.value), (0, IoError::OK, 0));

    let _ = unsafe { hirsel_core_place_link_close(&raw mut main_ctx, a3, 3, 0) };
    for expected in (1..filled).chain(std::iter::once(filled + 1)) {
        let mut buf = empty_buf();
        let got = unsafe { hirsel_core_place_link_recv(&raw mut main_ctx, b3, &raw mut buf, 0) };
        assert_eq!((got.status, got.error, got.value), (0, IoError::OK, 0));
        assert_eq!(frame_seq(buf_bytes(&buf)), expected);
    }
    let mut eof = empty_buf();
    let gone = unsafe { hirsel_core_place_link_recv(&raw mut main_ctx, b3, &raw mut eof, 0) };
    assert_eq!((gone.status, gone.error, gone.value), (0, IoError::OK, 3));
    let _ = unsafe { hirsel_core_place_link_close(&raw mut main_ctx, b3, 3, 0) };
    Ok(())
}
