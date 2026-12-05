//! Zero-copy transmit slots against a real kernel: a slot is reused or freed
//! only once the kernel can no longer read it, on whichever path a send
//! takes, zero-copy or (once the kernel refuses to pin) copied.
use super::*;

#[cfg(target_os = "linux")]
const SLOT: usize = 256 << 10;

/// A loopback TCP connection whose peer has stopped reading, with small
/// buffers, so a large send waits in the kernel. None unless this
/// process's poller sends zero-copy.
#[cfg(target_os = "linux")]
fn stuck_peer() -> Option<(Sockets, u64, Arc<Poller>, u64, std::net::TcpStream)> {
    let (mut sockets, key, peer) = small_pair();
    // These laws are about the slots, so their loopback peer sends
    // zero-copy as under `always`.
    sockets.record_mut(key).zero_copy = Some(true);
    let (poller, tag) = sockets.send_target(key).unwrap()?;
    Some((sockets, key, poller, tag, peer))
}

/// Pages a send or registration pins are charged to the user's memory-lock
/// limit, which every test of this process shares. Tests that pin run one at
/// a time, so a sibling's pins never decide which path theirs take.
#[cfg(target_os = "linux")]
pub(in crate::reactor) fn pinning() -> std::sync::MutexGuard<'static, ()> {
    static PINNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    PINNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// This process's soft `RLIMIT_MEMLOCK` at 0 until dropped: the kernel
/// refuses every pin (`-ENOMEM`) unless the process holds `CAP_IPC_LOCK`,
/// which bypasses the limit. Some kernels charge a ring's own memory to the
/// limit too, so only a process of its own lowers it ([`ISOLATED`]).
#[cfg(target_os = "linux")]
struct NoPins {
    saved: libc::rlimit,
    bites: bool,
}

#[cfg(target_os = "linux")]
impl NoPins {
    fn new() -> Self {
        let mut saved = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: a valid out-parameter; lowering a soft limit needs no privilege.
        unsafe {
            assert_eq!(libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut saved), 0);
            let lowered = libc::rlimit {
                rlim_cur: 0,
                rlim_max: saved.rlim_max,
            };
            assert_eq!(libc::setrlimit(libc::RLIMIT_MEMLOCK, &lowered), 0);
        }
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let effective = status
            .lines()
            .find_map(|line| line.strip_prefix("CapEff:"))
            .map(|caps| u64::from_str_radix(caps.trim(), 16).unwrap())
            .unwrap();
        // CAP_IPC_LOCK is capability 14.
        let bites = effective & (1 << 14) == 0;
        Self { saved, bites }
    }
}

#[cfg(target_os = "linux")]
impl Drop for NoPins {
    fn drop(&mut self) {
        // SAFETY: restores the limit read in `new`.
        unsafe { libc::setrlimit(libc::RLIMIT_MEMLOCK, &self.saved) };
    }
}

/// Reap completions until `done` holds, for at most five seconds.
fn reap_until(sockets: &mut Sockets, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "no completion");
        sockets.poll(Some(10_000_000), |_| {}).unwrap();
    }
}

/// A burst of sole-record completions far past the completion CQ: zero-copy
/// sends (a result and a notification each) and one-shot file operations,
/// entered without reaping so the kernel parks the excess on its overflow
/// list. Every operation submitted completes exactly once, and no turn
/// sleeps while the overflow holds completions. Again with no memory-lock
/// limit left: every zero-copy send is refused and sent again by copying,
/// and the peer still reads every byte once.
#[cfg(target_os = "linux")]
#[test]
fn a_completion_overflow_burst_loses_no_completion() {
    if std::env::var_os(ISOLATED).is_some() {
        overflow_burst(true);
        return;
    }
    let _pinning = pinning();
    overflow_burst(false);
    let name = module_path!().split_once("::").unwrap().1.to_owned()
        + "::a_completion_overflow_burst_loses_no_completion";
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--test-threads=1", "--nocapture"])
        .env(ISOLATED, "1")
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && report.contains("1 passed"),
        "the burst with no memory-lock limit left:\n{report}"
    );
}

/// Set in a test process of its own, which runs the one test that lowers
/// its memory-lock limit.
#[cfg(target_os = "linux")]
const ISOLATED: &str = "HIRSEL_TEST_NO_PINS";

