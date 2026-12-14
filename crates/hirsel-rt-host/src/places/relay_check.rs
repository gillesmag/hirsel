use super::{
    Completion, carrier, hirsel_core_place_link_open, hirsel_core_place_link_recv,
    hirsel_core_place_link_send, link, relay,
    wire_check::{LINK_ROOM, buf_bytes, empty_buf, nop_diag, sync_provider, view},
};
use crate::{entry::ServingStartup, net::RulesStorage};
use hirsel_core_ids::launch::{
    GrantKind, LaunchClass, LaunchRoom, Metadata,
    exchange::{self, Exchange, Message, SourceWindow},
};
use hirsel_core_net::NetGrant;
use hirsel_rt_kernel::{
    entry::{Grant, Requirement},
    process::Config,
    provider::IoError,
    tasks::SchedulerProvider,
};
use std::{
    io::{Read, Write},
    num::NonZeroU64,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn hub_launch() -> Metadata {
    let mut launch = Metadata::source("test", 1, false)
        .with_serving_generation(1)
        .with_classes(vec![LaunchClass {
            param: 0,
            tag: *b"aaaaa",
            bound: 1,
            fence: Vec::new(),
            key_bytes: 0,
            seed_bytes: 0,
            front_origin: String::new(),
            name: "near".into(),
            incarnation: 1,
            room: LaunchRoom::Process,
            tenant: String::new(),
            hub: (String::new(), 0),
        }]);
    launch.set_has_places(true);
    launch
}

fn split(launch: &Metadata) -> std::io::Result<(OwnedFd, OwnedFd, OwnedFd, UnixStream)> {
    let (theirs, launcher) = UnixStream::pair()?;
    let (Some(app), Some(local), Some(upstream)) =
        ServingStartup::split_hub_places(Some(theirs.into()), false, true, true, launch)?
    else {
        return Err(std::io::Error::other("a Hub with classes must split"));
    };
    Ok((app, local, upstream, launcher))
}

fn broker(
    local: OwnedFd,
    upstream: OwnedFd,
    withheld: Arc<Mutex<Vec<u64>>>,
) -> std::io::Result<()> {
    let (local, upstream) = (UnixStream::from(local), UnixStream::from(upstream));
    local.set_nonblocking(false)?;
    upstream.set_nonblocking(false)?;
    let (mut up_from, mut up_to) = (local.try_clone()?, upstream.try_clone()?);
    std::thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = up_from.read(&mut buf) {
            if up_to.write_all(&buf[..n]).is_err() {
                break;
            }
        }
    });
    let (mut down_from, mut down_to) = (upstream, local);
    std::thread::spawn(move || {
        loop {
            let mut word = [0; 8];
            if down_from.read_exact(&mut word).is_err() {
                return;
            }
            let mut body = vec![0; u64::from_le_bytes(word) as usize];
            if down_from.read_exact(&mut body).is_err() {
                return;
            }
            let id = body
                .get(1..9)
                .map(|w| u64::from_le_bytes(w.try_into().unwrap_or_default()));
            if body.first() == Some(&exchange::ANSWER)
                && id.is_some_and(|id| {
                    withheld
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains(&id)
                })
            {
                continue;
            }
            if down_to.write_all(&word).is_err() || down_to.write_all(&body).is_err() {
                return;
            }
        }
    });
    Ok(())
}

fn read_frame(launcher: &mut UnixStream) -> std::io::Result<(u8, u64)> {
    let mut word = [0; 8];
    launcher.read_exact(&mut word)?;
    let mut body = vec![0; u64::from_le_bytes(word) as usize];
    launcher.read_exact(&mut body)?;
    let decoded = Exchange::decode(&body).ok_or(std::io::ErrorKind::InvalidData)?;
    Ok((body[0], decoded.id.get()))
}

fn answer(
    launcher: &UnixStream,
    id: u64,
    reply: &[u8],
    carrier: Option<UnixStream>,
) -> std::io::Result<()> {
    #[expect(clippy::unwrap_used, reason = "the check answers canonical frames")]
    let frame = Exchange {
        id: NonZeroU64::new(id).unwrap(),
        message: Message::Answer(reply),
    }
    .encode()
    .unwrap();
    let sent = match &carrier {
        Some(carrier) => {
            crate::host::link_rights::send_with_right(launcher, &frame, carrier.as_fd())?
        }
        None => 0,
    };
    let mut launcher = launcher;
    launcher.write_all(&frame[sent..])
}

fn link_open<'a>(birth: &'a [u8; 41], tail: &'a [u8]) -> Message<'a> {
    Message::Link {
        policy: exchange::LinkPolicy::AnyHostLink,
        timeout_ms: exchange::MAX_TIMEOUT_MS,
        birth,
        base: b"ws://h/p",
        tail,
    }
}

