#[test]
fn udp_receive_captures_gro_and_short_slots() {
    use crate::udp::{Captured, Options, ReceivePool, Socket, TurnBudget, TxPacket, Window};

    let full = Options::new(2, 65_792, 0, 0).unwrap();
    let short = Options::new(1, 1_536, 0, 0).unwrap();
    let loopback = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0));
    let sender = Socket::open(false, short).unwrap();
    let peer = sender.bind(loopback).unwrap();
    let data = [[0x41; 1200], [0x42; 1200]].concat();

    let receiver = Socket::open(false, full).unwrap();
    let to = receiver.bind(loopback).unwrap();
    let train = [
        TxPacket {
            to,
            at: 0,
            len: 1200,
            ecn: 1,
            dscp: 0,
        },
        TxPacket {
            to,
            at: 1200,
            len: 1200,
            ecn: 1,
            dscp: 0,
        },
    ];
    assert_eq!(sender.send_window(&data, &train).unwrap(), Window::Sent(2));
    let mut pool = ReceivePool::new(full).unwrap();
    let budget = TurnBudget::default();
    // Linux coalesces the train into one GRO capture; Darwin has no GRO and
    // captures each datagram, with the same segments either way.
    let train_captures = if cfg!(target_os = "linux") { 1 } else { 2 };
    assert_eq!(
        pool.read_arrived(&receiver, &budget, train_captures)
            .unwrap(),
        train_captures,
        "GRO capture"
    );
    for expected in [0x41, 0x42] {
        let Some(Captured::Datagram {
            peer: source,
            ecn,
            length,
            payload,
            ..
        }) = pool.front()
        else {
            panic!("missing segment");
        };
        assert_eq!((source, ecn, length), (peer, 1, 1200));
        assert_eq!(payload, &[expected; 1200]);
        pool.advance();
    }
    assert!(pool.front().is_none());

    for packet in train {
        assert_eq!(
            sender.send_window(&data, &[packet]).unwrap(),
            Window::Sent(1)
        );
    }
    let budget = TurnBudget::default();
    assert_eq!(
        pool.read_arrived(&receiver, &budget, 2).unwrap(),
        2,
        "ordinary captures"
    );
    for expected in [0x41, 0x42] {
        let Some(Captured::Datagram { payload, .. }) = pool.front() else {
            panic!("missing ordinary datagram");
        };
        assert_eq!(payload, &[expected; 1200]);
        pool.advance();
    }

    let receiver = Socket::open(false, short).unwrap();
    let to = receiver.bind(loopback).unwrap();
    let packet = TxPacket {
        to,
        at: 0,
        len: 1500,
        ecn: 2,
        dscp: 0,
    };
    assert_eq!(
        sender.send_window(&[0x61; 1500], &[packet]).unwrap(),
        Window::Sent(1)
    );
    let mut pool = ReceivePool::new(short).unwrap();
    let budget = TurnBudget::default();
    assert_eq!(pool.read_arrived(&receiver, &budget, 1).unwrap(), 1);
    let Some(Captured::Datagram {
        peer: source,
        ecn,
        length,
        payload,
        ..
    }) = pool.front()
    else {
        panic!("missing short capture");
    };
    assert_eq!((source, ecn, length), (peer, 2, 1500));
    assert_eq!(payload, &[0x61; 1280]);
    pool.advance();
    assert!(pool.front().is_none());
}

/// A fresh pool's first read must not fault its slot pages in: at 1M datagrams/s, a
/// faulting first receive held the reader past what the default socket queue holds.
/// Linux only: Darwin counts faults per process, not per thread, so a
/// parallel harness cannot isolate this reader's.
#[cfg(target_os = "linux")]
#[test]
fn first_receive_into_a_fresh_pool_takes_no_page_faults() {
    use crate::udp::{Options, ReceivePool, Socket, TurnBudget, TxPacket, Window};

    fn minor_faults() -> i64 {
        // SAFETY: zero is valid for every rusage field, and the call writes one rusage.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut usage) },
            0
        );
        usage.ru_minflt
    }

    // 64 slots of 1,536 bytes span 24 pages; each datagram lands in its own slot.
    let options = Options::new(64, 1_536, 0, 0).unwrap();
    let loopback = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0));
    let sender = Socket::open(false, options).unwrap();
    sender.bind(loopback).unwrap();
    let receiver = Socket::open(false, options).unwrap();
    let to = receiver.bind(loopback).unwrap();
    let data = [0x5a; 1200];
    let packet = TxPacket {
        to,
        at: 0,
        len: 1200,
        ecn: 0,
        dscp: 0,
    };
    for _ in 0..64 {
        assert_eq!(
            sender.send_window(&data, &[packet]).unwrap(),
            Window::Sent(1)
        );
    }
    let mut pool = ReceivePool::new(options).unwrap();
    let budget = TurnBudget::default();
    let before = minor_faults();
    assert_eq!(pool.read(&receiver, None, &budget).unwrap(), 64);
    let faults = minor_faults() - before;
    assert!(faults <= 2, "first read faulted {faults} pages in");
}

