use super::{
    Binding, Call, Slot, UNAVAILABLE, carrier, hirsel_core_place_link_accept,
    hirsel_core_place_link_close, hirsel_core_place_link_open, hirsel_core_place_link_recv,
    hirsel_core_place_link_send,
};
use crate::{net::RulesStorage, provider::*};
use hirsel_core_ids::launch::{
    GrantKind, Metadata,
    exchange::{self, Carrier, Exchange, LinkKind, LinkSource, Message, SourceWindow},
};
use hirsel_core_net::{Ip, NetGrant};
use hirsel_rt_kernel::{
    Context,
    entry::Grant,
    process::{Config, View},
    provider::{Buffer, IoError, Outcome, Provider, Request, STEP_DONE, STEP_PENDING, Step, Wait},
    tasks::SchedulerProvider,
};
use std::{
    io::{Read, Write},
    net::Ipv4Addr,
    num::NonZeroU64,
    os::{fd::AsFd, unix::net::UnixStream},
    time::Duration,
};

/// The room a direction the extern checks open and accept with.
pub(super) const LINK_ROOM: u64 = 1 << 16;

pub(super) unsafe extern "C" fn nop_diag(_: *mut u8, _: *const u8, _: usize) {}

pub(super) unsafe extern "C" fn test_wait(_: *mut u8, _: *mut Request, _: u64) -> Wait {
    Wait::default()
}

pub(super) unsafe extern "C" fn test_abort(
    _: *mut u8,
    request: *mut Request,
    _: u64,
    _: u8,
) -> Outcome {
    if unsafe { (*request).operation } == PLACES_CALL {
        return unsafe { super::abort(&mut *request) };
    }
    Outcome::default()
}

pub(super) unsafe extern "C" fn test_deliver(
    _: *mut u8,
    _: *mut Request,
    outcome: Outcome,
) -> Outcome {
    outcome
}

pub(super) unsafe extern "C" fn test_issue(_: *mut u8, request: *mut Request, token: u64) -> Step {
    let op = unsafe { (*request).operation };
    if op == RESOLVE {
        let buf = unsafe { &mut (*request).buffer };
        if buf.capacity > 0 {
            let ip = Ip::from(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST));
            unsafe {
                buf.data.cast::<Ip>().write(ip);
            }
            buf.len = 1;
        }
        return Step {
            kind: STEP_DONE,
            outcome: Outcome::default(),
            deadline_ns: 0,
        };
    }
    if op != PLACES_CALL {
        return Step {
            kind: STEP_DONE,
            outcome: Outcome::default(),
            deadline_ns: 0,
        };
    }
    let mut step = unsafe { super::issue(&mut *request, token) };
    while step.kind == STEP_PENDING {
        let Some(completion) = (unsafe { &*(*request).path.cast::<Call>() })
            .pending
            .as_ref()
            .map(|(c, _)| c.clone())
        else {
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
        for _ in 0..500 {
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
            std::thread::sleep(Duration::from_millis(5));
        }
        if !ready {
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
    step
}

pub(super) fn sync_provider() -> Provider {
    Provider {
        state: std::ptr::null_mut(),
        wait: test_wait,
        issue: test_issue,
        resume: test_issue,
        abort: test_abort,
        deliver: test_deliver,
    }
}

pub(super) fn view(bytes: &[u8]) -> View {
    View {
        data: bytes.as_ptr(),
        len: bytes.len(),
    }
}

pub(super) fn empty_buf() -> Buffer {
    Buffer {
        data: std::ptr::null_mut(),
        len: 0,
        capacity: 0,
    }
}

pub(super) fn buf_bytes(buf: &Buffer) -> &[u8] {
    if buf.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(buf.data, buf.len) }
    }
}

fn encode_exchange(id: u64, message: Message<'_>) -> Vec<u8> {
    #[expect(clippy::unwrap_used, reason = "unit check builds canonical frames")]
    Exchange {
        id: NonZeroU64::new(id).unwrap(),
        message,
    }
    .encode()
    .unwrap()
}

fn read_exchange(peer: &mut UnixStream) -> std::io::Result<(u8, u64)> {
    let mut word = [0; 8];
    peer.read_exact(&mut word)?;
    let mut body = vec![0; u64::from_le_bytes(word) as usize];
    peer.read_exact(&mut body)?;
    let decoded = Exchange::decode(&body).ok_or(std::io::ErrorKind::InvalidData)?;
    Ok((body[0], decoded.id.get()))
}