fn tier1(registration: u64) -> Vec<u8> {
    [&[0, 2][..], &registration.to_le_bytes()].concat()
}

fn closed(holder: &mut UnixStream) -> bool {
    let _ = holder.set_read_timeout(Some(Duration::from_secs(5)));
    matches!(holder.read(&mut [0]), Ok(0))
}

#[expect(
    clippy::unwrap_used,
    reason = "a unit check stops at the first broken op outcome"
)]
fn check_ops_across_the_split(
    provider: &hirsel_rt_kernel::provider::Provider,
) -> std::io::Result<()> {
    let launch = hub_launch();
    let (app, local, upstream, mut launcher) = split(&launch)?;
    let places = [Requirement {
        kind: GrantKind::Places as u8,
        index: 0,
    }];
    let mut started =
        super::start(app, Some(upstream), &places, &launch).map_err(std::io::Error::other)?;
    broker(local, started.upstream.take().unwrap(), Arc::default())?;
    let net = NetGrant::parse(["Connect 127.0.0.1/32 8080-8080"]).unwrap();
    let net = RulesStorage::new(net.rules);
    let grants = [
        Grant {
            kind: GrantKind::Places as u8,
            provider,
            handle: started.handles[0],
            terminal: false,
        },
        Grant {
            kind: GrantKind::Net as u8,
            provider,
            handle: net.handle(),
            terminal: false,
        },
    ];
    let config = Config {
        root_limit: 1 << 20,
        args: std::ptr::null(),
        args_len: 0,
        grants: std::ptr::null(),
        grants_len: 0,
        provider,
        state: std::ptr::null_mut(),
        diagnostic: nop_diag,
        describe: None,
        scheduler: SchedulerProvider::default(),
        stop_fd: -1,
        capabilities: grants.as_ptr(),
        capabilities_len: grants.len(),
        close_grants: None,
        launch: &raw const launch,
        describe_output: None,
    };
    let mut context = hirsel_rt_kernel::context::new(1 << 20);
    context.run = &raw const config;
    let (birth, base) = ([b'c'; 41], b"ws://127.0.0.1:8080/place/x/hirsel");
    let token = *b"split-tier0-tok!";
    let (ours, mut holder) = UnixStream::pair()?;
    let peer = std::thread::spawn(move || -> std::io::Result<UnixStream> {
        let (op, id) = read_frame(&mut launcher)?;
        assert_eq!(op, exchange::LINK);
        answer(&launcher, id, &tier1(42), Some(ours))?;
        let (op, id) = read_frame(&mut launcher)?;
        assert_eq!(op, exchange::LINK);
        answer(
            &launcher,
            id,
            &[&[0, 1][..], &41u64.to_le_bytes(), &token].concat(),
            None,
        )?;
        Ok(launcher)
    });
    let open = |context: &mut hirsel_rt_kernel::Context| {
        let target = [&birth[..], &[2]].concat();
        let (p, b) = (view(&target), view(base));
        let mut out = empty_buf();
        let outcome = unsafe {
            hirsel_core_place_link_open(
                context,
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
        let out = buf_bytes(&out).to_vec();
        assert_eq!(out.len(), 57);
        (
            u64::from_le_bytes(out[..8].try_into().unwrap()),
            u64::from_le_bytes(out[49..].try_into().unwrap()),
        )
    };

    assert_eq!(open(&mut context), (1, 42));
    let ping = view(b"ping");
    let outcome = unsafe { hirsel_core_place_link_send(&raw mut context, 1, &raw const ping, 0) };
    assert_eq!(outcome.value, 0);
    let mut record = [0; 12];
    holder.read_exact(&mut record)?;
    assert_eq!(record, *b"\x04\0\0\0\0\0\0\0ping");
    holder.write_all(b"\x04\0\0\0\0\0\0\0pong")?;
    let mut got = empty_buf();
    let outcome = unsafe { hirsel_core_place_link_recv(&raw mut context, 1, &raw mut got, 0) };
    assert_eq!((outcome.value, buf_bytes(&got)), (0, &b"pong"[..]));

    assert_eq!(open(&mut context), (2, 41));
    let holder_t0 = carrier::meet(
        token,
        false,
        carrier::Room::unpaid(carrier::FRAME_LIMIT as u64),
    );
    holder_t0.outbound.push(b"t0".to_vec()).unwrap();
    let mut got = empty_buf();
    let outcome = unsafe { hirsel_core_place_link_recv(&raw mut context, 2, &raw mut got, 0) };
    assert_eq!((outcome.value, buf_bytes(&got)), (0, &b"t0"[..]));
    #[expect(
        clippy::disallowed_methods,
        reason = "unit check joins its peer thread and propagates any panic or IO error"
    )]
    let launcher = peer
        .join()
        .map_err(|_| std::io::Error::other("peer thread panicked"))??;
    drop(started);
    drop(launcher);
    Ok(())
}