#[cfg(target_os = "linux")]
fn overflow_burst(no_pins: bool) {
    use std::sync::atomic::{AtomicU32, Ordering};

    const SENDS: usize = 1024;
    const FILES: usize = 1024;
    let ring = Uring::open().unwrap();
    assert!(ring.zc, "the kernel runs SEND_ZC");
    // Lowered once the ring exists: only the sends' pins are refused.
    let no_pins = no_pins.then(NoPins::new);
    let poller = Poller::from_uring(ring);
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut peer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (socket, _) = listener.accept().unwrap();
    socket.set_nonblocking(true).unwrap();
    socket.set_nodelay(true).unwrap();
    let reading = std::thread::spawn(move || -> io::Result<(usize, usize)> {
        use std::io::Read;
        let mut got = vec![0; SENDS];
        let mut read = 0;
        while read < SENDS {
            match peer.read(&mut got[read..]) {
                Ok(0) => break,
                Ok(n) => read += n,
                Err(error) => return Err(error),
            }
        }
        let wrong = got[..read].iter().filter(|&&b| b != b'a').count();
        Ok((read, wrong))
    });
    let mut sockets = Sockets::default();
    sockets.poller = Some(poller.clone());
    let key = sockets.insert(socket.into()).unwrap();
    sockets.record_mut(key).zero_copy = Some(true);
    let (_, tag) = sockets.send_target(key).unwrap().unwrap();
    let Backend::Uring(ring) = &poller.backend else {
        unreachable!()
    };
    for _ in 0..SENDS {
        let mut slot = poller.tx_slot(1).unwrap();
        slot.bytes()[0] = b'a';
        slot.send(tag, 0..1).unwrap();
        assert!(matches!(slot.state(), TxState::Sending));
    }
    let calls: Vec<_> = (0..FILES).map(|_| AtomicU32::new(0)).collect();
    let files: Vec<_> = calls
        .iter()
        .map(|calls| {
            FileRequest::new(
                io_uring::opcode::Nop::new().build(),
                std::ptr::from_ref(calls).cast(),
                count,
            )
        })
        .collect();
    for file in &files {
        // SAFETY: NOP has one result and both request and counter are pinned.
        assert!(unsafe { poller.submit_file(file) });
    }
    for _ in 0..=(2 * SENDS + FILES) / Uring::ENTRIES as usize {
        ring.enter(Some(0));
    }
    let completion = &ring.completion.ring;
    assert!(completion.overflowed(), "the burst overflowed the CQ");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ring.busy_tx_slots() != 0 || calls.iter().any(|c| c.load(Ordering::Acquire) == 0) {
        assert!(
            std::time::Instant::now() < deadline,
            "a completion was lost"
        );
        // A turn that sleeps while completions wait in the overflow list
        // spends this whole second.
        sockets.poll(Some(1_000_000_000), |_| {}).unwrap();
    }
    assert!(calls.iter().all(|c| c.load(Ordering::Acquire) == 1));
    match &no_pins {
        None => assert_eq!(poller.tx_notifications().0, SENDS as u64),
        Some(no_pins) => assert_eq!(
            ring.tx().refused,
            if no_pins.bites { SENDS as u64 } else { 0 }
        ),
    }
    assert_eq!(completion.dropped(), 0);
    // SAFETY: the registry still owns the socket.
    assert_eq!(unsafe { libc::shutdown(sockets.fd(key), libc::SHUT_WR) }, 0);
    let (received, wrong) = reading.join().unwrap().unwrap();
    assert_eq!(received, SENDS);
    assert_eq!(
        wrong, 0,
        "{wrong} of {SENDS} bytes the peer read are not the sent bytes"
    );
}

