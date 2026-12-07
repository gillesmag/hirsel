use super::*;
#[cfg(target_os = "linux")]
use std::os::fd::FromRawFd;
use std::{io::Write, os::unix::net::UnixStream};

/// An edge wakes only its direction. A batch collected before closing a
/// socket cannot wake a waiter on the replacement in the same slot.
#[test]
fn s0_net_rearm_ignores_stale_directional_readiness() {
    use crate::ready::Ready;

    let (socket, _peer) = UnixStream::pair().unwrap();
    let mut sockets = Sockets::default();
    let key = sockets.insert(socket.into()).unwrap();
    sockets.arm(key, false, 101).unwrap();
    let first = sockets.arm(key, true, 201).unwrap();
    let mut ready = Vec::new();
    sockets.dispatch(first, Ready::READABLE, |t| ready.push(t));
    assert_eq!(ready, [101]);
    sockets.dispatch(first, Ready::WRITABLE, |t| ready.push(t));
    assert_eq!(ready, [101, 201]);

    assert!(sockets.release(key));
    let (socket, _peer) = UnixStream::pair().unwrap();
    let replacement = sockets.insert(socket.into()).unwrap();
    let second = sockets.arm(replacement, false, 102).unwrap();
    let slot_mask = (SOCKET_SLOT_LIMIT - 1) as u64;
    assert_eq!(
        first & slot_mask,
        second & slot_mask,
        "the registry reuses the slot"
    );
    assert_ne!(first, second, "a replacement has a fresh readiness tag");
    sockets.dispatch(first, Ready::READABLE, |t| ready.push(t));
    assert_eq!(ready, [101, 201], "the old edge must not wake a new reader");
    sockets.dispatch(second, Ready::READABLE, |t| ready.push(t));
    assert_eq!(ready, [101, 201, 102]);
}

#[test]
fn a_busy_driver_turn_leaves_readiness_for_the_next_worker() {
    let mut sockets = Sockets::default();
    let (socket, mut peer) = UnixStream::pair().unwrap();
    socket.set_nonblocking(true).unwrap();
    let key = sockets.insert(socket.into()).unwrap();
    sockets.arm(key, false, 17).unwrap();
    let driver = sockets.poller().unwrap();
    let held = driver.try_turn().unwrap();
    peer.write_all(b"x").unwrap();
    let busy = std::thread::scope(|scope| {
        scope
            .spawn(|| driver.poll(Some(0)).unwrap().is_none())
            .join()
            .unwrap()
    });
    drop(held);
    assert!(busy);
    let events = driver.poll(Some(0)).unwrap().unwrap();
    assert!(driver.poll(Some(0)).unwrap().is_none());
    let mut tokens = Vec::new();
    sockets.dispatch_polled(events, |token| tokens.push(token));
    assert_eq!(tokens, [17]);

    let events = driver.poll(Some(0)).unwrap().unwrap();
    assert_eq!(sockets.dispatch_polled(events, |_| unreachable!()), 0);
}

