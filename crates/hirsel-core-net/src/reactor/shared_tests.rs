use super::*;
use std::{
    collections::HashMap,
    io::Write,
    net::{TcpListener, TcpStream},
};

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

fn join(sockets: &mut Sockets, set: u32, socket: TcpStream, name: u64) -> u64 {
    let key = sockets.insert(socket.into()).unwrap();
    let (read, _write) = sockets.split(key);
    sockets.shared_add(set, read, name).unwrap();
    read
}

/// Take until `done`, polling whenever nothing is available, and return each
/// socket's bytes in the order they were taken.
fn take_until(
    sockets: &mut Sockets,
    set: u32,
    room: usize,
    mut done: impl FnMut(&[SharedTaken]) -> bool,
) -> Vec<SharedTaken> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut taken = Vec::new();
    let mut buffer = vec![0; room];
    while !done(&taken) {
        assert!(std::time::Instant::now() < deadline, "took {taken:?}");
        match sockets.shared_take(set, &mut buffer) {
            SharedTaken::Empty => {}
            piece => taken.push(piece),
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

#[cfg(target_os = "linux")]
fn small_ring(buffers: u16, bytes: u32) -> Option<Sockets> {
    if reactor().unwrap() != Reactor::IoUring {
        return None;
    }
    let ring = Uring::open_with(ReactorPlan {
        recv_buffers: buffers,
        recv_buffer_bytes: bytes,
        ..ReactorPlan::DEFAULT
    })
    .unwrap();
    let mut sockets = Sockets::default();
    sockets.poller = Some(Poller::from_uring(ring));
    Some(sockets)
}

/// Bytes past the buffer ring stay in their sockets: once the ring is empty
/// the receives end, and as buffers come back every byte is taken once and
/// in order. An idle socket holds no buffer and a taken one is back in the
/// ring.
#[cfg(target_os = "linux")]
#[test]
fn an_exhausted_buffer_ring_loses_and_reorders_nothing() {
    let Some(mut sockets) = small_ring(4, 256) else {
        return;
    };
    let set = sockets.shared_open();
    let (first, mut first_peer) = pair();
    let (second, mut second_peer) = pair();
    join(&mut sockets, set, first, 7);
    join(&mut sockets, set, second, 9);
    for _ in 0..20 {
        turn(&mut sockets);
    }
    assert_eq!(
        sockets.shared_buffers_out(),
        0,
        "an idle socket holds a buffer"
    );

    let sent = HashMap::from([(7, pattern(6000, 1)), (9, pattern(3000, 2))]);
    first_peer.write_all(&sent[&7]).unwrap();
    second_peer.write_all(&sent[&9]).unwrap();
    for _ in 0..50 {
        turn(&mut sockets);
    }
    assert_eq!(sockets.shared_buffers_out(), 4, "the ring is not exhausted");

    drop((first_peer, second_peer));
    let ended = |taken: &[SharedTaken]| {
        let ends = taken
            .iter()
            .filter(|piece| matches!(piece, SharedTaken::Ended { .. }));
        ends.count() == 2
    };
    // Room for 100 bytes takes each 256-byte buffer in three pieces.
    let mut received = HashMap::from([(7, Vec::new()), (9, Vec::new())]);
    let mut buffer = [0; 100];
    let mut pieces = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ended(&pieces) {
        assert!(std::time::Instant::now() < deadline, "took {pieces:?}");
        let piece = sockets.shared_take(set, &mut buffer);
        match piece {
            SharedTaken::Empty => {}
            SharedTaken::Bytes { key, len } => {
                received.get_mut(&key).unwrap().extend(&buffer[..len]);
                pieces.push(piece);
            }
            piece => pieces.push(piece),
        }
        turn(&mut sockets);
    }
    assert!(received == sent, "bytes were lost, repeated or reordered");
    assert_eq!(sockets.shared_buffers_out(), 0, "a taken buffer stayed out");
}

/// A socket that always has bytes does not keep a quiet one from being read:
/// with room for 256 bytes and both sockets readable, the quiet socket's
/// byte is the second piece on a readiness poller.
#[test]
fn a_busy_socket_does_not_starve_a_quiet_one_of_takes() {
    let mut sockets = Sockets::default();
    sockets.poller = Some(Poller::new_readiness().unwrap());
    let set = sockets.shared_open();
    let (busy, mut busy_peer) = pair();
    let (quiet, mut quiet_peer) = pair();
    join(&mut sockets, set, busy, 1);
    join(&mut sockets, set, quiet, 2);
    busy_peer.write_all(&pattern(8192, 3)).unwrap();
    quiet_peer.write_all(b"q").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    turn(&mut sockets);
    let taken = take_until(&mut sockets, set, 256, |taken| taken.len() == 2);
    assert_eq!(
        taken,
        [
            SharedTaken::Bytes { key: 1, len: 256 },
            SharedTaken::Bytes { key: 2, len: 1 }
        ]
    );
}

/// The same on io_uring, where the busy socket's bytes fill the buffer ring
/// before the quiet socket sends: each buffer given back goes to the receive
/// that has waited longest, so the quiet byte comes within the four buffers
/// the busy socket already held plus one more of its own (taken as 256-byte
/// pieces), not after its remaining 60 KiB.
#[cfg(target_os = "linux")]
#[test]
fn a_busy_socket_does_not_starve_a_quiet_one_of_buffers() {
    let Some(mut sockets) = small_ring(4, 256) else {
        return;
    };
    let set = sockets.shared_open();
    let (busy, mut busy_peer) = pair();
    let (quiet, mut quiet_peer) = pair();
    join(&mut sockets, set, busy, 1);
    join(&mut sockets, set, quiet, 2);
    busy_peer.write_all(&pattern(61440, 3)).unwrap();
    for _ in 0..50 {
        turn(&mut sockets);
    }
    assert_eq!(sockets.shared_buffers_out(), 4);
    quiet_peer.write_all(b"q").unwrap();
    for _ in 0..50 {
        turn(&mut sockets);
    }
    let quiet_taken =
        |taken: &[SharedTaken]| taken.contains(&SharedTaken::Bytes { key: 2, len: 1 });
    let taken = take_until(&mut sockets, set, 256, quiet_taken);
    assert!(taken.len() <= 6, "the quiet byte came after {taken:?}");
}

/// Removing a socket with untaken arrivals gives their buffers back, and the
/// socket's later bytes are not taken under its name.
#[cfg(target_os = "linux")]
#[test]
fn a_removed_socket_returns_its_buffers() {
    let Some(mut sockets) = small_ring(4, 256) else {
        return;
    };
    let set = sockets.shared_open();
    let (gone, mut gone_peer) = pair();
    let (kept, mut kept_peer) = pair();
    let gone = join(&mut sockets, set, gone, 1);
    join(&mut sockets, set, kept, 2);
    gone_peer.write_all(&pattern(2048, 5)).unwrap();
    for _ in 0..50 {
        turn(&mut sockets);
    }
    assert_eq!(sockets.shared_buffers_out(), 4);
    sockets.shared_remove(gone);
    kept_peer.write_all(b"kept").unwrap();
    let taken = take_until(&mut sockets, set, 256, |taken| !taken.is_empty());
    assert_eq!(taken, [SharedTaken::Bytes { key: 2, len: 4 }]);
    for _ in 0..50 {
        turn(&mut sockets);
    }
    assert_eq!(sockets.shared_buffers_out(), 0);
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
fn a_lent_half_reports_its_progress_and_one_wake(mut sockets: Sockets) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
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
    for _ in 0..5 {
        turn(&mut sockets);
    }
    assert_eq!(sockets.shared_writable(set), None, "a full socket woke");

    while received.len() < cursor {
        assert!(std::time::Instant::now() < deadline);
        drain(&mut peer, &mut received);
        turn(&mut sockets);
    }
    for _ in 0..5 {
        turn(&mut sockets);
    }
    assert_eq!(sockets.shared_writable(set), Some(5));
    assert_eq!(sockets.shared_writable(set), None, "one block, two wakes");
    assert!(
        received == sent[..cursor],
        "the prefix is not what was sent"
    );

    // The socket has room and its edge is spent: only asking it finds that.
    sockets.shared_arm(write);
    assert_eq!(sockets.shared_writable(set), Some(5));

    while cursor < sent.len() {
        assert!(std::time::Instant::now() < deadline);
        match sockets.shared_send(write, &sent[cursor..], &[]) {
            SharedSent::Committed(n) => cursor += n,
            SharedSent::Blocked => {
                while sockets.shared_writable(set) != Some(5) {
                    assert!(std::time::Instant::now() < deadline);
                    drain(&mut peer, &mut received);
                    turn(&mut sockets);
                }
            }
            SharedSent::Failed(errno) => panic!("errno {errno}"),
        }
    }
    while received.len() < sent.len() {
        assert!(std::time::Instant::now() < deadline);
        drain(&mut peer, &mut received);
        turn(&mut sockets);
    }
    assert!(received == sent, "bytes were lost, repeated or reordered");

    for _ in 0..5 {
        turn(&mut sockets);
    }
    sockets.shared_arm(write);
    sockets.shared_unlend(write);
    sockets.release(read);
    assert_eq!(sockets.waiting, 0, "a returned half is still wanted");
    let (socket, _peer) = pair();
    let key = sockets.insert(socket.into()).unwrap();
    let (_read, next) = sockets.split(key);
    assert_eq!(next as u32, write as u32, "the slot was not reused");
    sockets.shared_lend(set, next, 6).unwrap();
    assert_eq!(sockets.shared_writable(set), None, "a stale wake named it");
    assert_eq!(
        sockets.shared_send(next, b"x", &[]),
        SharedSent::Committed(1)
    );
}

#[test]
fn a_lent_half_reports_its_progress_and_one_wake_on_each_backend() {
    a_lent_half_reports_its_progress_and_one_wake(Sockets::default());
    let mut sockets = Sockets::default();
    sockets.poller = Some(Poller::new_readiness().unwrap());
    a_lent_half_reports_its_progress_and_one_wake(sockets);
}

/// When a peer sends fewer bytes than the receive buffer and immediately shuts
/// down its write half, the readable and read-closed edges coalesce. A bounded
/// member's short read must stay queued until `recv` observes EOF instead of
/// waiting forever for an edge that already fired.
fn bounded_short_read_before_eof_delivers_end(mut sockets: Sockets) {
    use std::net::Shutdown;

    let set = sockets.shared_open();
    let payload = b"incomplete-frame-prefix";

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
        turn(&mut sockets);
        if start_paused {
            sockets.shared_pause(read, false);
        }

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut received = Vec::new();
        let mut ended = false;
        let mut buffer = [0; 8192];
        while !ended {
            assert!(
                std::time::Instant::now() < deadline,
                "EOF stalled after short read (paused={start_paused}, got={received:?})"
            );
            match sockets.shared_take_with_credit(set, &mut buffer, |_| 8192) {
                SharedTaken::Empty => turn(&mut sockets),
                SharedTaken::Bytes { key: taken, len } => {
                    assert_eq!(taken, name);
                    received.extend_from_slice(&buffer[..len]);
                }
                SharedTaken::Ended { key: taken } => {
                    assert_eq!(taken, name);
                    ended = true;
                }
                other => panic!("unexpected take: {other:?}"),
            }
        }
        assert_eq!(received, payload);
        sockets.shared_remove(read);
    }
}

#[test]
fn bounded_short_read_before_eof_delivers_end_on_each_backend() {
    bounded_short_read_before_eof_delivers_end(Sockets::default());
    let mut sockets = Sockets::default();
    sockets.poller = Some(Poller::new_readiness().unwrap());
    bounded_short_read_before_eof_delivers_end(sockets);
}
