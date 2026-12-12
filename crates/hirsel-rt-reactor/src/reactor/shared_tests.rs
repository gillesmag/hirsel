//! Shared receive and lent send, one body per backend (as tokio and monoio
//! run their driver suites). Each body runs on a readiness poller and on an
//! io_uring ring opened from the same plan, and the oracle is that the two
//! traces are equal: each socket's bytes, how and in what order it closed,
//! and the wakes and sends the body observed. Buffer-ring counts and fairness
//! bounds are the backend's own and are asserted inside the body.
use super::*;
use std::{
    collections::BTreeMap,
    io::Write,
    net::{TcpListener, TcpStream},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Backend {
    Readiness,
    #[cfg(target_os = "linux")]
    Ring,
}

/// What a body observed through the registry.
#[derive(Debug, Default, Eq, PartialEq)]
struct Trace {
    streams: BTreeMap<u64, Stream>,
    /// Socket names in the order they ended or failed.
    closed: Vec<u64>,
    seen: Vec<Seen>,
}

#[derive(Debug, Default, Eq, PartialEq)]
struct Stream {
    bytes: Vec<u8>,
    /// The `Ended` or `Failed` take that closed it.
    end: Option<SharedTaken>,
}

#[derive(Debug, Eq, PartialEq)]
enum Seen {
    Writable(Option<u64>),
    Sent(SharedSent),
    Taken(Vec<SharedTaken>),
}

impl Trace {
    /// Record one take; nothing may follow a socket's end.
    fn take(&mut self, piece: SharedTaken, buffer: &[u8]) {
        let key = match piece {
            SharedTaken::Empty => return,
            SharedTaken::Bytes { key, len } => {
                let stream = self.streams.entry(key).or_default();
                assert_eq!(stream.end, None, "bytes after {key} closed");
                stream.bytes.extend(&buffer[..len]);
                return;
            }
            SharedTaken::Ended { key } | SharedTaken::Failed { key, .. } => key,
            SharedTaken::Readable { .. } => panic!("a plain socket was named readable"),
        };
        let stream = self.streams.entry(key).or_default();
        assert_eq!(stream.end, None, "{key} closed twice");
        stream.end = Some(piece);
        self.closed.push(key);
    }

    fn bytes(&self, key: u64) -> &[u8] {
        self.streams.get(&key).map_or(&[], |s| &s.bytes)
    }
}

/// Run `body` on each backend `plan` offers here and require equal traces.
fn on_each_backend(plan: ReactorPlan, body: fn(&mut Sockets, Backend) -> Trace) {
    let readiness = Poller::new_readiness_with(ReactorPlan {
        readiness: Some(Fallback::Planned),
        ..plan
    })
    .unwrap();
    let mut legs = vec![(Backend::Readiness, readiness)];
    #[cfg(target_os = "linux")]
    match Uring::open_with(plan) {
        Ok(ring) => legs.push((Backend::Ring, Poller::from_uring(ring))),
        Err(error) if !super::kernel_offers_io_uring() => {
            assert!(
                std::env::var_os("HIRSEL_TEST_REQUIRE_FILE_RING").is_none(),
                "the io_uring leg needs a ring here: {error}"
            );
            eprintln!("io_uring leg skipped, the kernel offers no ring: {error}");
        }
        Err(error) => panic!("host offers io_uring but refused the ring: {error}"),
    }
    let traces: Vec<_> = legs
        .into_iter()
        .map(|(backend, poller)| {
            let mut sockets = Sockets::default();
            sockets.poller = Some(poller);
            (backend, body(&mut sockets, backend))
        })
        .collect();
    let (first, expected) = &traces[0];
    for (backend, trace) in &traces[1..] {
        assert!(
            trace == expected,
            "{backend:?} diverged from {first:?}:\n{trace:#?}\n{expected:#?}"
        );
    }
}

/// A ring with `buffers` provided receive buffers of `bytes` each.
fn small_ring(buffers: u16, bytes: u32) -> ReactorPlan {
    ReactorPlan {
        recv_buffers: buffers,
        recv_buffer_bytes: bytes,
        ..ReactorPlan::DEFAULT
    }
}

/// The provided buffers a backend holds out when its ring has `ring` out: a
/// readiness poller has none.
fn buffers_out(backend: Backend, ring: usize) -> usize {
    match backend {
        Backend::Readiness => 0,
        #[cfg(target_os = "linux")]
        Backend::Ring => ring,
    }
}

/// Ask the set for a writable half and record the answer.
fn writable(sockets: &mut Sockets, set: u32, trace: &mut Trace) -> Option<u64> {
    let seen = sockets.shared_writable(set);
    trace.seen.push(Seen::Writable(seen));
    seen
}

fn pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let socket =
        crate::loopback::accept_from_address(&listener, peer.local_addr().unwrap()).unwrap();
    socket.set_nonblocking(true).unwrap();
    (socket, peer)
}