/// Poll until `token` is readied or two seconds pass.
fn readied(sockets: &mut Sockets, token: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        let mut found = false;
        sockets
            .poll(Some(20_000_000), |t| found |= t == token)
            .unwrap();
        if found {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
#[test]
fn refused_submit_keeps_a_closed_socket_until_consumed() {
    use std::sync::atomic::Ordering::Relaxed;
    if reactor().unwrap() != Reactor::IoUring {
        return;
    }
    let (socket, _peer) = UnixStream::pair().unwrap();
    let mut sockets = Sockets::default();
    let key = sockets.insert(socket.into()).unwrap();
    sockets.record_mut(key).zero_copy = Some(true);
    let (poller, tag) = sockets.send_target(key).unwrap().unwrap();
    let Backend::Uring(ring) = &poller.backend else {
        unreachable!()
    };
    let owner = Arc::downgrade(&sockets.record(key).fd);
    let mut slot = poller.tx_slot(1).unwrap();
    slot.bytes()[0] = b'x';

    ring.refuse_submit.store(true, Relaxed);
    sockets.arm(key, false, 17).unwrap();
    slot.send(tag, 0..1).unwrap();
    slot.cancel();
    drop(slot);
    assert!(sockets.release(key));
    assert!(owner.upgrade().is_some(), "closed before SQ consumption");

    ring.refuse_submit.store(false, Relaxed);
    poller.poll(Some(0)).unwrap();
    assert!(owner.upgrade().is_none(), "retained after SQ consumption");
}

/// Workers migrate, so the thread that registered a socket may be gone
/// when it becomes readable. io_uring ties a poll to its submitting task.
#[test]
fn a_socket_registered_by_an_exited_thread_still_reports_readiness() {
    let mut sockets = Sockets::default();
    let (socket, mut peer) = UnixStream::pair().unwrap();
    socket.set_nonblocking(true).unwrap();
    let key = sockets.insert(socket.into()).unwrap();
    let sockets = std::thread::scope(|scope| {
        scope
            .spawn(move || {
                sockets.arm(key, false, 5).unwrap();
                sockets
            })
            .join()
            .unwrap()
    });
    let mut sockets = sockets;
    // The registration's first report, before any byte arrived.
    sockets.poll(Some(0), |_| {}).unwrap();
    peer.write_all(b"x").unwrap();
    sockets.arm(key, false, 6).unwrap();
    assert!(readied(&mut sockets, 6), "{:?}", reactor());
}

/// Each direction of a socket waits on its own readiness. A writer that
/// parks on a full socket while a reader's wait is already in the kernel
/// is woken once the peer drains it, and that wakes no reader, on epoll
/// and, where the kernel offers it, on io_uring.
///
/// Slot pollers, with epoll as the oracle: a socket registered on slot 0
/// and released from slot 1 (not its home) is unregistered at its home
/// and closed, so its peer reads the end of stream; a socket opened next,
/// usually on the freed descriptor number, and registered on slot 0 is
/// reported under its own token alone, never the released one's.
#[test]
fn a_writer_parked_beside_a_waiting_reader_is_woken_alone() {
    use std::io::Read;
    #[cfg_attr(not(target_os = "linux"), expect(unused_mut))]
    let mut makers: Vec<fn() -> io::Result<Arc<Poller>>> = vec![Poller::new_readiness];
    #[cfg(target_os = "linux")]
    if kernel_offers_io_uring() {
        makers.push(|| Poller::new_uring_with(ReactorPlan::DEFAULT));
    }
    let mut oracle = None;
    for make in makers {
        let seen = cross_home_release(make);
        // Whether the number was reused depends on descriptors other tests
        // open meanwhile, so it is reported, not compared.
        let law = (seen.1, seen.2, seen.3.clone());
        assert_eq!(law, (true, true, vec![2]), "{seen:?}");
        assert_eq!(*oracle.get_or_insert_with(|| law.clone()), law);
        let poller = make().unwrap();
        let backend = poller.reactor();
        let mut sockets = Sockets::default();
        sockets.poller = Some(poller);
        let (mut socket, mut peer) = UnixStream::pair().unwrap();
        socket.set_nonblocking(true).unwrap();
        peer.set_nonblocking(true).unwrap();
        let fd = socket.try_clone().unwrap();
        let key = sockets.insert(fd.into()).unwrap();
        sockets.arm(key, false, 1).unwrap();
        // Let any first report settle so the reader's wait is in the kernel.
        sockets.poll(Some(0), |_| {}).unwrap();
        sockets.arm(key, false, 1).unwrap();
        // The writer parks only after its write would block.
        let chunk = [0u8; 4096];
        while socket.write(&chunk).is_ok() {}
        sockets.arm(key, true, 2).unwrap();
        let mut drain = [0u8; 65536];
        while peer.read(&mut drain).is_ok() {}
        let mut woken = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !woken.contains(&2) && std::time::Instant::now() < deadline {
            sockets
                .poll(Some(20_000_000), |token| woken.push(token))
                .unwrap();
        }
        assert_eq!(woken, [2], "{backend:?}");
    }
}

/// See `a_writer_parked_beside_a_waiting_reader_is_woken_alone`. Returns
/// whether the new socket reused the released one's number, whether the
/// home reported nothing before B turned readable, whether the released
/// socket's peer read its end, and the tokens the home reported.
fn cross_home_release(make: fn() -> io::Result<Arc<Poller>>) -> (bool, bool, bool, Vec<u64>) {
    use std::cell::Cell;
    use std::io::Read;
    thread_local! {
        static HERE: Cell<Option<Here>> = const { Cell::new(None) };
    }
    fn here() -> Option<Here> {
        HERE.get()
    }
    let at = |slot| HERE.set(Some(Here { unit: 1, slot }));
    let pollers = vec![make().unwrap(), make().unwrap()];
    let choice = match pollers[0].reactor() {
        #[cfg(target_os = "linux")]
        Reactor::IoUring => Choice::IoUring,
        _ => Choice::Readiness(Fallback::Planned),
    };
    let pollers = share(pollers, choice, here).unwrap();
    pollers.publish();
    let mut sockets = Sockets::default();
    let mut woken = Vec::new();
    let turn = |sockets: &mut Sockets, woken: &mut Vec<u64>| {
        if let Some(events) = pollers[0].poll(Some(20_000_000)).unwrap() {
            sockets.dispatch_polled(events, |token| woken.push(token));
        }
    };
    let (a, mut peer_a) = UnixStream::pair().unwrap();
    a.set_nonblocking(true).unwrap();
    peer_a.set_nonblocking(true).unwrap();
    let fd_a = a.as_raw_fd();
    at(0);
    let ka = sockets.insert(a.into()).unwrap();
    sockets.arm(ka, false, 1).unwrap();
    // The home's turn puts the poll in the kernel; then A turns readable.
    turn(&mut sockets, &mut woken);
    woken.clear();
    peer_a.write_all(b"x").unwrap();
    // Released by a unit now on slot 1: the removal goes to slot 0, and
    // the descriptor closes with A's readiness still pending there.
    at(1);
    assert!(sockets.release(ka));
    let (b, mut peer_b) = UnixStream::pair().unwrap();
    b.set_nonblocking(true).unwrap();
    let reused = b.as_raw_fd() == fd_a;
    at(0);
    let kb = sockets.insert(b.into()).unwrap();
    sockets.arm(kb, false, 2).unwrap();
    // Nothing is readable on B yet: no report may reach its reader.
    turn(&mut sockets, &mut woken);
    let quiet = woken.is_empty();
    peer_b.write_all(b"y").unwrap();
    let mut ended = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !(ended && woken.contains(&2)) && std::time::Instant::now() < deadline {
        turn(&mut sockets, &mut woken);
        // Unread bytes make the close a reset; the end of stream follows.
        ended |= matches!(peer_a.read(&mut [0u8; 8]), Ok(0));
    }
    drop(sockets);
    HERE.set(None);
    (reused, quiet, ended, woken)
}

#[cfg(target_os = "linux")]
#[test]
fn reaping_counts_every_completion() {
    use io_uring::opcode::PollRemove;

    // Removal completions produce no event in the caller's array.
    let ring = Uring::with_cq_size(512).unwrap();
    let mut events = [crate::ready::Event::EMPTY; 128];
    let pending = || ring.ring.cq_len();
    for initial in [129, 100] {
        for submitted in 1..=129 {
            ring.push(PollRemove::new(0).build().user_data(REMOVED), None);
            if submitted <= initial && (submitted % 64 == 0 || submitted == initial) {
                ring.enter(Some(0));
            }
        }
        assert_eq!(pending(), initial);
        assert_eq!(ring.wait(&mut events, Some(0)).unwrap(), 0);
        assert_eq!(pending(), 1, "initial backlog {initial}");
        assert!(ring.due());
        assert_eq!(ring.wait(&mut events, Some(0)).unwrap(), 0);
        assert_eq!(pending(), 0);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn replaced_watch_leaves_one_poll() {
    use io_uring::{opcode::Send, types::Fd};

    let ring = Uring::open().unwrap();
    ring.enter(Some(0));
    let poll_count = || {
        let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", ring.ring.as_raw_fd()))
            .unwrap();
        let (_, polls) = info.split_once("PollList:\n").unwrap();
        polls
            .lines()
            .take_while(|line| line.starts_with("  op="))
            .count()
    };
    let baseline = poll_count();
    let socket = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let peer = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    peer.connect(socket.local_addr().unwrap()).unwrap();
    let fd = Arc::new(OwnedFd::from(socket));
    let tag = 3;
    let settle = || {
        let mut events = [crate::ready::Event::EMPTY; 128];
        for _ in 0..16 {
            if !ring.due() {
                return;
            }
            ring.wait(&mut events, Some(0)).unwrap();
        }
        assert!(!ring.due(), "poll removals did not settle");
    };
    ring.add(tag, fd.clone()).unwrap();
    ring.enter(Some(0));
    settle();
    // The peer's send runs in the same enter, just ahead of the removal: it
    // makes the watch readable, and the poll's wake leaves task work that
    // owns the poll when the removal meets it. The owner runs that task work
    // only as it leaves the kernel, so no tick or preemption can run it first.
    static DATAGRAM: [u8; 1] = *b"x";
    ring.recover_watches();
    ring.push(
        Send::new(Fd(peer.as_raw_fd()), DATAGRAM.as_ptr(), 1)
            .build()
            .user_data(REMOVED),
        None,
    );
    ring.watches().submit_recovery(&ring).unwrap();
    ring.enter(Some(0));
    settle();
    assert!(ring.watches().retried > 0, "no retriable removal observed");
    assert_eq!(poll_count(), baseline + 1);
    assert!(ring.remove(tag));
    settle();
    assert_eq!(poll_count(), baseline);

    // Thirty-two replacements followed by another recovery before reaping.
    // The second recovery has 32 old removals and 64 replacement SQEs.
    for tag in 1..=32 {
        ring.add(tag, fd.clone()).unwrap();
    }
    settle();
    for _ in 0..2 {
        ring.recover_watches();
        ring.watches().submit_recovery(&ring).unwrap();
        assert_eq!(ring.pending_submissions(), 64);
        ring.enter(Some(0));
    }
    settle();
    assert_eq!(poll_count(), baseline + 32);
    for tag in 1..=32 {
        assert!(ring.remove(tag));
    }
    settle();
    assert_eq!(poll_count(), baseline);
}

/// More sockets turn ready at once than the io_uring completion queue
/// holds. Every one must still be reported: none of the edges past the
/// queue's capacity may be lost.
#[test]
fn readiness_beyond_the_completion_queue_is_all_reported() {
    const CQ_ENTRIES: u32 = 128;
    let (poller, completion_entries) = match reactor().unwrap() {
        #[cfg(target_os = "linux")]
        Reactor::IoUring => {
            let ring = Uring::with_cq_size(CQ_ENTRIES).unwrap();
            let entries = ring.ring.cq_entries() as u32;
            (Poller::from_uring(ring), entries)
        }
        #[cfg(target_os = "linux")]
        Reactor::Epoll => (Poller::new_readiness().unwrap(), CQ_ENTRIES),
        #[cfg(target_os = "macos")]
        Reactor::Kqueue => (Poller::new_readiness().unwrap(), CQ_ENTRIES),
    };
    // Three times the CQ takes 768 socket fds, leaving room under the
    // nightly service's soft limit of 1,024 for the reactor and other tests.
    let socket_count = 3 * completion_entries as usize;
    let mut sockets = Sockets::default();
    sockets.poller = Some(poller);
    let mut peers = Vec::with_capacity(socket_count);
    let mut keys = Vec::with_capacity(socket_count);
    for token in 0..socket_count as u64 {
        let (socket, peer) = UnixStream::pair().unwrap();
        socket.set_nonblocking(true).unwrap();
        let key = sockets.insert(socket.into()).unwrap();
        sockets.arm(key, false, token).unwrap();
        keys.push(key);
        peers.push(peer);
    }
    // Each registration's first report, before any byte arrived. A reader
    // woken now finds no byte and waits again, as a real waiter does. The
    // reactor must settle: no readiness is reported while nothing changes.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut woken = Vec::new();
    while sockets.poll(Some(0), |token| woken.push(token)).unwrap() != 0 {
        for token in woken.drain(..) {
            sockets.arm(keys[token as usize], false, token).unwrap();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "readiness never settled under {:?}",
            reactor()
        );
    }
    for peer in &mut peers {
        peer.write_all(b"x").unwrap();
    }
    let mut seen = vec![false; socket_count];
    let mut left = socket_count;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while left != 0 && std::time::Instant::now() < deadline {
        sockets
            .poll(Some(20_000_000), |token| {
                let seen = &mut seen[token as usize];
                left -= usize::from(!*seen);
                *seen = true;
            })
            .unwrap();
    }
    assert_eq!(
        left,
        0,
        "{left} of {socket_count} unreported under {:?}",
        reactor()
    );
}

/// A ready listener whose watch waits in the mailbox behind more idle
/// watches than the SQ holds must still be reported: the owner may not
/// sleep while mailbox work is unsubmitted.
#[cfg(target_os = "linux")]
#[test]
fn a_ready_listener_behind_a_full_sq_of_idle_watches_is_reported() {
    if reactor().unwrap() != Reactor::IoUring {
        return;
    }
    let ring = Uring::open().unwrap();
    let listen = || {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        listener
    };
    let idle: Vec<_> = (0..=Uring::ENTRIES as u64).map(|_| listen()).collect();
    for (tag, listener) in (1..).zip(&idle) {
        ring.add(tag, Arc::new(listener.try_clone().unwrap().into()))
            .unwrap();
    }
    let ready = listen();
    let _client = std::net::TcpStream::connect(ready.local_addr().unwrap()).unwrap();
    let ready_tag = idle.len() as u64 + 1;
    ring.add(ready_tag, Arc::new(ready.try_clone().unwrap().into()))
        .unwrap();
    // The completion ring's watch and the idle ones fill the SQ first.
    assert!(ring.pending_submissions() > Uring::ENTRIES as usize + 1);

    let bound = std::time::Duration::from_secs(5);
    let start = std::time::Instant::now();
    let mut out = vec![crate::ready::Event::EMPTY; 2 * ReactorPlan::DEFAULT.poll_batch as usize];
    let mut reported = false;
    while !reported && start.elapsed() < bound {
        let left = bound.saturating_sub(start.elapsed()).as_nanos() as u64;
        let n = ring.wait(&mut out, Some(left)).unwrap();
        reported = out[..n]
            .iter()
            .any(|event| event.token() == ready_tag && event.ready().is_readable());
    }
    assert!(reported, "ready listener unreported after {bound:?}");
}

/// A registered loopback client whose writes back up after a few
/// 16 KiB buffers, and its peer.
pub(super) fn small_pair() -> (Sockets, u64, std::net::TcpStream) {
    use std::net::{TcpListener, TcpStream};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let peer =
        crate::loopback::accept_from_address(&listener, client.local_addr().unwrap()).unwrap();
    for (socket, option) in [(&client, libc::SO_SNDBUF), (&peer, libc::SO_RCVBUF)] {
        let size = 16384i32;
        // SAFETY: a live socket; an initialized option value.
        unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                (&raw const size).cast(),
                4,
            )
        };
    }
    client.set_nonblocking(true).unwrap();
    let mut sockets = Sockets::default();
    let key = sockets.insert(OwnedFd::from(client)).unwrap();
    (sockets, key, peer)
}

/// `auto` treats every loopback form as loopback, including an IPv4
/// loopback peer of an IPv6 socket, and nothing else.
#[cfg(target_os = "linux")]
#[test]
fn auto_send_zc_skips_loopback_peers_only() {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    assert!(is_loopback(&SocketAddr::from((
        Ipv4Addr::new(127, 3, 2, 1),
        9
    ))));
    assert!(is_loopback(&SocketAddr::from((Ipv6Addr::LOCALHOST, 9))));
    assert!(is_loopback(&SocketAddr::from((
        Ipv4Addr::new(127, 0, 0, 1).to_ipv6_mapped(),
        9
    ))));
    assert!(!is_loopback(&SocketAddr::from((
        Ipv4Addr::new(10, 0, 0, 1),
        9
    ))));
    assert!(!is_loopback(&SocketAddr::from((
        Ipv4Addr::new(10, 0, 0, 1).to_ipv6_mapped(),
        9
    ))));
}

/// A send that starts after an abandoned one takes back its reset: the
/// close then delivers every queued byte and a FIN, under both reactors.
#[test]
fn a_send_after_an_abandoned_one_closes_without_a_reset() {
    use std::io::Read;
    let (mut sockets, key, mut peer) = small_pair();
    sockets.abandon_send(key);
    sockets.resume_send(key);
    let bytes = vec![b'c'; 1 << 16];
    let mut queued = 0;
    while queued < bytes.len() {
        // SAFETY: a live socket and an in-bounds buffer.
        let n = unsafe {
            libc::send(
                sockets.fd(key),
                bytes[queued..].as_ptr().cast(),
                bytes.len() - queued,
                libc::MSG_NOSIGNAL,
            )
        };
        if n <= 0 {
            break;
        }
        queued += n as usize;
    }
    assert!(sockets.release(key));
    let mut received = Vec::new();
    peer.read_to_end(&mut received)
        .unwrap_or_else(|e| panic!("{e} after {} of {queued} bytes", received.len()));
    assert_eq!(received.len(), queued);
}

/// Releasing a listener frees its address on return, as closing it
/// does, including when another thread registered it.
#[test]
fn a_released_listener_can_be_bound_again_at_once() {
    for _ in 0..50 {
        let mut sockets = Sockets::default();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let key = sockets.insert(listener.into()).unwrap();
        sockets.mark_own_listener(key);
        let mut sockets = std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    sockets.arm(key, false, 1).unwrap();
                    sockets
                })
                .join()
                .unwrap()
        });
        assert!(sockets.release(key));
        std::net::TcpListener::bind(address)
            .unwrap_or_else(|e| panic!("{address} under {:?}: {e}", reactor()));
    }
}