#[test]
fn member_reader_never_misses_its_wake() {
    use crate::udp::{Options, member_queue};
    use std::num::NonZeroU64;
    use std::sync::atomic::{Ordering::SeqCst, fence};

    let token = NonZeroU64::new(17).unwrap();
    let peer = "127.0.0.1:1234".parse().unwrap();
    let mut schedules = 0;
    for schedule in 0..64u32 {
        if schedule.count_ones() != 3 {
            continue;
        }
        let (mut producer, mut reader) =
            member_queue(Options::new(1, 1536, 0, 0).unwrap()).unwrap();
        let (mut r, mut p) = (0, 0);
        let mut waiting = false;
        let mut parked = false;
        let mut posted = None;
        for step in 0..6 {
            if schedule & (1 << step) != 0 {
                match r {
                    0 => reader.publish_waiter(token),
                    1 => waiting = reader.recheck_waiter(),
                    2 => parked = waiting,
                    _ => unreachable!(),
                }
                r += 1;
            } else {
                match p {
                    0 => assert!(producer.push(peer, 1, 1, b"x")),
                    1 => fence(SeqCst),
                    2 => posted = producer.take_waiter(),
                    _ => unreachable!(),
                }
                p += 1;
            }
        }
        assert!(reader.front().is_some());
        assert!(
            !parked || posted == Some(token),
            "lost wake at schedule {schedule:06b}"
        );
        schedules += 1;
    }
    assert_eq!(schedules, 20);
}

#[test]
fn every_member_writer_is_woken() {
    use crate::udp::WriterList;
    use std::num::NonZeroU64;

    let writers = WriterList::new(2);
    let a = NonZeroU64::new(17).unwrap();
    let b = NonZeroU64::new(18).unwrap();
    writers.publish(0, a);
    writers.publish(1, b);
    let mut delivered = writers.take().flatten().collect::<Vec<_>>();
    delivered.sort_unstable();
    assert_eq!(delivered, [a, b]);

    writers.publish(0, a);
    writers.publish(1, b);
    writers.cancel(1);
    let visits = writers.take().collect::<Vec<_>>();
    assert_eq!(visits.len(), 2, "a timed-out node still consumes one visit");
    assert_eq!(visits.into_iter().flatten().collect::<Vec<_>>(), [a]);
}

