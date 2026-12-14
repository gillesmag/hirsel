use super::{
    Binding, Slot, carrier, hirsel_core_place_link_close, hirsel_core_place_link_recv,
    hirsel_core_place_link_send,
    wire_check::{buf_bytes, empty_buf, nop_diag, sync_provider, view},
};
use hirsel_core_ids::launch::{GrantKind, Metadata, exchange::SourceWindow};
use hirsel_rt_kernel::{
    entry::Grant,
    process::Config,
    provider::{IoError, Provider},
    tasks::SchedulerProvider,
};
use std::os::unix::net::UnixStream;

fn close_harness(
    provider: &Provider,
) -> std::io::Result<(
    Binding,
    UnixStream,
    [Grant; 1],
    Metadata,
    hirsel_rt_kernel::Context,
)> {
    let (client, peer) = UnixStream::pair()?;
    let binding = Binding::start(
        client,
        vec![(0, Slot::Manager)],
        false,
        SourceWindow::DEFAULT,
        None,
    )
    .map_err(std::io::Error::other)?;
    let grants = [Grant {
        kind: GrantKind::Places as u8,
        provider: std::ptr::from_ref(provider),
        handle: binding.places[0].handle(),
        terminal: false,
    }];
    let launch = Metadata::source("test", 1, false).with_serving_generation(1);
    let context = hirsel_rt_kernel::context::new(1 << 20);
    Ok((binding, peer, grants, launch, context))
}

fn make_config(provider: &Provider, grants: &[Grant], launch: &Metadata) -> Config {
    Config {
        root_limit: 1 << 20,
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
        launch: std::ptr::from_ref(launch),
        describe_output: None,
    }
}

fn bind_pair(
    service: &super::Service,
    tier1: bool,
    token: [u8; 16],
) -> std::io::Result<(u64, u64)> {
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
}

#[expect(
    clippy::unwrap_used,
    reason = "a unit check stops at the first broken op outcome"
)]
pub fn check_link_close_both() -> std::io::Result<()> {
    let provider = sync_provider();
    let (binding, _peer, grants, launch, mut context) = close_harness(&provider)?;
    let config = make_config(&provider, &grants, &launch);
    context.run = &raw const config;
    let service = &binding.places[0].service;

    for (tier1, token) in [(false, *b"close-both-t0!!!"), (true, [0; 16])] {
        let (a, b) = bind_pair(service, tier1, token)?;
        assert!(service.has_link(a));
        assert!(service.has_link(b));

        let msg = view(b"last-frame");
        let sent = unsafe { hirsel_core_place_link_send(&raw mut context, a, &raw const msg, 0) };
        assert_eq!((sent.status, sent.error, sent.value), (0, IoError::OK, 0));

        let closed = unsafe { hirsel_core_place_link_close(&raw mut context, a, 3, 0) };
        assert_eq!(
            (closed.status, closed.error, closed.value),
            (0, IoError::OK, 0)
        );
        assert!(
            !service.has_link(a),
            "mask=3 must free slot immediately (tier1={tier1})"
        );
        assert!(service.has_link(b));

        let after_send =
            unsafe { hirsel_core_place_link_send(&raw mut context, a, &raw const msg, 0) };
        assert_eq!(after_send.value, 3);
        let mut unused = empty_buf();
        let after_recv =
            unsafe { hirsel_core_place_link_recv(&raw mut context, a, &raw mut unused, 0) };
        assert_eq!(after_recv.value, 3);

        let mut got = empty_buf();
        let r1 = unsafe { hirsel_core_place_link_recv(&raw mut context, b, &raw mut got, 0) };
        assert_eq!((r1.status, r1.error, r1.value), (0, IoError::OK, 0));
        assert_eq!(buf_bytes(&got), b"last-frame");

        let mut eof = empty_buf();
        let r2 = unsafe { hirsel_core_place_link_recv(&raw mut context, b, &raw mut eof, 0) };
        assert_eq!((r2.status, r2.error, r2.value), (0, IoError::OK, 3));

        let cb = unsafe { hirsel_core_place_link_close(&raw mut context, b, 3, 0) };
        assert_eq!((cb.status, cb.error, cb.value), (0, IoError::OK, 0));
        assert!(!service.has_link(b));
    }
    assert_eq!(service.link_count(), 0);
    check_run_stop_joins_pumps(binding, &mut context)
}