/// Feature bits returned by a direct io_uring setup probe.
#[cfg(target_os = "linux")]
fn io_uring_features() -> Option<u32> {
    // struct io_uring_params: 120 bytes, `features` at byte 20.
    let mut params = [0u32; 30];
    // SAFETY: io_uring_setup writes only into the 120-byte params.
    let fd = unsafe { libc::syscall(libc::SYS_io_uring_setup, 1u32, params.as_mut_ptr()) };
    if fd < 0 {
        return None;
    }
    // SAFETY: the ring descriptor was just created and is owned here.
    drop(unsafe { OwnedFd::from_raw_fd(fd as i32) });
    Some(params[5])
}

/// Whether a ring with the features the reactor needs (NODROP, EXT_ARG)
/// can be set up here, asked of the kernel directly.
#[cfg(target_os = "linux")]
fn kernel_offers_io_uring() -> bool {
    const FEAT_NODROP: u32 = 1 << 1;
    const FEAT_EXT_ARG: u32 = 1 << 8;
    let wanted = FEAT_NODROP | FEAT_EXT_ARG;
    io_uring_features().is_some_and(|features| features & wanted == wanted)
}

#[cfg(target_os = "linux")]
#[path = "choice_tests.rs"]
mod choice_tests;
#[cfg(target_os = "linux")]
#[path = "iowait_tests.rs"]
mod iowait_tests;
#[path = "shared_tests.rs"]
mod shared_tests;
#[path = "udp_tests.rs"]
mod udp_tests;
#[cfg(target_os = "linux")]
#[path = "zero_copy_tests.rs"]
pub(super) mod zero_copy_tests;