/// One nonblocking turn of the registry's own poller.
fn turn(sockets: &mut Sockets) {
    let poller = sockets.poller().unwrap();
    if let Some(events) = poller.poll(Some(1_000_000)).unwrap() {
        sockets.dispatch_polled(events, |_| {});
    }
}

fn turns(sockets: &mut Sockets, n: usize) {
    for _ in 0..n {
        turn(sockets);
    }
}

fn join(sockets: &mut Sockets, set: u32, socket: TcpStream, name: u64) -> u64 {
    let key = sockets.insert(socket.into()).unwrap();
    let (read, _write) = sockets.split(key);
    sockets.shared_add(set, read, name).unwrap();
    read
}

/// Take with `room` bytes until `done`, polling whenever nothing is
/// available, recording into `trace`; return the pieces in the order taken.
fn take_until(
    sockets: &mut Sockets,
    set: u32,
    room: usize,
    trace: &mut Trace,
    mut done: impl FnMut(&Trace, &[SharedTaken]) -> bool,
) -> Vec<SharedTaken> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut taken = Vec::new();
    let mut buffer = vec![0; room];
    while !done(trace, &taken) {
        assert!(std::time::Instant::now() < deadline, "took {taken:?}");
        match sockets.shared_take(set, &mut buffer) {
            SharedTaken::Empty => {}
            piece => {
                trace.take(piece, &buffer);
                taken.push(piece);
            }
        }
        turn(sockets);
    }
    taken
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31) ^ seed)
        .collect()
}

fn shared_ready_visits_only_active_sets(sockets: &mut Sockets, _: Backend) -> Trace {
    let ready = crate::SharedReadyQueue::default();
    let mut sets = Vec::new();
    let mut work = Vec::new();
    let mut bytes = [0; 8];
    for ordinal in 0..1025 {
        let set = sockets.shared_open_with_ready(ready.register(ordinal));
        let (socket, peer) = pair();
        let reader = join(sockets, set, socket, ordinal);
        assert_eq!(sockets.shared_take(set, &mut bytes), SharedTaken::Empty);
        sets.push((set, reader, peer));
    }
    turn(sockets);
    ready.drain(&mut work);
    work.clear(); // Discard the readiness backend's registration probes.
    ready.drain(&mut work);
    assert!(work.is_empty());

    let mut trace = Trace::default();
    let mut collect =
        |sockets: &mut Sockets, sets: &mut [(u32, u64, TcpStream)], expected: &[u64]| {
            for &ordinal in expected {
                sets[ordinal as usize]
                    .2
                    .write_all(&[ordinal as u8])
                    .unwrap();
            }
            let mut visited = Vec::new();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while visited.len() < expected.len() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "only notified {visited:?}"
                );
                turn(sockets);
                ready.drain(&mut work);
                for ordinal in work.drain(..) {
                    assert!(
                        expected.contains(&ordinal),
                        "visited idle ordinal {ordinal}"
                    );
                    let set = sets[ordinal as usize].0;
                    assert!(sockets.shared_pending(set));
                    let taken = sockets.shared_take(set, &mut bytes);
                    assert_eq!(
                        taken,
                        SharedTaken::Bytes {
                            key: ordinal,
                            len: 1
                        }
                    );
                    assert_eq!(bytes[0], ordinal as u8);
                    trace.take(taken, &bytes);
                    assert_eq!(sockets.shared_take(set, &mut bytes), SharedTaken::Empty);
                    visited.push(ordinal);
                }
            }
            visited.sort_unstable();
            assert_eq!(visited, expected);
        };
    collect(sockets, &mut sets, &[1024]);
    collect(sockets, &mut sets, &[0, 1024]);

    let (set, reader, peer) = &mut sets[1024];
    assert_eq!(
        detach_reader_blocking(sockets, *reader),
        (SharedDetached::Live, Vec::new())
    );
    peer.write_all(b"detached").unwrap();
    turn(sockets);
    ready.drain(&mut work);
    assert!(work.is_empty());

    // Close with two queued ordinals. The survivor is still delivered once
    // and a late mark for the closed reactor slot cannot recreate its entry.
    let closed = ready.register(1025);
    let closing_set = sockets.shared_open_with_ready(closed.clone());
    closed.mark();
    let survivor = ready.register(1026);
    let surviving_set = sockets.shared_open_with_ready(survivor.clone());
    survivor.mark();
    sockets.shared_close(closing_set);
    closed.mark();
    survivor.mark();
    ready.drain(&mut work);
    assert_eq!(work, [1026]);
    sockets.shared_close(surviving_set);
    sockets.shared_close(*set);
    trace
}