#[expect(
    clippy::unwrap_used,
    reason = "a unit check stops at the first broken exchange"
)]
fn check_carriers_without_a_claim() -> std::io::Result<()> {
    let launch = hub_launch();
    let (app, local, upstream, mut launcher) = split(&launch)?;
    let pair = carrier::relay_pair();
    let runner = relay::start(upstream, pair)?;
    let link = link::Link::start(app.into(), SourceWindow::DEFAULT, Some(pair))?;
    let withheld = Arc::<Mutex<Vec<u64>>>::default();
    broker(local, runner, withheld.clone())?;
    let wait = |completion: &Completion| -> Option<(super::Answer, bool)> {
        for _ in 0..500 {
            if let Some(answer) = completion.0.lock().unwrap().1.take() {
                return Some((answer, completion.1.lock().unwrap().take().is_some()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    };
    let issue = |message: Message<'_>, end: Instant| {
        let completion = Completion::new();
        let waiter = link::Waiter {
            completion: completion.clone(),
            token: 0,
        };
        let id = link.issue(link::Issue { message, end }, waiter).unwrap();
        (completion, id)
    };
    let birth = [b'c'; 41];
    let tail = [&3u64.to_le_bytes()[..], &[0; 17]].concat();
    let far = Instant::now() + Duration::from_secs(60);

    let (call, _) = issue(
        Message::Issue {
            slot: 3,
            timeout_ms: 2500,
            target: exchange::Target::Hub,
            argument: b"x",
        },
        far,
    );
    let (_, id) = read_frame(&mut launcher)?;
    let (ours, mut holder) = UnixStream::pair()?;
    answer(&launcher, id, &[0, b'k'], Some(ours))?;
    assert_eq!(wait(&call), Some(((0, vec![b'k']), false)));
    assert!(closed(&mut holder), "a carrier on a call answer is closed");

    let (_, id) = issue(link_open(&birth, &tail), far);
    assert_eq!(read_frame(&mut launcher)?, (exchange::LINK, id.get()));
    link.cancel(id);
    assert_eq!(read_frame(&mut launcher)?, (exchange::CANCEL, id.get()));
    withheld.lock().unwrap().push(id.get());
    let (ours, mut holder) = UnixStream::pair()?;
    answer(&launcher, id.get(), &tier1(7), Some(ours))?;
    assert!(closed(&mut holder), "a cancelled open's carrier is closed");

    let (cut, id) = issue(
        link_open(&birth, &tail),
        Instant::now() + Duration::from_millis(300),
    );
    assert_eq!(read_frame(&mut launcher)?, (exchange::LINK, id.get()));
    withheld.lock().unwrap().push(id.get());
    let (ours, mut holder) = UnixStream::pair()?;
    answer(&launcher, id.get(), &tier1(8), Some(ours))?;
    assert_eq!(wait(&cut), Some(((20, Vec::new()), false)));
    assert!(
        closed(&mut holder),
        "a carrier past its open's cutoff is closed"
    );

    let (live, id) = issue(link_open(&birth, &tail), far);
    assert_eq!(read_frame(&mut launcher)?, (exchange::LINK, id.get()));
    let (ours, _holder) = UnixStream::pair()?;
    answer(&launcher, id.get(), &tier1(9), Some(ours))?;
    assert_eq!(wait(&live), Some(((0, tier1(9)[1..].to_vec()), true)));
    link.close();
    Ok(())
}

pub fn check_split_hub_tier1_relay() -> std::io::Result<()> {
    let provider = sync_provider();
    check_ops_across_the_split(&provider)?;
    check_carriers_without_a_claim()?;
    check_streamed_frames()
}

fn check_streamed_frames() -> std::io::Result<()> {
    let (source, mut launcher) = UnixStream::pair()?;
    let mut runner = UnixStream::from(relay::start(source.into(), 0)?);
    runner.set_nonblocking(false)?;
    runner.set_read_timeout(Some(Duration::from_secs(5)))?;
    launcher.set_write_timeout(Some(Duration::from_secs(5)))?;

    let size = (1 << 16) + 17u64;
    let mut frames = vec![0; 8];
    frames.extend_from_slice(&size.to_le_bytes());
    frames.extend((0..size).map(|i| i as u8));
    frames.extend_from_slice(b"\x01\0\0\0\0\0\0\0a");
    std::thread::scope(|scope| {
        let sending = scope.spawn(|| launcher.write_all(&frames));
        let mut got = vec![0; frames.len()];
        runner.read_exact(&mut got)?;
        assert_eq!(got, frames);
        sending
            .join()
            .map_err(|_| std::io::Error::other("launcher writer panicked"))??;
        Ok(())
    })
}