#[path = "readiness_batch_tests.rs"]
mod readiness_batch_tests;

#[cfg(target_os = "linux")]
#[test]
fn reactor_plan_single_source_and_memlock_fallback() {
    let config = ReactorPlan {
        iowq_bounded: 1,
        readiness: Some(Fallback::Memlock),
        ..ReactorPlan::for_batch(64)
    };
    assert_eq!(choose(config), Ok(Choice::Readiness(Fallback::Memlock)));

    let config = super::plan::NetworkSettings::read(
        b"host_v1.Network(net: Some(NetSettings(completions: Some(7))))",
    )
    .unwrap()
    .bind(ReactorPlan {
        readiness: None,
        ..config
    })
    .unwrap();
    let ring = match Uring::open_with(config) {
        Ok(ring) => ring,
        Err(error) if !kernel_offers_io_uring() => {
            eprintln!("io_uring unavailable: {error}");
            return;
        }
        Err(error) => panic!("host offers io_uring but refused the derived ring: {error}"),
    };
    assert_eq!(ring.ring.cq_entries(), 128);
    assert_eq!(ring.completion.ring.cq_entries(), 64);
    assert_eq!(ring.plan.poll_batch, 64);
    let poller = Poller::from_uring(ring);
    let mut events = vec![crate::ready::Event::EMPTY; 2 * config.poll_batch as usize];
    let mut peers = Vec::new();
    for index in 0..96 {
        let (socket, peer) = UnixStream::pair().unwrap();
        let fd = Arc::new(OwnedFd::from(socket));
        let tag = shared_tag(0x10_000, index, 1);
        poller.add(&fd, tag, true).unwrap();
        peers.push((fd, peer));
    }
    let count = poller.wait_slot(&mut events, Some(10_000_000)).unwrap();
    assert!(
        (1..=7).contains(&count),
        "readiness batch returned {count} with a seven-completion turn budget"
    );
    assert!(
        events[..count]
            .iter()
            .all(|event| event.token() >> SHARED_UNIT_SHIFT == 0x10_000)
    );
}

#[path = "timer_tests.rs"]
mod timer_tests;

#[cfg(target_os = "linux")]
#[path = "unit_tag_tests.rs"]
mod unit_tag_tests;

#[test]
fn write_half_shutdown_does_not_close_read_owner() {
    use std::{io::Read, os::unix::net::UnixStream};
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let mut sockets = Sockets::default();
    let key = sockets.insert(socket.into()).unwrap();
    let (r, w) = sockets.split(key);
    sockets.release(w);
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    assert_eq!(sockets.len(), 1);
    sockets.release(r);
    assert!(sockets.is_empty());
}