#[test]
fn shared_ready_visits_only_active_sets_on_each_backend() {
    on_each_backend(ReactorPlan::DEFAULT, shared_ready_visits_only_active_sets);
}

/// Bytes past the buffer ring stay in their sockets: once the ring is empty
/// the receives end, and as buffers come back every byte is taken once and
/// in order. An idle socket holds no buffer and a taken one is back in the
/// ring.
fn an_exhausted_buffer_ring_loses_and_reorders_nothing(
    sockets: &mut Sockets,
    backend: Backend,
) -> Trace {
    let set = sockets.shared_open();
    let (first, mut first_peer) = pair();
    let (second, mut second_peer) = pair();
    join(sockets, set, first, 7);
    join(sockets, set, second, 9);
    turns(sockets, 20);
    assert_eq!(
        sockets.shared_buffers_out(),
        0,
        "an idle socket holds a buffer"
    );

    first_peer.write_all(&pattern(6000, 1)).unwrap();
    second_peer.write_all(&pattern(3000, 2)).unwrap();
    turns(sockets, 50);
    assert_eq!(
        sockets.shared_buffers_out(),
        buffers_out(backend, 4),
        "the ring is not exhausted"
    );

    drop((first_peer, second_peer));
    let mut trace = Trace::default();
    // Room for 100 bytes takes each 256-byte buffer in three pieces.
    take_until(sockets, set, 100, &mut trace, |trace, _| {
        trace.closed.len() == 2
    });
    assert!(
        trace.bytes(7) == pattern(6000, 1) && trace.bytes(9) == pattern(3000, 2),
        "bytes were lost, repeated or reordered"
    );
    assert_eq!(sockets.shared_buffers_out(), 0, "a taken buffer stayed out");
    // Both peers closed at once: which end is taken first is not a trace.
    trace.closed.sort_unstable();
    trace
}

#[test]
fn an_exhausted_buffer_ring_loses_and_reorders_nothing_on_each_backend() {
    on_each_backend(
        small_ring(4, 256),
        an_exhausted_buffer_ring_loses_and_reorders_nothing,
    );
}

/// A socket that always has bytes does not keep a quiet one from being read.
/// On a readiness poller the quiet socket's byte is the second piece. On
/// io_uring the busy socket's bytes fill the buffer ring before the quiet
/// socket sends: each buffer given back goes to the receive that has waited
/// longest, so the quiet byte comes within the four buffers the busy socket
/// already held plus one more of its own (taken as 256-byte pieces), not
/// after its remaining 60 KiB.
fn a_busy_socket_does_not_starve_a_quiet_one(sockets: &mut Sockets, backend: Backend) -> Trace {
    let set = sockets.shared_open();
    let (busy, mut busy_peer) = pair();
    let (quiet, mut quiet_peer) = pair();
    join(sockets, set, busy, 1);
    join(sockets, set, quiet, 2);
    busy_peer.write_all(&pattern(61440, 3)).unwrap();
    turns(sockets, 50);
    assert_eq!(sockets.shared_buffers_out(), buffers_out(backend, 4));
    quiet_peer.write_all(b"q").unwrap();
    turns(sockets, 50);

    let mut trace = Trace::default();
    let quiet_taken =
        |_: &Trace, taken: &[SharedTaken]| taken.contains(&SharedTaken::Bytes { key: 2, len: 1 });
    let taken = take_until(sockets, set, 256, &mut trace, quiet_taken);
    let bound = match backend {
        Backend::Readiness => 2,
        #[cfg(target_os = "linux")]
        Backend::Ring => 6,
    };
    assert!(taken.len() <= bound, "the quiet byte came after {taken:?}");

    drop(busy_peer);
    take_until(sockets, set, 256, &mut trace, |trace, _| {
        trace.closed == [1]
    });
    drop(quiet_peer);
    take_until(sockets, set, 256, &mut trace, |trace, _| {
        trace.closed.len() == 2
    });
    assert!(
        trace.bytes(1) == pattern(61440, 3),
        "busy bytes were lost or reordered"
    );
    assert_eq!(trace.bytes(2), b"q");
    trace
}