fn send_with_right(
    peer: &UnixStream,
    frame: &[u8],
    fd: std::os::fd::BorrowedFd<'_>,
) -> std::io::Result<()> {
    let n = crate::host::link_rights::send_with_right(peer, frame, fd)?;
    let mut peer = peer;
    peer.write_all(&frame[n..])
}

#[expect(
    clippy::unwrap_used,
    reason = "a unit check stops at the first broken op outcome"
)]
pub fn check_link_ops_225_to_228() -> std::io::Result<()> {
    let provider = sync_provider();
    let (client, mut peer) = UnixStream::pair()?;
    let binding = Binding::start(
        client,
        vec![(0, Slot::Manager), (1, Slot::Hub { serving: true })],
        false,
        SourceWindow::DEFAULT,
        None,
    )
    .map_err(std::io::Error::other)?;
    let net_grant = NetGrant::parse([
        "Connect 127.0.0.1/32 8080-8080",
        "Connect 127.0.0.1/32 8443-8443",
        "Resolve example.com",
        "Tls example.com 8443-8443 System",
    ])
    .unwrap();
    let net_rules = RulesStorage::new(net_grant.rules);
    let grants = [
        Grant {
            kind: GrantKind::Places as u8,
            provider: &raw const provider,
            handle: binding.places[0].handle(),
            terminal: false,
        },
        Grant {
            kind: GrantKind::Net as u8,
            provider: &raw const provider,
            handle: net_rules.handle(),
            terminal: false,
        },
        Grant {
            kind: GrantKind::Hub as u8,
            provider: &raw const provider,
            handle: binding.places[1].handle(),
            terminal: false,
        },
    ];
    let launch_not_serving = Metadata::source("test", 1, false).with_serving_generation(0);
    let launch_serving = Metadata::source("test", 1, false).with_serving_generation(1);
    let mut config = Config {
        root_limit: 1 << 20,
        args: std::ptr::null(),
        args_len: 0,
        grants: std::ptr::null(),
        grants_len: 0,
        provider: &raw const provider,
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
    let mut context = hirsel_rt_kernel::context::new(1 << 20);
    context.run = &raw const config;

    let birth = [b'c'; 41];
    let bad_birth = [b'x'; 41];
    let ws_ok = b"ws://127.0.0.1:8080/place/x/hirsel";
    let ws_denied_port = b"ws://127.0.0.1:9090/place/x/hirsel";
    let wss_ok = b"wss://example.com:8443/place/x/hirsel";
    let wss_no_tls = b"wss://other.example:8443/place/x/hirsel";
    let ftp_bad = b"ftp://127.0.0.1:8080/place/x/hirsel";

    for (places_grant, place_bytes, base_bytes) in [
        (3u64, &birth[..], &ws_ok[..]),       // Slot::Hub cannot open links
        (1, &b"short"[..], &ws_ok[..]),       // wrong birth length
        (1, &bad_birth[..], &ws_ok[..]),      // invalid birth prefix
        (1, &birth[..], &ftp_bad[..]),        // non-ws scheme
        (1, &birth[..], &ws_denied_port[..]), // Connect rule denies port 9090
        (1, &birth[..], &wss_no_tls[..]),     // Tls rule denies other.example
    ] {
        let target = [place_bytes, &[1]].concat();
        let p = view(&target);
        let b = view(base_bytes);
        let mut out = empty_buf();
        let outcome = unsafe {
            hirsel_core_place_link_open(
                &raw mut context,
                places_grant,
                2,
                &raw const p,
                &raw const b,
                LINK_ROOM,
                &raw mut out,
                0,
            )
        };
        assert_eq!(
            (outcome.status, outcome.error, outcome.value),
            (0, IoError::OK, 4)
        );
        assert_eq!(out.len, 0);
    }

    let token_t0 = *b"op225-tier0-tok!";
    let reg_t0: u64 = 41;
    let reg_t1: u64 = 42;
    let (tier1_ours, mut tier1_peer) = UnixStream::pair()?;
    let (accept_t1_ours, mut accept_t1_peer) = UnixStream::pair()?;
    let target = [&birth[..], &[1]].concat();
    let peer_birth = birth;
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let (op, id) = read_exchange(&mut peer)?;
        assert_eq!(op, exchange::LINK);
        peer.write_all(&encode_exchange(id, Message::Answer(&[0, 0])))?;

        for code in [3u8, 4, 5, 10, 20] {
            let (op, id) = read_exchange(&mut peer)?;
            assert_eq!(op, exchange::LINK);
            peer.write_all(&encode_exchange(id, Message::Answer(&[code])))?;
        }

        let (op, id) = read_exchange(&mut peer)?;
        assert_eq!(op, exchange::LINK);
        let (wrong, mut observer) = UnixStream::pair()?;
        observer.set_read_timeout(Some(Duration::from_secs(2)))?;
        let reply = [&[0u8, 2][..], &reg_t1.to_le_bytes()].concat();
        send_with_right(
            &peer,
            &encode_exchange(id, Message::Answer(&reply)),
            wrong.as_fd(),
        )?;
        drop(wrong);
        assert_eq!(observer.read(&mut [0])?, 0, "unexpected socket retained");

        let (op, id) = read_exchange(&mut peer)?;
        assert_eq!(op, exchange::LINK);
        peer.write_all(&encode_exchange(
            1,
            Message::Offer {
                kind: LinkKind::Wire,
                carrier: Carrier::Tier0(token_t0),
                registration: reg_t0,
                source: LinkSource::Child(&peer_birth),
            },
        ))?;
        let mut t0_reply = vec![0u8, 1];
        t0_reply.extend_from_slice(&reg_t0.to_le_bytes());
        t0_reply.extend_from_slice(&token_t0);
        peer.write_all(&encode_exchange(id, Message::Answer(&t0_reply)))?;

        let (op, id) = read_exchange(&mut peer)?;
        assert_eq!(op, exchange::LINK);
        let mut t1_reply = vec![0u8, 2];
        t1_reply.extend_from_slice(&reg_t1.to_le_bytes());
        send_with_right(
            &peer,
            &encode_exchange(id, Message::Answer(&t1_reply)),
            tier1_ours.as_fd(),
        )?;
        drop(tier1_ours);

        send_with_right(
            &peer,
            &encode_exchange(
                2,
                Message::Offer {
                    kind: LinkKind::Lifecycle,
                    carrier: Carrier::Tier1,
                    registration: 77,
                    source: LinkSource::Hub,
                },
            ),
            accept_t1_ours.as_fd(),
        )?;
        drop(accept_t1_ours);
        peer.write_all(&encode_exchange(
            3,
            Message::Offer {
                kind: LinkKind::Wire,
                carrier: Carrier::Tier0(*b"host-offer-tok!!"),
                registration: 88,
                source: LinkSource::Host,
            },
        ))?;

        drop(peer);
        Ok(())
    });

    let unlinked = context.available();
    for (room, requested) in [
        (1u64 << 30, (1u64 << 31) + 2 * 256 * 24),
        (u64::MAX / 2 + 1, u64::MAX),
    ] {
        let (p, b) = (view(&target), view(ws_ok));
        let mut out = empty_buf();
        let outcome = unsafe {
            hirsel_core_place_link_open(
                &raw mut context,
                1,
                2,
                &raw const p,
                &raw const b,
                room,
                &raw mut out,
                0,
            )
        };
        assert_eq!(
            (outcome.status, outcome.error, outcome.value),
            (0, IoError { tag: 1, code: 0 }, requested)
        );
        assert_eq!(out.len, 0);
        assert_eq!(context.available(), unlinked);
    }
    {
        let (p, b) = (view(&target), view(ws_ok));
        let mut out = empty_buf();
        let outcome = unsafe {
            hirsel_core_place_link_open(
                &raw mut context,
                1,
                2,
                &raw const p,
                &raw const b,
                LINK_ROOM,
                &raw mut out,
                0,
            )
        };
        assert_eq!(
            (outcome.status, outcome.error, outcome.value),
            (0, IoError::OK, 1)
        );
        assert_eq!(out.len, 0);
        assert_eq!(
            context.available(),
            unlinked,
            "a Public answer kept its charge"
        );
    }

    for code in [3u64, 4, 5, 10, 20, 5] {
        let (p, b) = (view(&target), view(ws_ok));
        let mut out = empty_buf();
        let outcome = unsafe {
            hirsel_core_place_link_open(
                &raw mut context,
                1,
                2,
                &raw const p,
                &raw const b,
                LINK_ROOM,
                &raw mut out,
                0,
            )
        };
        assert_eq!(
            (outcome.status, outcome.error, outcome.value),
            (0, IoError::OK, code),
            "op 225 refusal code {code}"
        );
        assert_eq!(out.len, 0);
        assert_eq!(
            context.available(),
            unlinked,
            "refusal {code} kept its charge"
        );
    }

    let mut out = empty_buf();
    let (p, b) = (view(&target), view(ws_ok));
    let outcome = unsafe {
        hirsel_core_place_link_open(
            &raw mut context,
            1,
            2,
            &raw const p,
            &raw const b,
            LINK_ROOM,
            &raw mut out,
            0,
        )
    };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 0)
    );
    let open_t0 = buf_bytes(&out);
    assert_eq!(open_t0.len(), 8 + 41 + 8);
    let ord_open_t0 = u64::from_le_bytes(open_t0[..8].try_into().unwrap());
    assert_eq!(ord_open_t0, 1);
    assert_eq!(&open_t0[8..49], &birth);
    assert_eq!(
        u64::from_le_bytes(open_t0[49..57].try_into().unwrap()),
        reg_t0
    );

    let mut accept_out = empty_buf();
    let outcome = unsafe {
        hirsel_core_place_link_accept(&raw mut context, 0, LINK_ROOM, &raw mut accept_out, 0)
    };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 0)
    );
    let acc1 = buf_bytes(&accept_out);
    assert_eq!(acc1.len(), 8 + 1 + 8 + 1 + 41);
    let ord_acc_t0 = u64::from_le_bytes(acc1[..8].try_into().unwrap());
    assert_eq!(ord_acc_t0, 2);
    assert_eq!(acc1[8], LinkKind::Wire as u8);
    assert_eq!(u64::from_le_bytes(acc1[9..17].try_into().unwrap()), reg_t0);
    assert_eq!(acc1[17], 1); // Source::Child
    assert_eq!(&acc1[18..59], &birth);

    let msg1 = view(b"hello-tier0");
    let outcome =
        unsafe { hirsel_core_place_link_send(&raw mut context, ord_open_t0, &raw const msg1, 0) };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 0)
    );
    let mut recv_buf = empty_buf();
    let outcome =
        unsafe { hirsel_core_place_link_recv(&raw mut context, ord_acc_t0, &raw mut recv_buf, 0) };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 0)
    );
    assert_eq!(buf_bytes(&recv_buf), b"hello-tier0");

    let msg2 = view(b"reply-tier0");
    let outcome =
        unsafe { hirsel_core_place_link_send(&raw mut context, ord_acc_t0, &raw const msg2, 0) };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 0)
    );
    let mut recv_buf2 = empty_buf();
    let outcome = unsafe {
        hirsel_core_place_link_recv(&raw mut context, ord_open_t0, &raw mut recv_buf2, 0)
    };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 0)
    );
    assert_eq!(buf_bytes(&recv_buf2), b"reply-tier0");

    let outcome = unsafe { hirsel_core_place_link_send(&raw mut context, 999, &raw const msg1, 0) };
    assert_eq!(outcome.value, 3);
    let mut unused = empty_buf();
    let outcome = unsafe { hirsel_core_place_link_recv(&raw mut context, 999, &raw mut unused, 0) };
    assert_eq!(outcome.value, 3);
    for len in [LINK_ROOM as usize + 1, carrier::FRAME_LIMIT + 1] {
        let oversized_buf = vec![0u8; len];
        let oversized = view(&oversized_buf);
        let outcome = unsafe {
            hirsel_core_place_link_send(&raw mut context, ord_open_t0, &raw const oversized, 0)
        };
        assert_eq!(outcome.value, 21);
    }
    let paid = 2 * LINK_ROOM + 2 * 256 * 24;
    let linked = context.available();
    for ordinal in [ord_open_t0, ord_acc_t0] {
        let closed = unsafe { hirsel_core_place_link_close(&raw mut context, ordinal, 3, 0) };
        assert_eq!(closed.value, 0);
    }
    assert_eq!(
        context.available(),
        linked + 2 * paid,
        "Tier 0 close refund"
    );

    let probe = [&birth[..], &[2]].concat();
    let (p, b) = (view(&probe), view(wss_ok));
    let mut out_t1 = empty_buf();
    let outcome = unsafe {
        hirsel_core_place_link_open(
            &raw mut context,
            1,
            2,
            &raw const p,
            &raw const b,
            LINK_ROOM,
            &raw mut out_t1,
            0,
        )
    };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 0)
    );
    let open_t1 = buf_bytes(&out_t1);
    assert_eq!(open_t1.len(), 57);
    let ord_open_t1 = u64::from_le_bytes(open_t1[..8].try_into().unwrap());
    assert_eq!(ord_open_t1, 3);
    assert_eq!(
        u64::from_le_bytes(open_t1[49..57].try_into().unwrap()),
        reg_t1
    );

    let t1_msg = view(b"ping-t1");
    let outcome =
        unsafe { hirsel_core_place_link_send(&raw mut context, ord_open_t1, &raw const t1_msg, 0) };
    assert_eq!(outcome.value, 0);
    let mut raw = [0u8; 15];
    tier1_peer.read_exact(&mut raw)?;
    assert_eq!(&raw[..8], &7u64.to_le_bytes());
    assert_eq!(&raw[8..], b"ping-t1");
    tier1_peer.write_all(&[&7u64.to_le_bytes()[..], b"pong-t1"].concat())?;
    drop(tier1_peer);
    let mut t1_recv = empty_buf();
    let outcome =
        unsafe { hirsel_core_place_link_recv(&raw mut context, ord_open_t1, &raw mut t1_recv, 0) };
    assert_eq!(outcome.value, 0);
    assert_eq!(buf_bytes(&t1_recv), b"pong-t1");
    let mut t1_eof = empty_buf();
    let outcome =
        unsafe { hirsel_core_place_link_recv(&raw mut context, ord_open_t1, &raw mut t1_eof, 0) };
    assert_eq!(outcome.value, 3);

    let mut acc2_out = empty_buf();
    let outcome = unsafe {
        hirsel_core_place_link_accept(&raw mut context, 0, LINK_ROOM, &raw mut acc2_out, 0)
    };
    assert_eq!(outcome.value, 0);
    let acc2 = buf_bytes(&acc2_out);
    assert_eq!(acc2.len(), 8 + 1 + 8 + 1);
    let ord_acc_hub = u64::from_le_bytes(acc2[..8].try_into().unwrap());
    assert_eq!(ord_acc_hub, 4);
    assert_eq!(acc2[8], LinkKind::Lifecycle as u8);
    assert_eq!(u64::from_le_bytes(acc2[9..17].try_into().unwrap()), 77);
    assert_eq!(acc2[17], 0); // Source::Hub
    accept_t1_peer.write_all(&[&2u64.to_le_bytes()[..], b"ok"].concat())?;
    drop(accept_t1_peer);
    let mut hub_recv = empty_buf();
    let outcome =
        unsafe { hirsel_core_place_link_recv(&raw mut context, ord_acc_hub, &raw mut hub_recv, 0) };
    assert_eq!(outcome.value, 0);
    assert_eq!(buf_bytes(&hub_recv), b"ok");

    let mut acc3_out = empty_buf();
    let outcome = unsafe {
        hirsel_core_place_link_accept(&raw mut context, 0, LINK_ROOM, &raw mut acc3_out, 0)
    };
    assert_eq!(outcome.value, 0);
    let acc3 = buf_bytes(&acc3_out);
    assert_eq!(acc3.len(), 8 + 1 + 8 + 1);
    let ord_acc_host = u64::from_le_bytes(acc3[..8].try_into().unwrap());
    assert_eq!(ord_acc_host, 5);
    assert_eq!(acc3[8], LinkKind::Wire as u8);
    assert_eq!(u64::from_le_bytes(acc3[9..17].try_into().unwrap()), 88);
    assert_eq!(acc3[17], 2); // Source::Host

    #[expect(
        clippy::disallowed_methods,
        reason = "unit check joins its peer thread and propagates any panic or IO error"
    )]
    server
        .join()
        .map_err(|_| std::io::Error::other("peer thread panicked"))??;

    let mut acc_closed = empty_buf();
    let outcome = unsafe {
        hirsel_core_place_link_accept(&raw mut context, 0, LINK_ROOM, &raw mut acc_closed, 0)
    };
    assert_eq!(outcome.value, 3);
    let available = context.available();
    let outcome = unsafe {
        hirsel_core_place_link_accept(&raw mut context, 0, 1 << 30, &raw mut acc_closed, 0)
    };
    assert_eq!(
        (outcome.error, outcome.value),
        (IoError { tag: 1, code: 0 }, (1 << 31) + 2 * 256 * 24)
    );
    assert_eq!(context.available(), available);

    config.launch = &raw const launch_not_serving;
    let mut gated = empty_buf();
    let outcome =
        unsafe { hirsel_core_place_link_accept(&raw mut context, 0, LINK_ROOM, &raw mut gated, 0) };
    assert_eq!(outcome.value, 4);

    config.launch = std::ptr::null();
    let outcome =
        unsafe { hirsel_core_place_link_accept(&raw mut context, 0, LINK_ROOM, &raw mut gated, 0) };
    assert_eq!(outcome.value, 4);

    config.launch = &raw const launch_serving;
    config.capabilities_len = 0;
    let outcome =
        unsafe { hirsel_core_place_link_accept(&raw mut context, 0, LINK_ROOM, &raw mut gated, 0) };
    assert_eq!(outcome.value, u64::from(UNAVAILABLE));
    Ok(())
}

