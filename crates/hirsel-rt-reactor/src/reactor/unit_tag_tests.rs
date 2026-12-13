use super::*;
use std::{
    os::unix::net::UnixStream,
    sync::atomic::{AtomicI32, Ordering},
};

#[test]
fn wide_unit_tags_route_socket_and_file_completions() {
    const HIGH: u32 = 0x10001;
    let route = shared_tag(HIGH, 0, 1);
    assert_eq!(route, 0x0100_0100_0100_0000);
    assert!(route < (u64::from(RESERVED_UNIT) << SHARED_UNIT_SHIFT));

    let (socket, _peer) = UnixStream::pair().unwrap();
    let mut sockets = Sockets::default();
    sockets.poller = Some(Poller::new_readiness().unwrap());
    let key = sockets.insert(socket.into()).unwrap();
    assert_eq!(sockets.arm(key, false, 43).unwrap(), 1 << 24);
    let mut delivered = None;
    sockets.dispatch(
        route & ((1 << SHARED_UNIT_SHIFT) - 1),
        crate::ready::Ready::READABLE,
        |token| {
            delivered = Some(token);
        },
    );
    assert_eq!(delivered, Some(43));

    let ring = match Uring::open_with(ReactorPlan::DEFAULT) {
        Ok(ring) => ring,
        Err(error) if !super::kernel_offers_io_uring() => {
            eprintln!("io_uring unavailable: {error}");
            return;
        }
        Err(error) => panic!("host offers io_uring but refused the file ring: {error}"),
    };
    let poller = Poller::from_uring(ring);
    let first = AtomicI32::new(-1);
    let second = AtomicI32::new(-1);
    unsafe fn completed(context: *const (), result: i32) {
        // SAFETY: the fixture pins an AtomicI32 until the file result.
        unsafe { (*context.cast::<AtomicI32>()).store(result, Ordering::Release) };
    }
    let files = [&first, &second].map(|answer| {
        FileRequest::new(io_uring::opcode::Nop::new().build(), ptr(answer), completed)
    });
    for file in &files {
        // SAFETY: NOP emits exactly one CQE and each result has its own pin.
        assert!(unsafe { poller.submit_file(file) });
    }
    let mut events = [Event::EMPTY; 256];
    poller.wait_slot(&mut events, Some(10_000_000)).unwrap();
    assert_eq!(first.load(Ordering::Acquire), 0);
    assert_eq!(second.load(Ordering::Acquire), 0);
}

fn ptr(answer: &AtomicI32) -> *const () {
    std::ptr::from_ref(answer).cast()
}

#[test]
fn consecutive_file_events_wake_the_readiness_ring() {
    if !super::kernel_offers_io_uring() {
        return;
    }
    let poller = Poller::from_uring(Uring::open().unwrap());
    let Backend::Uring(owner) = &poller.backend else {
        unreachable!()
    };
    let mut events = [Event::EMPTY; 16];
    owner.enter(Some(0));
    let baseline_polls = ring_poll_count(owner);
    unsafe fn completed(ctx: *const (), result: i32) {
        assert_eq!(result, 0);
        // SAFETY: caller pins AtomicI32 until wait_slot completes the request.
        unsafe { (*ctx.cast::<AtomicI32>()).store(1, Ordering::Release) };
    }
    for index in 0..4 {
        let done = AtomicI32::new(0);
        let request = FileRequest::new(io_uring::opcode::Nop::new().build(), ptr(&done), completed);
        // SAFETY: wait_slot dispatches the NOP before the stack request goes away.
        assert!(unsafe { poller.submit_file(&request) });
        poller.wait_slot(&mut events, Some(100_000_000)).unwrap();
        assert_eq!(
            done.load(Ordering::Acquire),
            1,
            "file completion {index} did not complete directly on the readiness ring"
        );
    }
    assert_eq!(ring_poll_count(owner), baseline_polls);
}

fn ring_poll_count(ring: &Uring) -> usize {
    let info =
        std::fs::read_to_string(format!("/proc/self/fdinfo/{}", ring.ring.as_raw_fd())).unwrap();
    let (_, polls) = info.split_once("PollList:\n").unwrap();
    polls
        .lines()
        .take_while(|line| line.starts_with("  op="))
        .count()
}