#[test]
fn a_busy_socket_does_not_starve_a_quiet_one_on_each_backend() {
    on_each_backend(
        small_ring(4, 256),
        a_busy_socket_does_not_starve_a_quiet_one,
    );
}

/// Removing a socket with untaken arrivals gives their buffers back, and the
/// socket's later bytes are not taken under its name.
fn a_removed_socket_returns_its_buffers(sockets: &mut Sockets, backend: Backend) -> Trace {
    let set = sockets.shared_open();
    let (gone, mut gone_peer) = pair();
    let (kept, mut kept_peer) = pair();
    let gone = join(sockets, set, gone, 1);
    join(sockets, set, kept, 2);
    gone_peer.write_all(&pattern(2048, 5)).unwrap();
    turns(sockets, 50);
    assert_eq!(sockets.shared_buffers_out(), buffers_out(backend, 4));
    sockets.shared_remove(gone);
    gone_peer.write_all(b"late").unwrap();
    kept_peer.write_all(b"kept").unwrap();
    let mut trace = Trace::default();
    let taken = take_until(sockets, set, 256, &mut trace, |_, taken| !taken.is_empty());
    turns(sockets, 50);
    assert_eq!(sockets.shared_buffers_out(), 0);
    let mut buffer = [0; 256];
    let late = sockets.shared_take(set, &mut buffer);
    trace.seen.push(Seen::Taken(vec![taken[0], late]));
    assert_eq!(
        trace.seen,
        [Seen::Taken(vec![
            SharedTaken::Bytes { key: 2, len: 4 },
            SharedTaken::Empty
        ])]
    );
    trace
}

#[test]
fn a_removed_socket_returns_its_buffers_on_each_backend() {
    on_each_backend(small_ring(4, 256), a_removed_socket_returns_its_buffers);
}

fn drain(peer: &mut TcpStream, into: &mut Vec<u8>) {
    use std::io::Read;
    let mut buffer = [0; 65536];
    loop {
        match peer.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => into.extend(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => panic!("the peer's read failed: {e}"),
        }
    }
}