unsafe fn count(context: *const (), _: i32) {
    // SAFETY: every counter stays pinned until all calls finish.
    let calls = unsafe { &*context.cast::<std::sync::atomic::AtomicU32>() };
    calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

/// A slot whose send waits, cancelled once part of it is in the kernel's
/// write queue: the kernel still reads that part from the slot.
#[cfg(target_os = "linux")]
fn cancelled_send(
    sockets: &mut Sockets,
    poller: &Arc<Poller>,
    tag: u64,
    peer: &std::net::TcpStream,
) -> TxSlot {
    let mut slot = poller.tx_slot(SLOT).unwrap();
    slot.bytes().fill(b'a');
    slot.send(tag, 0..SLOT).unwrap();
    // The send takes what the window allows and then waits. A zero-copy
    // send the kernel refuses to pin takes its bytes only once sent again
    // by copying.
    reap_until(sockets, || {
        let mut byte = 0u8;
        // SAFETY: a live socket; a one-byte buffer.
        let peeked = unsafe {
            libc::recv(
                peer.as_raw_fd(),
                (&raw mut byte).cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        peeked == 1
    });
    std::thread::sleep(std::time::Duration::from_millis(20));
    sockets.poll(Some(0), |_| {}).unwrap();
    assert_eq!(slot.state(), TxState::Sending);
    slot
}

/// Whether the kernel has released every slot of the poller's ring.
#[cfg(target_os = "linux")]
fn all_released(poller: &Poller) -> bool {
    let Backend::Uring(ring) = &poller.backend else {
        unreachable!()
    };
    ring.busy_tx_slots() == 0
}

#[cfg(target_os = "linux")]
fn sent(slot: &TxSlot) -> usize {
    match slot.state() {
        TxState::Sent(n) if n > 0 => n as usize,
        state => panic!("{state:?}"),
    }
}

/// Fill the slots the next sends would take.
#[cfg(target_os = "linux")]
fn refill(poller: &Arc<Poller>) -> Vec<TxSlot> {
    (0..4)
        .map(|_| {
            let mut slot = poller.tx_slot(SLOT).unwrap();
            slot.bytes().fill(b'b');
            slot
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn read_all_a(peer: &mut std::net::TcpStream, n: usize) {
    use std::io::Read;
    let mut got = vec![0; n];
    peer.read_exact(&mut got).unwrap();
    let wrong = got.iter().filter(|&&b| b != b'a').count();
    assert_eq!(
        wrong, 0,
        "{wrong} of {n} bytes the peer read are not the sent bytes"
    );
}

/// A send's answer does not end the kernel's reads of its slot: until
/// the notification, the queued part is still read from it. A claim
/// dropped after the answer must not hand the slot to the next send.
#[cfg(target_os = "linux")]
#[test]
fn an_answered_slot_is_not_reused_before_its_notification() {
    let _pinning = pinning();
    let Some((mut sockets, key, poller, tag, mut peer)) = stuck_peer() else {
        return;
    };
    let slot = cancelled_send(&mut sockets, &poller, tag, &peer);
    slot.cancel();
    reap_until(&mut sockets, || matches!(slot.state(), TxState::Sent(_)));
    let n = sent(&slot);
    drop(slot);
    let _next = refill(&poller);
    read_all_a(&mut peer, n);
    reap_until(&mut sockets, || all_released(&poller));
}

/// A claim dropped before its cancelled send answers: the answer comes
/// with more to follow, and the slot waits for that notification too.
#[cfg(target_os = "linux")]
#[test]
fn a_cancelled_send_keeps_its_slot_until_the_notification() {
    let _pinning = pinning();
    let Some((mut sockets, key, poller, tag, mut peer)) = stuck_peer() else {
        return;
    };
    let slot = cancelled_send(&mut sockets, &poller, tag, &peer);
    let (notified, _) = poller.tx_notifications();
    slot.cancel();
    drop(slot);
    // The answer, and not yet the notification, which waits for the peer.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(100);
    while std::time::Instant::now() < deadline {
        sockets.poll(Some(10_000_000), |_| {}).unwrap();
    }
    let Backend::Uring(ring) = &poller.backend else {
        unreachable!()
    };
    // A send the kernel refused to pin was sent again by copying, which
    // leaves no bytes for the kernel to read from the slot.
    let zero_copy = ring.tx().refused == 0;
    if zero_copy {
        assert_eq!(poller.tx_notifications().0, notified);
        assert_eq!(ring.busy_tx_slots(), 1);
    }
    let _next = refill(&poller);
    // Everything the cancelled send took: the window's worth, copied when
    // it arrived, then the write queue's, read from a zero-copy slot only now.
    use std::io::Read;
    peer.set_read_timeout(Some(std::time::Duration::from_millis(200)))
        .unwrap();
    let mut got = Vec::new();
    let mut buf = vec![0; 1 << 16];
    while let Ok(n @ 1..) = peer.read(&mut buf) {
        got.extend_from_slice(&buf[..n]);
    }
    assert!(!zero_copy || got.len() > 2 * 16384, "{}", got.len());
    let wrong = got.iter().filter(|&&b| b != b'a').count();
    assert_eq!(
        wrong,
        0,
        "{wrong} of {} bytes the peer read are not the sent bytes",
        got.len()
    );
    reap_until(&mut sockets, || all_released(&poller));
}

/// A ring closed while the kernel still reads a slot: those bytes must
/// never return to the allocator.
#[cfg(target_os = "linux")]
#[test]
fn a_ring_dropped_with_notifications_owed_keeps_their_bytes() {
    // Slots come from the heap, where a freed one is handed out again.
    // SAFETY: a process-wide malloc tuning, harmless to other tests.
    unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, 64 << 20) };
    let _pinning = pinning();
    let Some((mut sockets, key, poller, tag, mut peer)) = stuck_peer() else {
        return;
    };
    let slot = cancelled_send(&mut sockets, &poller, tag, &peer);
    slot.cancel();
    reap_until(&mut sockets, || matches!(slot.state(), TxState::Sent(_)));
    let n = sent(&slot);
    drop((slot, sockets, poller));
    let reused: Vec<Vec<u8>> = (0..8).map(|_| vec![b'b'; SLOT]).collect();
    read_all_a(&mut peer, n);
    drop(reused);
}

/// Slots stay kept while sends go on, and a ring that stopped sending
/// frees them: a blocking turn wakes for the trim, which comes a full
/// interval after the last slot taken, so idle memory returns to 0.
#[cfg(target_os = "linux")]
#[test]
fn a_ring_that_stopped_sending_frees_its_slots() {
    let _pinning = pinning();
    let Some((mut sockets, key, poller, tag, mut peer)) = stuck_peer() else {
        return;
    };
    let Backend::Uring(ring) = &poller.backend else {
        unreachable!()
    };
    let mut slot = poller.tx_slot(1024).unwrap();
    slot.bytes().fill(b'a');
    slot.send(tag, 0..1024).unwrap();
    drop(slot);
    // A zero-copy send's result and notification, or a refused one's, its
    // notification and its copy's result, arrive in any order the kernel
    // posts them. The slot is kept once the last is reaped.
    reap_until(&mut sockets, || all_released(&poller));
    read_all_a(&mut peer, 1024);
    assert!(ring.tx_kept());
    let start = std::time::Instant::now();
    let long = Some((3 * transmit::TRIM).as_nanos() as u64);
    while ring.tx_kept() && start.elapsed() < 3 * transmit::TRIM {
        sockets.poll(long, |_| {}).unwrap();
    }
    let took = start.elapsed();
    assert!(
        (transmit::TRIM / 2..2 * transmit::TRIM).contains(&took) && !ring.tx_kept(),
        "idle slots freed after {took:?}, kept: {}",
        ring.tx_kept()
    );
}

/// An abandoned send on a peer that stopped reading: its queued bytes
/// are dropped at the close, the peer sees a reset rather than every
/// committed byte, and the slot is released promptly.
#[cfg(target_os = "linux")]
#[test]
fn an_abandoned_send_leaves_no_queued_bytes_after_close() {
    use std::io::Read;
    let _pinning = pinning();
    let Some((mut sockets, key, poller, tag, mut peer)) = stuck_peer() else {
        return;
    };
    let slot = cancelled_send(&mut sockets, &poller, tag, &peer);
    slot.cancel();
    sockets.abandon_send(key);
    drop(slot);
    assert!(sockets.release(key));
    reap_until(&mut sockets, || all_released(&poller));
    let mut total = 0;
    let mut buf = vec![0; 1 << 16];
    let end = loop {
        match peer.read(&mut buf) {
            Ok(0) => break None,
            Ok(n) => total += n,
            Err(e) => break Some(e.kind()),
        }
    };
    assert_eq!(
        end,
        Some(io::ErrorKind::ConnectionReset),
        "after {total} bytes"
    );
}
