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