/// A lent write half never waits. The socket takes a prefix of a pair and
/// then nothing; the blocked half is named once when its peer has read,
/// however many edges that made; room that was there before the interest is a
/// wake too; the peer receives exactly the committed prefixes, in order; and
/// a wake left queued by a returned half does not name the next socket in
/// its slot.
fn a_lent_half_reports_its_progress_and_one_wake(sockets: &mut Sockets, _: Backend) -> Trace {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut trace = Trace::default();
    let set = sockets.shared_open();
    let (socket, mut peer) = pair();
    peer.set_nonblocking(true).unwrap();
    let key = sockets.insert(socket.into()).unwrap();
    let (read, write) = sockets.split(key);
    sockets.shared_lend(set, write, 5).unwrap();
    let sent = pattern(32 << 20, 9);
    let mut received = Vec::new();

    let SharedSent::Committed(mut cursor) =
        sockets.shared_send(write, &sent[..1000], &sent[1000..])
    else {
        panic!("an empty socket took nothing");
    };
    assert!(
        1000 < cursor && cursor < sent.len(),
        "the pair's first write committed {cursor}"
    );
    loop {
        match sockets.shared_send(write, &sent[cursor..], &[]) {
            SharedSent::Committed(n) => cursor += n,
            SharedSent::Blocked => break,
            SharedSent::Failed(errno) => panic!("errno {errno}"),
        }
    }
    turns(sockets, 5);
    assert_eq!(
        writable(sockets, set, &mut trace),
        None,
        "a full socket woke"
    );

    while received.len() < cursor {
        assert!(std::time::Instant::now() < deadline);
        drain(&mut peer, &mut received);
        turn(sockets);
    }
    turns(sockets, 5);
    assert_eq!(writable(sockets, set, &mut trace), Some(5));
    assert_eq!(
        writable(sockets, set, &mut trace),
        None,
        "one block, two wakes"
    );
    assert!(
        received == sent[..cursor],
        "the prefix is not what was sent"
    );

    // The socket has room and its edge is spent: only asking it finds that.
    sockets.shared_arm(write);
    assert_eq!(writable(sockets, set, &mut trace), Some(5));

    while cursor < sent.len() {
        assert!(std::time::Instant::now() < deadline);
        match sockets.shared_send(write, &sent[cursor..], &[]) {
            SharedSent::Committed(n) => cursor += n,
            SharedSent::Blocked => {
                while sockets.shared_writable(set) != Some(5) {
                    assert!(std::time::Instant::now() < deadline);
                    drain(&mut peer, &mut received);
                    turn(sockets);
                }
            }
            SharedSent::Failed(errno) => panic!("errno {errno}"),
        }
    }
    while received.len() < sent.len() {
        assert!(std::time::Instant::now() < deadline);
        drain(&mut peer, &mut received);
        turn(sockets);
    }
    assert!(received == sent, "bytes were lost, repeated or reordered");

    turns(sockets, 5);
    sockets.shared_arm(write);
    sockets.shared_unlend(write);
    sockets.release(read);
    assert_eq!(sockets.waiting, 0, "a returned half is still wanted");
    let (socket, _peer) = pair();
    let key = sockets.insert(socket.into()).unwrap();
    let (_read, next) = sockets.split(key);
    assert_eq!(next as u32, write as u32, "the slot was not reused");
    sockets.shared_lend(set, next, 6).unwrap();
    assert_eq!(
        writable(sockets, set, &mut trace),
        None,
        "a stale wake named it"
    );
    let last = sockets.shared_send(next, b"x", &[]);
    trace.seen.push(Seen::Sent(last));
    assert_eq!(last, SharedSent::Committed(1));
    trace
}

#[test]
fn a_lent_half_reports_its_progress_and_one_wake_on_each_backend() {
    on_each_backend(
        ReactorPlan::DEFAULT,
        a_lent_half_reports_its_progress_and_one_wake,
    );
}

/// When a peer sends fewer bytes than the receive buffer and immediately shuts
/// down its write half, the readable and read-closed edges coalesce. A bounded
/// member's short read must stay queued until `recv` observes EOF instead of
/// waiting forever for an edge that already fired.
fn bounded_short_read_before_eof_delivers_end(sockets: &mut Sockets, _: Backend) -> Trace {
    use std::net::Shutdown;

    let set = sockets.shared_open();
    let payload = b"incomplete-frame-prefix";
    let mut trace = Trace::default();

    for start_paused in [false, true] {
        let name = if start_paused { 2 } else { 1 };
        let (socket, mut peer) = pair();
        let key = sockets.insert(socket.into()).unwrap();
        let (read, _write) = sockets.split(key);
        sockets.shared_add_bounded(set, read, name, false).unwrap();
        if start_paused {
            sockets.shared_pause(read, true);
        } else {
            // Drain the initial probe from shared_add_bounded so the next take
            // is driven purely by the coalesced POLLIN | POLLRDHUP edge.
            let mut probe = [0; 64];
            assert_eq!(sockets.shared_take(set, &mut probe), SharedTaken::Empty);
        }

        peer.write_all(payload).unwrap();
        peer.shutdown(Shutdown::Write).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        turn(sockets);
        if start_paused {
            sockets.shared_pause(read, false);
        }

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut buffer = [0; 8192];
        while trace.closed.last() != Some(&name) {
            assert!(
                std::time::Instant::now() < deadline,
                "EOF stalled after short read (paused={start_paused}, got={trace:?})"
            );
            match sockets.shared_take_with_credit(set, &mut buffer, |_| 8192) {
                SharedTaken::Empty => turn(sockets),
                piece => trace.take(piece, &buffer),
            }
        }
        assert_eq!(trace.bytes(name), payload);
        assert_eq!(
            trace.streams[&name].end,
            Some(SharedTaken::Ended { key: name })
        );
        sockets.shared_remove(read);
    }
    trace
}