#[test]
fn shared_uring_delivers_concurrent_file_net_and_wake_completions_without_eventfd() {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::{
        Barrier,
        atomic::{AtomicBool, AtomicU32},
    };

    if !super::kernel_offers_io_uring() {
        return;
    }

    let poller = Poller::from_uring(Uring::open().unwrap());
    let Backend::Uring(owner) = &poller.backend else {
        unreachable!()
    };
    owner.enter(Some(0));
    let baseline_polls = ring_poll_count(owner);

    let path = std::env::temp_dir().join(format!(
        "hirsel-uring-shared-wake-{}-{:?}.dat",
        std::process::id(),
        std::thread::current().id()
    ));
    struct Unlink(std::path::PathBuf);
    impl Drop for Unlink {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _unlink = Unlink(path.clone());
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(libc::O_DSYNC)
        .open(&path)
        .unwrap();
    let file_fd = file.as_raw_fd();

    const SOCK_TAG_A: u64 = (1u64 << SHARED_UNIT_SHIFT) | 10;
    const SOCK_TAG_B: u64 = (1u64 << SHARED_UNIT_SHIFT) | 11;
    const RECV_TAG: u64 = (1u64 << SHARED_UNIT_SHIFT) | 12;

    let (sock_a, mut peer_a) = UnixStream::pair().unwrap();
    let (sock_b, mut peer_b) = UnixStream::pair().unwrap();
    let (sock_r, mut peer_r) = UnixStream::pair().unwrap();
    for s in [&sock_a, &sock_b, &sock_r] {
        s.set_nonblocking(true).unwrap();
    }
    let fd_a = Arc::new(OwnedFd::from(sock_a));
    let fd_b = Arc::new(OwnedFd::from(sock_b));
    let fd_r = Arc::new(OwnedFd::from(sock_r));
    poller.add(&fd_a, SOCK_TAG_A, true).unwrap();
    poller.add(&fd_b, SOCK_TAG_B, true).unwrap();
    let arrivals = Arc::<uring::recv::Arrivals>::default();
    let recv_id = owner
        .receive_add(RECV_TAG, 99, 0, fd_r.clone(), arrivals.clone())
        .unwrap();
    owner.enter(Some(0));

    let mut drain_events = [Event::EMPTY; 64];
    let _ = poller.wait_slot(&mut drain_events, Some(0)).unwrap();
    let polls_before_file = ring_poll_count(owner);
    assert_eq!(
        polls_before_file,
        baseline_polls + 3,
        "expected baseline + 2 PollAdd watches + 1 RecvMulti poll before file ops"
    );

    let probe_res = AtomicI32::new(-1);
    let probe_calls = AtomicU32::new(0);
    struct FileSlot {
        result: AtomicI32,
        calls: AtomicU32,
    }
    unsafe fn record_file(ctx: *const (), result: i32) {
        // SAFETY: slot remains pinned on the stack until all completions are observed.
        let slot = unsafe { &*ctx.cast::<FileSlot>() };
        slot.result.store(result, Ordering::Relaxed);
        slot.calls.fetch_add(1, Ordering::Release);
    }
    let probe = FileSlot {
        result: probe_res,
        calls: probe_calls,
    };
    let probe_req = FileRequest::new(
        io_uring::opcode::Nop::new().build(),
        std::ptr::from_ref(&probe).cast(),
        record_file,
    );
    // SAFETY: probe_req and probe stay pinned until wait_slot completes it below.
    assert!(unsafe { poller.submit_file(&probe_req) });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while probe.calls.load(Ordering::Acquire) == 0 {
        assert!(std::time::Instant::now() < deadline, "probe file op hung");
        poller
            .wait_slot(&mut drain_events, Some(10_000_000))
            .unwrap();
    }
    assert_eq!(probe.result.load(Ordering::Relaxed), 0);
    assert_eq!(probe.calls.load(Ordering::Acquire), 1);
    assert_eq!(
        ring_poll_count(owner),
        polls_before_file,
        "FileRing must share Uring directly without registering an extra FILE_READY eventfd"
    );

    let _pinning = super::zero_copy_tests::pinning();
    let mut fixed_pair = uring::FileBuffers::new(4096).unwrap();
    fixed_pair.buffer(0).fill(0x5a);
    // SAFETY: this thread owns the poller for the duration of the test.
    let issuer = unsafe { poller.file_issuer() }.unwrap();
    let fixed_registered = issuer.register_buffers(&fixed_pair).is_ok();
    let fixed_entry = issuer.write_entry(file_fd, &fixed_pair.buffer(0)[..64], 0);
    if fixed_registered {
        assert_eq!(
            fixed_entry.get_opcode(),
            u32::from(io_uring::opcode::WriteFixed::CODE)
        );
    }
    let fixed_slot = FileSlot {
        result: AtomicI32::new(-1),
        calls: AtomicU32::new(0),
    };
    let fixed_req = FileRequest::new(
        fixed_entry,
        std::ptr::from_ref(&fixed_slot).cast(),
        record_file,
    );
    // SAFETY: fixed_req, fixed_pair, and fixed_slot stay pinned until completion.
    assert!(unsafe { poller.submit_file(&fixed_req) });
    while fixed_slot.calls.load(Ordering::Acquire) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "fixed file write hung"
        );
        poller
            .wait_slot(&mut drain_events, Some(10_000_000))
            .unwrap();
    }
    assert_eq!(fixed_slot.result.load(Ordering::Relaxed), 64);
    assert_eq!(fixed_slot.calls.load(Ordering::Acquire), 1);
    assert_eq!(ring_poll_count(owner), polls_before_file);

    const ROUNDS: usize = 48;
    let start_barrier = Arc::new(Barrier::new(2));
    let done = Arc::new(AtomicBool::new(false));
    let waker_poller = poller.clone();
    let waker_barrier = start_barrier.clone();
    let waker_done = done.clone();

    let peer_thread = std::thread::spawn(move || {
        for round in 0..ROUNDS {
            waker_barrier.wait();
            let marker = (round as u8).wrapping_add(1);
            peer_a.write_all(&[marker]).unwrap();
            waker_poller.wake();
            peer_b.write_all(&[marker]).unwrap();
            peer_r.write_all(&[marker]).unwrap();
            waker_poller.wake();
        }
        while !waker_done.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
    });

    let mut total_wakes = 0usize;
    let mut read_buf_a = [0u8; 16];
    let mut read_buf_b = [0u8; 16];
    let mut recv_buf = [0u8; 4];

    for round in 0..ROUNDS {
        let file_ops = if round % 12 == 0 {
            Uring::ENTRIES as usize + 17
        } else {
            4
        };
        let payload: Vec<[u8; 64]> = (0..file_ops)
            .map(|i| [(round.wrapping_add(i) as u8) | 1; 64])
            .collect();
        let slots: Vec<FileSlot> = (0..file_ops)
            .map(|_| FileSlot {
                result: AtomicI32::new(-1),
                calls: AtomicU32::new(0),
            })
            .collect();
        let requests: Vec<FileRequest> = (0..file_ops)
            .map(|i| {
                let offset = (i * 64) as u64;
                let entry = io_uring::opcode::Write::new(
                    io_uring::types::Fd(file_fd),
                    payload[i].as_ptr(),
                    payload[i].len() as u32,
                )
                .offset(offset)
                .build();
                FileRequest::new(entry, std::ptr::from_ref(&slots[i]).cast(), record_file)
            })
            .collect();

        start_barrier.wait();
        for req in &requests {
            // SAFETY: requests, payload, and slots stay pinned until all complete below.
            assert!(unsafe { poller.submit_file(req) });
        }

        let mut got_a = false;
        let mut got_b = false;
        let mut got_r = false;
        let mut small_events = [Event::EMPTY; 4];
        let mut big_events = [Event::EMPTY; 64];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);

        while !(got_a
            && got_b
            && got_r
            && slots.iter().all(|s| s.calls.load(Ordering::Acquire) > 0))
        {
            assert!(
                std::time::Instant::now() < deadline,
                "round {round} missed completion: got_a={got_a} got_b={got_b} got_r={got_r} files_done={}/{file_ops}",
                slots
                    .iter()
                    .filter(|s| s.calls.load(Ordering::Acquire) > 0)
                    .count()
            );
            let buf: &mut [Event] = if round % 3 == 0 {
                &mut small_events
            } else {
                &mut big_events
            };
            let timeout = if round % 2 == 0 {
                Some(2_000_000_000)
            } else {
                Some(10_000_000)
            };
            let n = poller.wait_slot(buf, timeout).unwrap();
            for event in &buf[..n] {
                match event.token() {
                    WAKE => total_wakes += 1,
                    SOCK_TAG_A => {
                        if event.ready().is_readable() {
                            let rc = unsafe {
                                libc::recv(
                                    fd_a.as_raw_fd(),
                                    read_buf_a.as_mut_ptr().cast(),
                                    read_buf_a.len(),
                                    libc::MSG_DONTWAIT,
                                )
                            };
                            if rc > 0 {
                                assert_eq!(read_buf_a[0], (round as u8).wrapping_add(1));
                                got_a = true;
                            }
                        }
                    }
                    SOCK_TAG_B => {
                        if event.ready().is_readable() {
                            let rc = unsafe {
                                libc::recv(
                                    fd_b.as_raw_fd(),
                                    read_buf_b.as_mut_ptr().cast(),
                                    read_buf_b.len(),
                                    libc::MSG_DONTWAIT,
                                )
                            };
                            if rc > 0 {
                                assert_eq!(read_buf_b[0], (round as u8).wrapping_add(1));
                                got_b = true;
                            }
                        }
                    }
                    RECV_TAG => {
                        while let Some(arrival) = arrivals.queue().pop_front() {
                            assert_eq!(arrival.result, 1);
                            let buf_id = arrival.buffer.unwrap();
                            // SAFETY: buffer holds arrival.result bytes until returned.
                            let byte = unsafe { *owner.receive_buffer(buf_id) };
                            assert_eq!(byte, (round as u8).wrapping_add(1));
                            let _ = owner.receive_return(buf_id);
                            got_r = true;
                        }
                    }
                    other => panic!("unexpected misrouted event token {other:#x} on round {round}"),
                }
            }
        }

        for (i, slot) in slots.iter().enumerate() {
            assert_eq!(
                slot.calls.load(Ordering::Acquire),
                1,
                "round {round} file op {i} fired {} times",
                slot.calls.load(Ordering::Acquire)
            );
            assert_eq!(
                slot.result.load(Ordering::Relaxed),
                64,
                "round {round} file op {i} wrong result"
            );
        }

        let read_slot = FileSlot {
            result: AtomicI32::new(-1),
            calls: AtomicU32::new(0),
        };
        let read_req = FileRequest::new(
            io_uring::opcode::Read::new(
                io_uring::types::Fd(file_fd),
                recv_buf.as_mut_ptr(),
                recv_buf.len() as u32,
            )
            .offset(0)
            .build(),
            std::ptr::from_ref(&read_slot).cast(),
            record_file,
        );
        // SAFETY: read_req, recv_buf, and read_slot stay pinned until completion.
        assert!(unsafe { poller.submit_file(&read_req) });
        while read_slot.calls.load(Ordering::Acquire) == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "round {round} read hung"
            );
            let _ = poller.wait_slot(&mut big_events, Some(10_000_000)).unwrap();
        }
        assert_eq!(read_slot.result.load(Ordering::Relaxed), 4);
        assert_eq!(recv_buf, [payload[0][0]; 4]);
    }

    done.store(true, Ordering::Release);
    peer_thread.join().unwrap();
    assert!(total_wakes > 0, "expected cross-worker WAKE events");

    owner.receive_remove(recv_id);
    poller
        .remove(fd_a.as_raw_fd(), SOCK_TAG_A, false, true)
        .unwrap();
    poller
        .remove(fd_b.as_raw_fd(), SOCK_TAG_B, false, true)
        .unwrap();
    for _ in 0..16 {
        if !poller.due() {
            break;
        }
        poller.wait_slot(&mut drain_events, Some(0)).unwrap();
    }
    poller.drain_files().unwrap();
    assert_eq!(
        ring_poll_count(owner),
        baseline_polls,
        "after cleanup, only the baseline polls may remain"
    );

    let mut verify = std::fs::File::open(&path).unwrap();
    let mut head = [0u8; 4];
    verify.read_exact(&mut head).unwrap();
    assert_eq!(head, recv_buf);
}