/// Bug caught: ignoring UdpOptions recv_bytes/send_bytes or silently accepting
/// the kernel's clamp to net.core.{r,w}mem_max instead of refusing with ENOBUFS.
#[test]
fn udp_socket_buffers_apply_and_refuse_kernel_clamp() {
    use crate::udp::{Options, Socket};
    use std::os::fd::{AsFd, AsRawFd};

    let get_opt = |socket: &Socket, opt: i32| -> i32 {
        let mut value: libc::c_int = 0;
        let mut len = size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: live descriptor and writable local int.
        let rc = unsafe {
            libc::getsockopt(
                socket.as_fd().as_raw_fd(),
                libc::SOL_SOCKET,
                opt,
                (&raw mut value).cast(),
                &mut len,
            )
        };
        assert_eq!(rc, 0);
        value
    };

    assert!(Options::new(1, 1_536, (i32::MAX as u32) + 1, 0).is_none());
    assert!(Options::new(1, 1_536, 0, (i32::MAX as u32) + 1).is_none());

    let requested = 524_288u32;
    let sized = Options::new(1, 1_536, requested, requested).unwrap();
    let socket = Socket::open(false, sized).unwrap();
    let expected_min = if cfg!(target_os = "linux") {
        u64::from(requested) * 2
    } else {
        u64::from(requested)
    };
    assert!(
        get_opt(&socket, libc::SO_RCVBUF) as u64 >= expected_min,
        "SO_RCVBUF below requested size"
    );
    assert!(
        get_opt(&socket, libc::SO_SNDBUF) as u64 >= expected_min,
        "SO_SNDBUF below requested size"
    );

    #[cfg(target_os = "linux")]
    {
        let rmem_max: u64 = std::fs::read_to_string("/proc/sys/net/core/rmem_max")
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let wmem_max: u64 = std::fs::read_to_string("/proc/sys/net/core/wmem_max")
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        if let Ok(over_recv) = u32::try_from(rmem_max + 4096)
            && over_recv <= i32::MAX as u32
        {
            let err = Socket::open(false, Options::new(1, 1_536, over_recv, 0).unwrap())
                .err()
                .expect("over-rmem_max must be refused, not clamped");
            assert_eq!(err.raw_os_error(), Some(libc::ENOBUFS));
        }
        if let Ok(over_send) = u32::try_from(wmem_max + 4096)
            && over_send <= i32::MAX as u32
        {
            let err = Socket::open(false, Options::new(1, 1_536, 0, over_send).unwrap())
                .err()
                .expect("over-wmem_max must be refused, not clamped");
            assert_eq!(err.raw_os_error(), Some(libc::ENOBUFS));
        }
    }
}

/// Bug caught: DSCP dropped, unshifted or overlapping the ECN bits in IP_TOS, or a GSO
/// train merging packets whose DSCP differs so the later one leaves with the first's
/// class. The oracle is RFC 2474: the kernel reports `dscp << 2 | ecn` as sent.
#[cfg(target_os = "linux")]
#[test]
fn udp_send_writes_dscp_above_ecn_per_packet() {
    use crate::udp::{Options, Socket, TxPacket, Window};
    use std::os::fd::AsRawFd;

    let receiver = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let on: libc::c_int = 1;
    // SAFETY: live descriptor and a readable local int.
    let rc = unsafe {
        libc::setsockopt(
            receiver.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_RECVTOS,
            (&raw const on).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    assert_eq!(rc, 0);
    let to = receiver.local_addr().unwrap();
    let sender = Socket::open(false, Options::new(1, 1_536, 0, 0).unwrap()).unwrap();
    let packet = |at, dscp| TxPacket {
        to,
        at,
        len: 100,
        ecn: 1,
        dscp,
    };
    let train = [
        packet(0, 46),
        packet(100, 46),
        packet(200, 0),
        packet(300, 63),
    ];
    assert_eq!(
        sender.send_window(&[0x5a; 400], &train).unwrap(),
        Window::Sent(4)
    );
    let mut classes = Vec::new();
    for _ in &train {
        let mut payload = [0u8; 128];
        let mut control = [0u64; 8];
        let mut vector = libc::iovec {
            iov_base: payload.as_mut_ptr().cast(),
            iov_len: payload.len(),
        };
        // SAFETY: a zeroed msghdr is a valid empty header.
        let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
        header.msg_iov = &mut vector;
        header.msg_iovlen = 1;
        header.msg_control = control.as_mut_ptr().cast();
        header.msg_controllen = size_of_val(&control) as _;
        // SAFETY: the header points at live local buffers.
        let n = unsafe { libc::recvmsg(receiver.as_raw_fd(), &mut header, 0) };
        assert_eq!(n, 100);
        // SAFETY: the kernel filled `msg_controllen` bytes of `control`.
        let cmsg = unsafe { &*libc::CMSG_FIRSTHDR(&header) };
        assert_eq!(
            (cmsg.cmsg_level, cmsg.cmsg_type),
            (libc::IPPROTO_IP, libc::IP_TOS)
        );
        // SAFETY: an IP_TOS control carries one byte of data.
        classes.push(unsafe { *libc::CMSG_DATA(cmsg) });
    }
    assert_eq!(classes, [46 << 2 | 1, 46 << 2 | 1, 1, 63 << 2 | 1]);
}