#[test]
fn bounded_short_read_before_eof_delivers_end_on_each_backend() {
    on_each_backend(
        ReactorPlan::DEFAULT,
        bounded_short_read_before_eof_delivers_end,
    );
}

fn detach_reader_blocking(sockets: &mut Sockets, read_key: u64) -> (SharedDetached, Vec<u8>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    if !sockets.shared_detach_reader_begin(read_key) {
        while !sockets.shared_detach_reader_ready(read_key) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out awaiting shared_detach_reader cancellation"
            );
            turn(sockets);
        }
    }
    let mut residual = Vec::new();
    let (detached, _last_closed) = sockets.shared_detach_reader_finish(read_key, &mut residual);
    (detached, residual)
}

/// Detach and rejoin both TCP halves while another stream in the same
/// `SharedReceive` set stays active. On each backend, the bytes taken before
/// detachment, returned in `residual`, and read after rejoining must reproduce
/// the original stream exactly. The rejoined socket must also send a reply,
/// the sibling stream must arrive intact, and all provided buffers must return.
fn shared_detach_under_load_preserves_every_byte_and_rejoins(
    sockets: &mut Sockets,
    backend: Backend,
) -> Trace {
    use std::io::Read;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let set = sockets.shared_open();
    let (target_sock, mut target_peer) = pair();
    let (sibling_sock, mut sibling_peer) = pair();

    let target_whole = sockets.insert(target_sock.into()).unwrap();
    let (target_read, target_write) = sockets.split(target_whole);
    sockets.shared_add(set, target_read, 10).unwrap();
    sockets.shared_lend(set, target_write, 10).unwrap();

    let sibling_whole = sockets.insert(sibling_sock.into()).unwrap();
    let (sibling_read, _sibling_write) = sockets.split(sibling_whole);
    sockets.shared_add(set, sibling_read, 20).unwrap();

    let target_total = 128 * 1024;
    let sibling_total = 64 * 1024;
    let target_payload = pattern(target_total, 0x3a);
    let sibling_payload = pattern(sibling_total, 0x5c);

    // Phase 1 streams continuously while the reader takes misaligned 100-byte pieces
    // and detaches mid-stream; Phase 2 streams the tail after rejoin and verifies
    // the rejoined write half by reading back an echo token.
    let phase1_len = 64 * 1024;
    let allow_phase2 = Arc::new(AtomicBool::new(false));
    let allow_phase2_writer = allow_phase2.clone();
    let target_send_copy = target_payload.clone();
    let target_thread = std::thread::spawn(move || {
        for chunk in target_send_copy[..phase1_len].chunks(731) {
            target_peer.write_all(chunk).unwrap();
        }
        while !allow_phase2_writer.load(Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        for chunk in target_send_copy[phase1_len..].chunks(1021) {
            target_peer.write_all(chunk).unwrap();
        }
        target_peer.shutdown(std::net::Shutdown::Write).unwrap();
        let mut echo = [0u8; 4];
        target_peer.read_exact(&mut echo).unwrap();
        assert_eq!(&echo, b"PONG");
    });

    let sibling_send_copy = sibling_payload.clone();
    let sibling_thread = std::thread::spawn(move || {
        for chunk in sibling_send_copy.chunks(509) {
            sibling_peer.write_all(chunk).unwrap();
        }
        sibling_peer.shutdown(std::net::Shutdown::Write).unwrap();
    });

    let mut trace = Trace::default();
    // Deliberately use a 100-byte take room against 256-byte ring buffers so
    // partial-taken arrivals (`arrival.taken > 0`) are present when we detach.
    take_until(sockets, set, 100, &mut trace, |trace, _| {
        trace.bytes(10).len() >= 16 * 1024 && trace.bytes(20).len() >= 8 * 1024
    });
    // Pump several turns so io_uring refills provided buffers right before cancel.
    turns(sockets, 10);

    let (detached, residual) = detach_reader_blocking(sockets, target_read);
    assert_eq!(
        detached,
        SharedDetached::Live,
        "live streaming socket must detach as Live on {backend:?}"
    );
    if matches!(backend, Backend::Readiness) {
        assert!(
            residual.is_empty(),
            "readiness backend holds no userspace residual"
        );
    }
    assert!(
        sockets.shared_detach_writer(target_write),
        "writer must detach cleanly"
    );
    sockets.rejoin(target_whole);

    // Let peer finish phase 2 and send a reply on the rejoined socket.
    allow_phase2.store(true, Ordering::Release);
    let fd = sockets.fd(target_whole);
    let mut post_rejoin = Vec::new();
    let mut recv_buf = [0u8; 4096];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "rejoined read stalled at taken={} residual={} post={}",
            trace.bytes(10).len(),
            residual.len(),
            post_rejoin.len()
        );
        // SAFETY: `fd` is a live nonblocking TCP socket and `recv_buf` is writable.
        let n = unsafe { libc::recv(fd, recv_buf.as_mut_ptr().cast(), recv_buf.len(), 0) };
        if n > 0 {
            post_rejoin.extend_from_slice(&recv_buf[..n as usize]);
        } else if n == 0 {
            break;
        } else {
            let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
            assert!(
                matches!(err, libc::EAGAIN | libc::EINTR),
                "rejoined recv failed with errno {err}"
            );
            turn(sockets);
        }
    }
    // Verify the rejoined write half still sends cleanly.
    let mut sent_echo = 0;
    while sent_echo < 4 {
        // SAFETY: `fd` is live and `b"PONG"` is readable.
        let n = unsafe {
            libc::send(
                fd,
                b"PONG"[sent_echo..].as_ptr().cast(),
                4 - sent_echo,
                libc::MSG_NOSIGNAL,
            )
        };
        if n > 0 {
            sent_echo += n as usize;
        } else {
            turn(sockets);
        }
    }
    sockets.release(target_whole);

    let mut combined = Vec::with_capacity(target_total);
    combined.extend_from_slice(trace.bytes(10));
    combined.extend_from_slice(&residual);
    combined.extend_from_slice(&post_rejoin);
    assert_eq!(
        combined.len(),
        target_payload.len(),
        "byte count mismatch on {backend:?}: taken={} residual={} post={}",
        trace.bytes(10).len(),
        residual.len(),
        post_rejoin.len()
    );
    assert!(
        combined == target_payload,
        "taken + residual + post_rejoin diverged from all_bytes_sent on {backend:?}"
    );

    // Drain sibling member completely to prove detaching target disturbed nothing.
    take_until(sockets, set, 256, &mut trace, |trace, _| {
        trace.closed == [20]
    });
    assert!(
        trace.bytes(20) == sibling_payload,
        "sibling stream corrupted after detaching target on {backend:?}"
    );
    sockets.shared_remove(sibling_read);
    target_thread.join().unwrap();
    sibling_thread.join().unwrap();
    assert_eq!(
        sockets.shared_buffers_out(),
        0,
        "provided buffers leaked after detach on {backend:?}"
    );

    // Normalize trace to compare across epoll and io_uring (exact taken/residual
    // split point is backend-dependent; total reconstructed streams must match).
    let mut normalized = Trace::default();
    normalized.streams.insert(
        10,
        Stream {
            bytes: combined,
            end: Some(SharedTaken::Ended { key: 10 }),
        },
    );
    normalized.streams.insert(
        20,
        Stream {
            bytes: trace.bytes(20).to_vec(),
            end: Some(SharedTaken::Ended { key: 20 }),
        },
    );
    normalized.closed = vec![10, 20];
    normalized
}

