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
    // SAFETY: this thread owns both rings until the poller drops.
    let files = unsafe { poller.file_ring().unwrap() };
    let mut events = [Event::EMPTY; 16];
    owner.enter(Some(0));
    unsafe fn completed(_: *const (), result: i32) {
        assert_eq!(result, 0);
    }
    for index in 0..4 {
        let request = FileRequest::new(
            io_uring::opcode::Nop::new().build(),
            std::ptr::null(),
            completed,
        );
        // SAFETY: drain dispatches the NOP before the stack request goes away.
        unsafe { files.queue(&request) };
        files.drain().unwrap();
        owner.ring.submit(1, Some(100_000_000)).unwrap_or_else(|e| {
            panic!("file completion {index} did not wake the readiness ring: {e}")
        });
        poller.wait_slot(&mut events, Some(0)).unwrap();
    }
}