#[cfg(feature = "record")]
#[expect(
    clippy::unwrap_used,
    reason = "a unit check stops at the first broken recording refusal"
)]
pub fn check_link_ops_recording_refusal(taped: Provider) -> std::io::Result<()> {
    assert!(hirsel_rt_kernel::recording::owns(&taped));
    let (client, mut peer) = UnixStream::pair()?;
    let binding = Binding::start(
        client,
        vec![(0, Slot::Manager)],
        false,
        SourceWindow::DEFAULT,
        None,
    )
    .map_err(std::io::Error::other)?;
    let net_grant = NetGrant::parse(["Connect 127.0.0.1/32 8080-8080"]).unwrap();
    let net_rules = RulesStorage::new(net_grant.rules);

    let token = *b"rec-fail-closed!";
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
    peer_end.outbound.push(b"queued".to_vec()).unwrap();
    let ordinal = binding.places[0].service.bind(live_end);

    let grants = [
        Grant {
            kind: GrantKind::Places as u8,
            provider: &raw const taped,
            handle: binding.places[0].handle(),
            terminal: false,
        },
        Grant {
            kind: GrantKind::Net as u8,
            provider: &raw const taped,
            handle: net_rules.handle(),
            terminal: false,
        },
    ];
    let launch_serving = Metadata::source("test", 1, false).with_serving_generation(1);
    let config = Config {
        root_limit: 1 << 20,
        args: std::ptr::null(),
        args_len: 0,
        grants: std::ptr::null(),
        grants_len: 0,
        provider: &raw const taped,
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
    let mut context = hirsel_rt_kernel::context::new(1 << 20);
    context.run = &raw const config;

    let birth = [b'c'; 41];
    let p = view(&birth);
    let b = view(b"ws://127.0.0.1:8080/place/x/hirsel");
    let mut out = empty_buf();
    let outcome = unsafe {
        hirsel_core_place_link_open(
            &raw mut context,
            1,
            2,
            &raw const p,
            &raw const b,
            LINK_ROOM,
            &raw mut out,
            0,
        )
    };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 5)
    );

    let frame = view(b"must-not-send");
    let outcome =
        unsafe { hirsel_core_place_link_send(&raw mut context, ordinal, &raw const frame, 0) };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 3)
    );

    let outcome =
        unsafe { hirsel_core_place_link_recv(&raw mut context, ordinal, &raw mut out, 0) };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 3)
    );

    let outcome =
        unsafe { hirsel_core_place_link_accept(&raw mut context, 0, LINK_ROOM, &raw mut out, 0) };
    assert_eq!(
        (outcome.status, outcome.error, outcome.value),
        (0, IoError::OK, 5)
    );

    drop(binding);
    let mut leaked = [0u8; 1];
    assert_eq!(peer.read(&mut leaked)?, 0);
    drop(peer_end);
    Ok(())
}