#[test]
fn shared_detach_under_load_preserves_every_byte_and_rejoins_on_each_backend() {
    on_each_backend(
        small_ring(8, 256),
        shared_detach_under_load_preserves_every_byte_and_rejoins,
    );
}

/// Detaching a member that already reached EOF or error (`Member.done` or in-flight
/// EOF/error drained from `io_uring`) must NEVER return `SharedDetached::Live`, must
/// release the read half, and must preserve all untaken bytes received before EOF in
/// `residual`.
fn shared_detach_done_or_eof_returns_terminal_and_preserves_residual(
    sockets: &mut Sockets,
    backend: Backend,
) -> Trace {
    let set = sockets.shared_open();
    let mut trace = Trace::default();

    // Case 1: Member already reached `Member.done` via `shared_take` observing EOF.
    let (done_sock, mut done_peer) = pair();
    let done_read = join(sockets, set, done_sock, 1);
    done_peer.write_all(b"already-eof").unwrap();
    done_peer.shutdown(std::net::Shutdown::Write).unwrap();
    take_until(sockets, set, 64, &mut trace, |trace, _| trace.closed == [1]);
    assert_eq!(trace.bytes(1), b"already-eof");
    let (detached, residual) = detach_reader_blocking(sockets, done_read);
    assert_eq!(
        detached,
        SharedDetached::Ended,
        "Member.done EOF must return Ended, not Live"
    );
    assert!(residual.is_empty());

    // Case 2: Peer sent bytes and closed before any `shared_take`. On io_uring,
    // multishot recv absorbs both bytes and EOF into arrivals -> detach must append
    // all bytes into `residual` and return `Ended`. On readiness, bytes + FIN remain
    // in kernel SO_RCVBUF -> detach returns `Live` and reading the fd yields all bytes + EOF.
    let (queued_sock, mut queued_peer) = pair();
    let queued_read = join(sockets, set, queued_sock, 2);
    let payload = pattern(1500, 0x77);
    queued_peer.write_all(&payload).unwrap();
    queued_peer.shutdown(std::net::Shutdown::Write).unwrap();
    turns(sockets, 30);
    let (detached, mut got) = detach_reader_blocking(sockets, queued_read);
    match backend {
        #[cfg(target_os = "linux")]
        Backend::Ring => {
            assert_eq!(
                detached,
                SharedDetached::Ended,
                "io_uring member with queued EOF arrival must return Ended"
            );
            assert_eq!(
                got, payload,
                "untaken bytes before queued EOF must all land in residual"
            );
        }
        Backend::Readiness => {
            assert_eq!(detached, SharedDetached::Live);
            assert!(got.is_empty());
            let fd = sockets.fd(queued_read);
            let mut buf = [0u8; 2048];
            loop {
                // SAFETY: live nonblocking socket fd.
                let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
                if n > 0 {
                    got.extend_from_slice(&buf[..n as usize]);
                } else if n == 0 {
                    break;
                } else {
                    turn(sockets);
                }
            }
            sockets.release(queued_read);
            assert_eq!(got, payload);
        }
    }

    // Case 3: Member already failed with RST (`Member.done` with failure).
    let (rst_sock, rst_peer) = pair();
    let rst_read = join(sockets, set, rst_sock, 3);
    let linger = libc::linger {
        l_onoff: 1,
        l_linger: 0,
    };
    // SAFETY: valid peer socket fd with initialized `libc::linger`.
    unsafe {
        libc::setsockopt(
            rst_peer.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_LINGER,
            (&raw const linger).cast(),
            size_of::<libc::linger>() as libc::socklen_t,
        );
    }
    drop(rst_peer);
    take_until(sockets, set, 64, &mut trace, |trace, _| {
        trace.closed.contains(&3)
    });
    let (detached, residual) = detach_reader_blocking(sockets, rst_read);
    assert_ne!(
        detached,
        SharedDetached::Live,
        "Member.done after RST must never return Live"
    );
    assert!(residual.is_empty());
    assert_eq!(sockets.shared_buffers_out(), 0);

    let mut normalized = Trace::default();
    normalized.streams.insert(
        1,
        Stream {
            bytes: b"already-eof".to_vec(),
            end: Some(SharedTaken::Ended { key: 1 }),
        },
    );
    normalized.streams.insert(
        2,
        Stream {
            bytes: got,
            end: Some(SharedTaken::Ended { key: 2 }),
        },
    );
    normalized.closed = vec![1, 2];
    normalized
}

#[test]
fn shared_detach_done_or_eof_returns_terminal_and_preserves_residual_on_each_backend() {
    on_each_backend(
        small_ring(8, 256),
        shared_detach_done_or_eof_returns_terminal_and_preserves_residual,
    );
}