/// The run's end stops and joins a Tier 1 end's pump threads even while its peer stays
/// connected and silent, with a frame queued toward it and a closed direction's sealed
/// frame never taken, so the charge the end paid is released before the run's limits
/// retire.
fn check_run_stop_joins_pumps(
    binding: Binding,
    context: &mut hirsel_rt_kernel::Context,
) -> std::io::Result<()> {
    use hirsel_rt_kernel::funding::charge::{Charge, ChargeCell};
    const ROOM: u64 = 3 * carrier::INLINE_LIMIT as u64;
    let bytes = carrier::carrier_room(ROOM).unwrap();
    // SAFETY: the check's context is installed and runs on this thread.
    let payer = unsafe { context.current.payer() };
    payer
        .admit(Some(bytes))
        .map_err(|_| std::io::Error::other("check limit too small"))?;
    let cell = ChargeCell::new(Charge::new(payer, bytes));
    let paid = std::sync::Arc::downgrade(&cell);
    let (ours, silent_peer) = UnixStream::pair()?;
    let end = carrier::pump(
        ours.into(),
        carrier::Room {
            bytes: ROOM,
            paid: Some(cell),
        },
    );
    end.outbound
        .push(vec![7; carrier::INLINE_LIMIT + 1])
        .unwrap();
    end.outbound.push(vec![7; 100]).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    end.apply_close(carrier::CLOSE_OUT);
    binding.places[0].service.bind(end);
    drop(binding);
    assert!(
        paid.upgrade().is_none(),
        "a pump thread outlived the run's end"
    );
    drop(silent_peer);
    Ok(())
}

#[expect(
    clippy::unwrap_used,
    reason = "a unit check stops at the first broken op outcome"
)]
pub fn check_link_close_split_half() -> std::io::Result<()> {
    let provider = sync_provider();
    let (binding, _peer, grants, launch, mut context) = close_harness(&provider)?;
    let config = make_config(&provider, &grants, &launch);
    context.run = &raw const config;
    let service = &binding.places[0].service;

    for (tier1, token) in [(false, *b"split-out-in-t0!"), (true, [0; 16])] {
        let (a, b) = bind_pair(service, tier1, token)?;

        let pre = view(b"from-a");
        assert_eq!(
            unsafe { hirsel_core_place_link_send(&raw mut context, a, &raw const pre, 0) }.value,
            0
        );
        let c_out = unsafe { hirsel_core_place_link_close(&raw mut context, a, 2, 0) };
        assert_eq!(
            (c_out.status, c_out.error, c_out.value),
            (0, IoError::OK, 0)
        );
        assert!(
            service.has_link(a),
            "slot must stay live while IN is open (tier1={tier1})"
        );
        assert_eq!(
            unsafe { hirsel_core_place_link_send(&raw mut context, a, &raw const pre, 0) }.value,
            3
        );
        let mut got = empty_buf();
        assert_eq!(
            unsafe { hirsel_core_place_link_recv(&raw mut context, b, &raw mut got, 0) }.value,
            0
        );
        assert_eq!(buf_bytes(&got), b"from-a");
        let mut eof = empty_buf();
        assert_eq!(
            unsafe { hirsel_core_place_link_recv(&raw mut context, b, &raw mut eof, 0) }.value,
            3
        );
        let reply = view(b"still-alive-from-b");
        assert_eq!(
            unsafe { hirsel_core_place_link_send(&raw mut context, b, &raw const reply, 0) }.value,
            0
        );
        let mut a_got = empty_buf();
        assert_eq!(
            unsafe { hirsel_core_place_link_recv(&raw mut context, a, &raw mut a_got, 0) }.value,
            0
        );
        assert_eq!(buf_bytes(&a_got), b"still-alive-from-b");

        let c_in = unsafe { hirsel_core_place_link_close(&raw mut context, a, 1, 0) };
        assert_eq!((c_in.status, c_in.error, c_in.value), (0, IoError::OK, 0));
        assert!(
            !service.has_link(a),
            "slot must be freed once both halves closed (tier1={tier1})"
        );

        unsafe { hirsel_core_place_link_close(&raw mut context, b, 3, 0) };
    }

    for (tier1, token) in [(false, *b"split-in-out-t0!"), (true, [0; 16])] {
        let (a, b) = bind_pair(service, tier1, token)?;

        let c_in = unsafe { hirsel_core_place_link_close(&raw mut context, a, 1, 0) };
        assert_eq!((c_in.status, c_in.error, c_in.value), (0, IoError::OK, 0));
        assert!(
            service.has_link(a),
            "slot must stay live while OUT is open (tier1={tier1})"
        );
        let mut unused = empty_buf();
        assert_eq!(
            unsafe { hirsel_core_place_link_recv(&raw mut context, a, &raw mut unused, 0) }.value,
            3
        );
        let msg = view(b"out-still-open");
        assert_eq!(
            unsafe { hirsel_core_place_link_send(&raw mut context, a, &raw const msg, 0) }.value,
            0
        );
        let mut b_got = empty_buf();
        assert_eq!(
            unsafe { hirsel_core_place_link_recv(&raw mut context, b, &raw mut b_got, 0) }.value,
            0
        );
        assert_eq!(buf_bytes(&b_got), b"out-still-open");

        let c_out = unsafe { hirsel_core_place_link_close(&raw mut context, a, 2, 0) };
        assert_eq!(
            (c_out.status, c_out.error, c_out.value),
            (0, IoError::OK, 0)
        );
        assert!(
            !service.has_link(a),
            "slot must be freed after IN then OUT (tier1={tier1})"
        );
        let mut b_eof = empty_buf();
        assert_eq!(
            unsafe { hirsel_core_place_link_recv(&raw mut context, b, &raw mut b_eof, 0) }.value,
            3
        );

        unsafe { hirsel_core_place_link_close(&raw mut context, b, 3, 0) };
    }
    assert_eq!(service.link_count(), 0);
    Ok(())
}

