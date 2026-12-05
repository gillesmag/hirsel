use super::*;

#[test]
fn tls_settings_with_incorrect_types_refuse_the_document() {
    use crate::reactor::plan::{NetworkSettings, SettingsRefusal};
    assert!(matches!(
        NetworkSettings::read(b"host_v1.Network(tls: Some(TlsSettings(ticket_cache: Some(-1))))"),
        Err(SettingsRefusal::Document(_))
    ));
}

#[test]
fn turn_budget_starts_only_what_fits() {
    const LARGE: usize = 65_507;
    let poller = Poller::new_readiness().unwrap();
    let options = Options::new(8, 65_792, 0, 0).unwrap();
    let loopback = "127.0.0.1:0".parse().unwrap();
    let sender = std::net::UdpSocket::bind(loopback).unwrap();
    // Darwin caps a datagram at the send buffer, 9216 bytes by default.
    let room = 2 * LARGE as libc::c_int;
    // SAFETY: an int option on the live socket.
    let set = unsafe {
        libc::setsockopt(
            std::os::fd::AsRawFd::as_raw_fd(&sender),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            (&raw const room).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    assert_eq!(set, 0);
    let open = || {
        let socket = Socket::open(false, options).unwrap();
        let endpoint = socket.bind(loopback).unwrap();
        let mut members = poller
            .add_udp_group(
                socket,
                options,
                NonZeroU16::MIN,
                Steer::Hash,
                |_| {},
                |_| {},
            )
            .unwrap();
        (members.pop().unwrap(), endpoint)
    };
    let (retired, _) = open();
    let (mut first, first_addr) = open();
    let (mut next, next_addr) = open();
    let data = vec![0u8; LARGE];
    {
        // The first source begins with five captures from previous turns.
        // The second source's two datagrams remain in the kernel.
        let mut groups = poller.udp_groups.get().unwrap().lock().unwrap();
        let capture = groups.live.get_mut(&first.group().tag).unwrap();
        for _ in 0..5 {
            assert_eq!(sender.send_to(&data, first_addr).unwrap(), LARGE);
            assert_eq!(
                capture
                    .pool
                    .read_arrived(&capture.group.socket, &TurnBudget::default(), 1)
                    .unwrap(),
                1
            );
        }
        for _ in 0..2 {
            assert_eq!(sender.send_to(&data, next_addr).unwrap(), LARGE);
        }

        // The retired source still has an entry at the head of the ready list.
        for member in [&retired, &first, &next] {
            let tag = member.group().tag;
            let Groups { live, runnable, .. } = &mut *groups;
            let intake = live.get_mut(&tag).unwrap();
            intake.reading = true;
            Groups::enqueue(runnable, tag, intake);
        }
    }
    drop(retired);

    let pop = |member: &mut UdpMember| {
        let reader = member.reader();
        let mut count = 0;
        while let Some(Captured::Datagram {
            length, payload, ..
        }) = reader.front()
        {
            assert_eq!(length, LARGE);
            assert_eq!(payload, data);
            reader.advance();
            count += 1;
        }
        count
    };
    poller.dispatch_udp_slot(&mut []);
    assert_eq!(pop(&mut first), 4);
    assert_eq!(pop(&mut next), 0);

    poller.dispatch_udp_slot(&mut []);
    assert_eq!(
        pop(&mut next),
        2,
        "the next live source starts with a fresh budget"
    );
    // Each datagram is charged once: 3 * 65,507 = 196,521 <= 262,144, so the fifth copy
    // still fits after the next source's two in the same turn.
    assert_eq!(
        pop(&mut first),
        1,
        "the fifth copy follows the next source within the funded turn"
    );
}

#[test]
fn network_turn_settings_refuse_invalid_work_and_rotate_funded_sources() {
    use crate::reactor::plan::{NetworkSettings, SettingsRefusal};
    use std::sync::atomic::{AtomicBool, Ordering};

    let read = |input: &str| {
        NetworkSettings::read(
            format!("host_v1.Network(net: Some(NetSettings({input})))").as_bytes(),
        )
    };
    for (field, values, min, max) in [
        ("host.net.udp_batch", [0, 129], 1, 128),
        ("host.net.udp_bytes", [65_535, 262_145], 65_536, 262_144),
        ("host.net.completions", [0, 129], 1, 128),
    ] {
        for value in values {
            let name = field.strip_prefix("host.net.").unwrap();
            assert_eq!(
                read(&format!("{name}: Some({value})")),
                Err(SettingsRefusal::Range {
                    field,
                    value,
                    min,
                    max
                })
            );
        }
    }
    assert!(matches!(
        read("poll_order: Some(FixedFirst)"),
        Err(SettingsRefusal::Document(_))
    ));
    assert_eq!(
        read("completions: Some(33)")
            .unwrap()
            .bind(super::super::ReactorPlan::for_batch(32)),
        Err(SettingsRefusal::Budget {
            requested: 33,
            available: 32
        })
    );

    let options = Options::new(8, 65_792, 0, 0).unwrap();
    for field in ["ingress_measure", "group_measure"] {
        let input = format!("host_v1.Network(udp: Some(UdpSettings({field}: Some(1))))");
        assert!(matches!(
            NetworkSettings::read(input.as_bytes()),
            Err(SettingsRefusal::Document(_))
        ));
    }
    for bytes in ["-1", "18446744073709551616"] {
        let input = format!("host_v1.Network(udp: Some(UdpSettings(kernel_bytes: Some({bytes}))))");
        assert!(matches!(
            NetworkSettings::read(input.as_bytes()),
            Err(SettingsRefusal::Document(_))
        ));
    }
    let input = b"host_v1.Network(
        udp: Some(UdpSettings(group_measure: Some(true), ingress_measure: Some(true))),
        net: Some(NetSettings(udp_batch: Some(2), udp_bytes: Some(65536),
            poll_order: Some(RotatingGroupsFirst))))";
    let settings = NetworkSettings::read(input).unwrap();
    let peer = "127.0.0.1:443".parse().unwrap();
    let ordinary = crate::udp::UdpRules::new([], false);
    assert!(!ordinary.permits_ingress(peer, || panic!("serving must not count discards")));
    let observed = crate::udp::UdpRules::new([], settings.udp.ingress_measure);
    let mut measured = false;
    assert!(!observed.permits_ingress(peer, || {
        measured = true;
        1
    }));
    assert!(
        measured,
        "the configured observer counts the denied datagram"
    );

    let plan = settings
        .bind(super::super::ReactorPlan::readiness(
            super::super::Fallback::Planned,
        ))
        .unwrap();
    let poller = Poller::new_readiness_with(plan).unwrap();
    let socket = Socket::open(false, options).unwrap();
    let to = socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let mut members = poller
        .add_udp_group(
            socket,
            options,
            NonZeroU16::MIN,
            Steer::Hash,
            |_| {},
            |_| {},
        )
        .unwrap();
    let mut member = members.pop().unwrap();
    let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    sender.send_to(b"a", to).unwrap();
    sender.send_to(b"b", to).unwrap();

    let read_woke = Arc::new(AtomicBool::new(false));
    let woke = read_woke.clone();
    poller.defer_udp_reader(move || woke.store(true, Ordering::Relaxed));
    let ready = || Event::new(member.group().tag, crate::ready::Ready::READABLE);
    poller.dispatch_udp_slot(&mut [ready()]);
    assert!(
        !read_woke.load(Ordering::Relaxed),
        "the group gets the first turn"
    );
    let reader = member.reader();
    let Some(Captured::Datagram {
        payload,
        captured_at,
        ..
    }) = reader.front()
    else {
        panic!("the first turn must admit one full receive room");
    };
    assert_eq!(payload, b"a");
    assert!(captured_at > 0, "the opened group timestamps real captures");
    reader.advance();
    assert!(reader.front().is_none(), "a second full slot does not fit");
    poller.dispatch_udp_slot(&mut []);
    assert!(
        read_woke.load(Ordering::Relaxed),
        "the direct reader gets the next turn"
    );
    poller.dispatch_udp_slot(&mut []);
    let reader = member.reader();
    let Some(Captured::Datagram { payload, .. }) = reader.front() else {
        panic!("the budget resets, and an unread group stays runnable");
    };
    assert_eq!(payload, b"b");

    // Independently constrain the datagram count, with room for all three reads.
    let bound = read("udp_batch: Some(2)")
        .unwrap()
        .bind(super::super::ReactorPlan::readiness(
            super::super::Fallback::Planned,
        ))
        .unwrap();
    let poller = Poller::new_readiness_with(bound).unwrap();
    let mut budget = poller.udp_turn_budget();
    assert!(budget.dispatch(1));
    assert!(budget.dispatch(1));
    assert!(!budget.dispatch(1));
}

#[test]
fn udp_batch_128_captures_all_queued_datagrams_without_panic() {
    use crate::reactor::plan::NetworkSettings;

    let settings =
        NetworkSettings::read(b"host_v1.Network(net: Some(NetSettings(udp_batch: Some(128))))")
            .unwrap();
    let plan = settings
        .bind(super::super::ReactorPlan::readiness(
            super::super::Fallback::Planned,
        ))
        .unwrap();
    let poller = Poller::new_readiness_with(plan).unwrap();
    // 128 slots of 1,536 bytes (payload_room = 1,280); 262,144 / 1,280 = 204 >= 128.
    let options = Options::new(128, 1_536, 0, 0).unwrap();
    let loopback = "127.0.0.1:0".parse().unwrap();
    let receiver = Socket::open(false, options).unwrap();
    let to = receiver.bind(loopback).unwrap();
    let room: libc::c_int = 1 << 20;
    // SAFETY: an int socket option on a live descriptor.
    assert_eq!(
        unsafe {
            libc::setsockopt(
                std::os::fd::AsRawFd::as_raw_fd(&receiver.descriptor()),
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                (&raw const room).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        },
        0
    );
    let sender = std::net::UdpSocket::bind(loopback).unwrap();
    let sent: Vec<[u8; 64]> = (0..128u32)
        .map(|i| {
            let mut payload = [0u8; 64];
            payload[..4].copy_from_slice(&i.to_be_bytes());
            for (k, byte) in payload[4..].iter_mut().enumerate() {
                *byte = ((i as usize + k * 13) & 0xff) as u8;
            }
            payload
        })
        .collect();
    for payload in &sent {
        assert_eq!(sender.send_to(payload, to).unwrap(), payload.len());
    }

    let mut pool = ReceivePool::new(options).unwrap();
    let budget = poller.udp_turn_budget();
    let captured = pool.read(&receiver, None, &budget).unwrap();
    assert_eq!(
        captured, 128,
        "one ReceivePool::read must capture all 128 queued datagrams at udp_batch = 128"
    );
    let mut received = Vec::with_capacity(128);
    while let Some(Captured::Datagram { payload, .. }) = pool.front() {
        received.push(payload.to_vec());
        pool.advance();
    }
    assert_eq!(
        received.len(),
        sent.len(),
        "received datagram count must match sent oracle"
    );
    for (i, (got, expected)) in received.iter().zip(&sent).enumerate() {
        assert_eq!(
            got.as_slice(),
            expected.as_slice(),
            "datagram {i} payload diverged from sent oracle"
        );
    }
}

#[test]
fn udp_bytes_65536_captures_and_dispatches_40000_byte_datagram_in_one_turn() {
    use crate::reactor::plan::NetworkSettings;

    // Independent hand-derived oracle: udp_bytes = 65_536, datagram = 40_000 bytes.
    // Charged once per turn: 65_536 - 40_000 = 25_536 >= 0, so capture + dispatch fits in 1 turn.
    // Charged twice per turn (bug): 40_000 + 40_000 = 80_000 > 65_536, so dispatch fails.
    const PAYLOAD_LEN: usize = 40_000;
    let settings =
        NetworkSettings::read(b"host_v1.Network(net: Some(NetSettings(udp_bytes: Some(65536))))")
            .unwrap();
    let plan = settings
        .bind(super::super::ReactorPlan::readiness(
            super::super::Fallback::Planned,
        ))
        .unwrap();
    let poller = Poller::new_readiness_with(plan).unwrap();
    let options = Options::new(8, 65_792, 0, 0).unwrap();
    let loopback = "127.0.0.1:0".parse().unwrap();
    let socket = Socket::open(false, options).unwrap();
    let to = socket.bind(loopback).unwrap();
    let mut members = poller
        .add_udp_group(
            socket,
            options,
            NonZeroU16::MIN,
            Steer::Hash,
            |_| {},
            |_| {},
        )
        .unwrap();
    let mut member = members.pop().unwrap();
    let sender = std::net::UdpSocket::bind(loopback).unwrap();
    let room: libc::c_int = 2 * 65_507;
    // SAFETY: an int socket option on a live descriptor.
    assert_eq!(
        unsafe {
            libc::setsockopt(
                std::os::fd::AsRawFd::as_raw_fd(&sender),
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                (&raw const room).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        },
        0
    );

    let expected: Vec<u8> = (0..PAYLOAD_LEN)
        .map(|i| ((i.wrapping_mul(31) + 7) & 0xff) as u8)
        .collect();
    assert_eq!(sender.send_to(&expected, to).unwrap(), PAYLOAD_LEN);

    let ready = Event::new(member.group().tag, crate::ready::Ready::READABLE);
    poller.dispatch_udp_slot(&mut [ready]);

    let reader = member.reader();
    let Some(Captured::Datagram {
        length, payload, ..
    }) = reader.front()
    else {
        panic!(
            "40,000-byte datagram must be captured and dispatched in one turn at udp_bytes=65536"
        );
    };
    assert_eq!(length, PAYLOAD_LEN);
    assert_eq!(payload, expected.as_slice());
    reader.advance();
    assert!(reader.front().is_none());

    // Also verify the maximum IPv4 UDP payload (65,507 <= 65,536) fits in one turn.
    let max_expected: Vec<u8> = (0..65_507usize)
        .map(|i| ((i.wrapping_mul(17) + 3) & 0xff) as u8)
        .collect();
    assert_eq!(sender.send_to(&max_expected, to).unwrap(), 65_507);
    poller.dispatch_udp_slot(&mut [Event::new(
        member.group().tag,
        crate::ready::Ready::READABLE,
    )]);
    let reader = member.reader();
    let Some(Captured::Datagram {
        length, payload, ..
    }) = reader.front()
    else {
        panic!(
            "65,507-byte datagram must be captured and dispatched in one turn at udp_bytes=65536"
        );
    };
    assert_eq!(length, 65_507);
    assert_eq!(payload, max_expected.as_slice());
    reader.advance();
}