pub fn check_link_close_idempotent_and_unknown() -> std::io::Result<()> {
    let provider = sync_provider();
    let (binding, _peer, grants, launch, mut context) = close_harness(&provider)?;
    let config = make_config(&provider, &grants, &launch);
    context.run = &raw const config;
    let service = &binding.places[0].service;

    for mask in [0u64, 1, 2, 3, u64::MAX] {
        let out = unsafe { hirsel_core_place_link_close(&raw mut context, 999, mask, 0) };
        assert_eq!((out.status, out.error, out.value), (0, IoError::OK, 0));
    }

    let (a, b) = bind_pair(service, false, *b"idempotent-t0!!!")?;

    for mask in [0u64, 4, 1 << 63, !3u64] {
        let out = unsafe { hirsel_core_place_link_close(&raw mut context, a, mask, 0) };
        assert_eq!((out.status, out.error, out.value), (0, IoError::OK, 0));
        assert!(service.has_link(a));
    }

    for _ in 0..2 {
        let out = unsafe { hirsel_core_place_link_close(&raw mut context, a, 2, 0) };
        assert_eq!((out.status, out.error, out.value), (0, IoError::OK, 0));
        assert!(service.has_link(a));
    }
    let out = unsafe { hirsel_core_place_link_close(&raw mut context, a, 1, 0) };
    assert_eq!((out.status, out.error, out.value), (0, IoError::OK, 0));
    assert!(!service.has_link(a));

    for mask in [1u64, 2, 3] {
        let out = unsafe { hirsel_core_place_link_close(&raw mut context, a, mask, 0) };
        assert_eq!((out.status, out.error, out.value), (0, IoError::OK, 0));
    }

    let out = unsafe { hirsel_core_place_link_close(&raw mut context, b, 0xff03, 0) };
    assert_eq!((out.status, out.error, out.value), (0, IoError::OK, 0));
    assert!(!service.has_link(b));
    assert_eq!(service.link_count(), 0);
    Ok(())
}

#[cfg(feature = "record")]
#[expect(
    clippy::unwrap_used,
    reason = "a unit check stops at the first broken recording check"
)]
pub fn check_link_close_recording_noop(taped: Provider) -> std::io::Result<()> {
    assert!(hirsel_rt_kernel::recording::owns(&taped));
    let (binding, _peer, grants, launch, mut context) = close_harness(&taped)?;
    let config = make_config(&taped, &grants, &launch);
    context.run = &raw const config;
    let service = &binding.places[0].service;

    let token = *b"rec-close-noop!!";
    let live_end = carrier::meet(
        token,
        true,
        carrier::Room::unpaid(carrier::FRAME_LIMIT as u64),
    );
    let peer_end = carrier::meet(
        token,
        false,
        carrier::Room::unpaid(carrier::FRAME_LIMIT as u64),
    );
    let ordinal = service.bind(live_end);

    for mask in [1u64, 2, 3] {
        let out = unsafe { hirsel_core_place_link_close(&raw mut context, ordinal, mask, 0) };
        assert_eq!((out.status, out.error, out.value), (0, IoError::OK, 0));
    }
    assert!(
        service.has_link(ordinal),
        "recording mode close must not free the slot"
    );
    assert!(
        peer_end.outbound.push(b"still-open".to_vec()).is_ok(),
        "recording mode close must not close the underlying queue"
    );
    Ok(())
}
