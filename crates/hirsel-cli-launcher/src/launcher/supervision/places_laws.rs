use super::request_param;

fn frame(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

#[test]
fn only_attributed_hub_grant_checks_reach_the_catalog() {
    use super::{Child, ChildNotice, Conn, Event, PlacesStream};
    use crate::launcher::ready::Readiness;
    use crate::launcher::session::{Group, Role};
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    let child = Child {
        group: Group {
            name: "hub".into(),
            incarnation: 7,
        },
        role: Role::Serving(23),
    };
    let poll = Readiness::new().unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    client.set_nonblocking(true).unwrap();
    let mut relay = PlacesStream::new(
        Conn::new(&poll, server).unwrap(),
        hirsel_launch::PlacesService {
            called: Vec::new(),
            params: vec![(3, "books".into())],
            seed: false,
        },
    );
    let mut events = Vec::new();
    let slot = 3u64.to_le_bytes();
    let missing = 4u64.to_le_bytes();
    let word = 0u64.to_le_bytes();
    let bytes = 1u64.to_le_bytes();
    let tag_size = 5u64.to_le_bytes();
    let raw = frame(&[
        &[8],
        &bytes,
        b"d",
        &word,
        &bytes,
        b"s",
        &[0],
        &slot,
        &word,
        &word,
    ]);
    let grant = |param: &[u8]| frame(&[&[128], &tag_size, b"books", &word, param, &word, &word]);
    let begin = |param: &[u8]| frame(&[&[129], &tag_size, b"birth", &word, param, &word, &word]);
    let resolve = |param: &[u8]| {
        frame(&[
            &[130],
            &tag_size,
            b"books",
            &bytes,
            b"f",
            &tag_size,
            b"query",
            param,
            &word,
            &word,
            &[0],
        ])
    };
    let denied = [
        frame(&[&[4], &word, &word]),
        raw,
        grant(&missing),
        begin(&missing),
        resolve(&missing),
    ];
    let first_approved = denied.len() as u64;
    for refused in denied {
        client
            .write_all(&(refused.len() as u64).to_le_bytes())
            .unwrap();
        client.write_all(&refused).unwrap();
        relay.read(&child, &mut events);
        let mut answer = [0; 9];
        client.read_exact(&mut answer).unwrap();
        assert_eq!(answer, [1, 0, 0, 0, 0, 0, 0, 0, 4]);
        assert!(events.is_empty());
    }
    for (i, approved) in [grant(&slot), begin(&slot), resolve(&slot)]
        .into_iter()
        .enumerate()
    {
        client
            .write_all(&(approved.len() as u64).to_le_bytes())
            .unwrap();
        client.write_all(&approved).unwrap();
        relay.read(&child, &mut events);
        let number = first_approved + i as u64;
        assert!(
            matches!(events.as_slice(), [ChildNotice::Event(Event::PlacesAsked(c, n, name, actual))]
            if c == &child && *n == number && name == "books" && actual == &approved)
        );
        events.clear();
        relay.answered(&child, number, &[10], &mut events);
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn fixture(kind: &str) -> Vec<u8> {
    let table = include_str!("../../../../hirsel-core-ids/testdata/places-exchanges.tsv");
    table
        .lines()
        .find_map(|line| line.strip_prefix(kind)?.strip_prefix('\t'))
        .map(hex)
        .unwrap()
}

#[test]
fn numbered_calls_reach_the_host_within_the_window_and_answer_by_id() {
    use super::{ChildNotice, Conn, Event, PlacesStream};
    use crate::launcher::ready::Readiness;
    use crate::launcher::session::{Child, Group, Role};
    use hirsel_core_ids::launch::exchange::{Exchange, Message, SourceWindow, Target};
    use std::{
        io::{Read, Write},
        num::NonZeroU64,
        os::unix::net::UnixStream,
    };
    let child = Child {
        group: Group {
            name: format!("c{}", "a".repeat(40)),
            incarnation: 7,
        },
        role: Role::Serving(23),
    };
    let poll = Readiness::new().unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    let mut relay = PlacesStream::new(
        Conn::new(&poll, server).unwrap(),
        hirsel_launch::PlacesService {
            params: Vec::new(),
            called: vec![
                hirsel_launch::CalledSlot {
                    position: 3,
                    name: "sessions".into(),
                    source: hirsel_launch::CallSource::ClassChild,
                },
                hirsel_launch::CalledSlot {
                    position: 4,
                    name: "owned".into(),
                    source: hirsel_launch::CallSource::OwningHub {
                        manager: "runs".into(),
                    },
                },
            ],
            seed: false,
        },
    );
    let id = |n: u64| NonZeroU64::new(n).unwrap();
    let birth = [b'c'; 41];
    let issue = |n: u64, slot: u64, target: Target<'_>, argument: &[u8]| {
        Exchange {
            id: id(n),
            message: Message::Issue {
                slot,
                timeout_ms: 2500,
                target,
                argument,
            },
        }
        .encode()
        .unwrap()
    };
    let answer = |n: u64, reply: &[u8]| {
        Exchange {
            id: id(n),
            message: Message::Answer(reply),
        }
        .encode()
        .unwrap()
    };
    let heard = |client: &mut UnixStream| {
        let mut size = [0; 8];
        client.read_exact(&mut size).unwrap();
        let mut body = vec![0; u64::from_le_bytes(size) as usize];
        client.read_exact(&mut body).unwrap();
        [&size[..], &body].concat()
    };
    let mut notices = Vec::new();
    let mut malformed = issue(5, 3, Target::Hub, b"\x34\x12");
    malformed[0] += 1;
    malformed.push(0);
    for (role, frame, status) in [
        (child.role, issue(1, 4, Target::Hub, b""), 4),
        (Role::Install(23), issue(2, 3, Target::Hub, b""), 4),
        (
            child.role,
            issue(
                4,
                3,
                Target::Child {
                    wake: false,
                    birth: &birth,
                },
                b"",
            ),
            4,
        ),
        (child.role, malformed, 22),
    ] {
        client.write_all(&frame).unwrap();
        relay.read(
            &Child {
                role,
                ..child.clone()
            },
            &mut notices,
        );
        assert_eq!(
            heard(&mut client),
            answer(
                u64::from_le_bytes(frame[9..17].try_into().unwrap()),
                &[status]
            )
        );
        assert!(notices.is_empty());
    }
    let start = hirsel_rt_kernel::tasks::clock::monotonic_ns();
    client
        .write_all(&issue(
            6,
            4,
            Target::Child {
                wake: true,
                birth: &birth,
            },
            b"\x34\x12",
        ))
        .unwrap();
    relay.read(&child, &mut notices);
    let [ChildNotice::Event(Event::PlacesAsked(c, n, name, packet))] = &notices[..] else {
        panic!("the owning Hub's call reaches the host")
    };
    assert_eq!((c, name.as_str()), (&child, "owned"));
    let end = u64::from_le_bytes(packet[9..17].try_into().unwrap());
    assert!(
        (start..=hirsel_rt_kernel::tasks::clock::monotonic_ns()).contains(&(end - 2_500_000_000))
    );
    assert_eq!(
        packet,
        &[
            &[0x0a][..],
            &4u64.to_le_bytes(),
            &end.to_le_bytes(),
            &[1],
            &birth,
            &2u64.to_le_bytes(),
            b"\x34\x12",
        ]
        .concat()
    );
    let n = *n;
    notices.clear();
    relay.answered(&child, n, &[5], &mut notices);
    assert_eq!(heard(&mut client), answer(6, &[5]));
    let first = 0x0102_0304_0506_0708;
    let start = hirsel_rt_kernel::tasks::clock::monotonic_ns();
    client.write_all(&fixture("Hub")).unwrap();
    let window = u64::from(SourceWindow::DEFAULT.get());
    for k in 1..=window {
        client
            .write_all(&issue(first + k, 3, Target::Hub, &[k as u8]))
            .unwrap();
    }
    relay.read(&child, &mut notices);
    let asked: Vec<u64> = notices
        .iter()
        .map(|notice| match notice {
            ChildNotice::Event(Event::PlacesAsked(c, n, name, packet)) => {
                assert_eq!((c, name.as_str()), (&child, "sessions"));
                assert_eq!(packet[..9], [&[9][..], &3u64.to_le_bytes()].concat());
                *n
            }
            _ => panic!("only calls reach the host"),
        })
        .collect();
    assert_eq!(asked.len() as u64, window);
    let ChildNotice::Event(Event::PlacesAsked(_, _, _, packet)) = &notices[0] else {
        unreachable!()
    };
    let end = u64::from_le_bytes(packet[9..17].try_into().unwrap());
    assert!(
        (start..=hirsel_rt_kernel::tasks::clock::monotonic_ns()).contains(&(end - 2_500_000_000))
    );
    assert_eq!(
        &packet[17..],
        &[&2u64.to_le_bytes()[..], b"\x34\x12"].concat()
    );
    assert_eq!(heard(&mut client), answer(first + window, &[10]));
    notices.clear();
    client.write_all(&fixture("Cancel")).unwrap();
    client
        .write_all(&issue(first + window + 1, 3, Target::Hub, b""))
        .unwrap();
    relay.read(&child, &mut notices);
    assert!(
        matches!(&notices[..], [ChildNotice::Event(Event::PlacesCancelled(c, n))]
        if c == &child && *n == asked[0])
    );
    assert_eq!(heard(&mut client), answer(first + window + 1, &[10]));
    notices.clear();
    relay.answered(&child, asked[0], b"\x00\x34\x12", &mut notices);
    assert_eq!(heard(&mut client), fixture("Answer"));
    relay.answered(&child, asked[3], &[0, 3], &mut notices);
    relay.answered(&child, asked[2], &[0, 2], &mut notices);
    assert_eq!(heard(&mut client), answer(first + 3, &[0, 3]));
    assert_eq!(heard(&mut client), answer(first + 2, &[0, 2]));
    relay.abandon();
    for k in [1, 4, 5, 6, 7] {
        assert_eq!(heard(&mut client), answer(first + k, &[24]));
    }
    let fresh = first + window + 2;
    client
        .write_all(&issue(fresh, 3, Target::Hub, b""))
        .unwrap();
    relay.read(&child, &mut notices);
    let [ChildNotice::Event(Event::PlacesAsked(_, again, _, _))] = &notices[..] else {
        panic!("missing replacement call")
    };
    let again = *again;
    relay.answered(&child, asked[1], &[0, 1], &mut Vec::new());
    relay.answered(&child, again, &[0, 9], &mut Vec::new());
    assert_eq!(heard(&mut client), answer(fresh, &[0, 9]));
    notices.clear();
    client
        .write_all(&issue(fresh, 3, Target::Hub, b""))
        .unwrap();
    relay.read(&child, &mut notices);
    assert!(notices.is_empty());
    assert_eq!(client.read(&mut [0]).unwrap(), 0);
}

#[test]
fn request_param_follows_each_request_kind() {
    let one = 1u64.to_le_bytes();
    let two = 2u64.to_le_bytes();
    let five = 5u64.to_le_bytes();
    let ensure = frame(&[&[1], &one, b"k", &two, b"sd", &five, &0u64.to_le_bytes()]);
    assert_eq!(request_param(&ensure), Some(Some(5)));
    let list = frame(&[&[3], &[1], &one, b"a", &two, &five]);
    assert_eq!(request_param(&list), Some(Some(5)));
    let retire_none = frame(&[&[7], &one, b"k", &[0], &five]);
    assert_eq!(request_param(&retire_none), Some(Some(5)));
    let retire_some = frame(&[&[7], &one, b"k", &[1], &two, b"id", &five]);
    assert_eq!(request_param(&retire_some), Some(Some(5)));
    assert_eq!(request_param(&[4]), Some(None));
    assert_eq!(request_param(&ensure[..10]), None);
}

fn heard_with_rights(
    socket: &std::os::unix::net::UnixStream,
) -> (Vec<u8>, Vec<std::os::fd::OwnedFd>) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let mut bytes = Vec::new();
    let mut fds = Vec::new();
    let mut want = 8;
    while bytes.len() < want {
        let mut buf = vec![0u8; want - bytes.len()];
        let mut control = [0u64; 8];
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        };
        // SAFETY: plain data; the pointers live through recvmsg.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &raw mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = std::mem::size_of_val(&control) as _;
        // SAFETY: message describes live buffers.
        let n = unsafe { hirsel_host_tools::receive(socket.as_raw_fd(), &mut message) };
        assert!(n > 0, "the stream ended before a whole frame");
        // SAFETY: recvmsg filled the control buffer with valid headers.
        unsafe {
            let mut header = libc::CMSG_FIRSTHDR(&message);
            while !header.is_null() {
                if (*header).cmsg_type == libc::SCM_RIGHTS {
                    let data = libc::CMSG_DATA(header).cast::<i32>();
                    let count =
                        ((*header).cmsg_len as usize - (data as usize - header as usize)) / 4;
                    for at in 0..count {
                        fds.push(OwnedFd::from_raw_fd(data.add(at).read_unaligned()));
                    }
                }
                header = libc::CMSG_NXTHDR(&message, header);
            }
        }
        bytes.extend_from_slice(&buf[..n as usize]);
        if bytes.len() == 8 {
            want = 8 + u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize;
        }
    }
    (bytes, fds)
}

#[test]
fn link_opens_relay_by_parameter_and_offer_the_holder_first() {
    use super::{ChildNotice, Conn, Event, Minted, PlacesStream};
    use crate::launcher::ready::Readiness;
    use crate::launcher::session::{Child, Group, Role};
    use hirsel_core_ids::launch::exchange::{self, Exchange, LinkSource, Message};
    use std::{
        io::{Read, Write},
        num::NonZeroU64,
        os::unix::net::UnixStream,
    };
    let child = Child {
        group: Group {
            name: format!("c{}", "a".repeat(40)),
            incarnation: 7,
        },
        role: Role::Serving(23),
    };
    let poll = Readiness::new().unwrap();
    let stream = |grants| {
        let (client, server) = UnixStream::pair().unwrap();
        (
            client,
            PlacesStream::new(Conn::new(&poll, server).unwrap(), grants),
        )
    };
    let called = hirsel_launch::PlacesService {
        params: Vec::new(),
        called: vec![hirsel_launch::CalledSlot {
            position: 3,
            name: "sessions".into(),
            source: hirsel_launch::CallSource::ClassChild,
        }],
        seed: false,
    };
    let (mut client, mut relay) = stream(called);
    let fixture_id = 0x0102_0304_0506_0708;
    let link = |n: u64, param: u64| {
        let birth = [b'c'; 41];
        let tail = [&param.to_le_bytes()[..], &[0; 16], &[0]].concat();
        Exchange {
            id: NonZeroU64::new(n).unwrap(),
            message: Message::Link {
                policy: exchange::LinkPolicy::AnyHostLink,
                timeout_ms: 2500,
                birth: &birth,
                base: b"ws://h/p",
                tail: &tail,
            },
        }
        .encode()
        .unwrap()
    };
    let answer = |n: u64, reply: &[u8]| {
        Exchange {
            id: NonZeroU64::new(n).unwrap(),
            message: Message::Answer(reply),
        }
        .encode()
        .unwrap()
    };
    let heard = |client: &mut UnixStream| {
        let mut size = [0; 8];
        client.read_exact(&mut size).unwrap();
        let mut body = vec![0; u64::from_le_bytes(size) as usize];
        client.read_exact(&mut body).unwrap();
        [&size[..], &body].concat()
    };
    let mut notices = Vec::new();
    let ask = |relay: &mut PlacesStream, client: &mut UnixStream, frame: &[u8]| {
        let mut notices = Vec::new();
        client.write_all(frame).unwrap();
        relay.read(&child, &mut notices);
        match &notices[..] {
            [ChildNotice::Event(Event::PlacesAsked(c, n, name, packet))] => {
                assert_eq!((c, name.as_str()), (&child, "sessions"));
                Some((*n, packet.clone()))
            }
            [] => None,
            _ => panic!("one open asks the host once"),
        }
    };
    let start = hirsel_rt_kernel::tasks::clock::monotonic_ns();
    let open = fixture("Link");
    let (n, packet) = ask(&mut relay, &mut client, &open).unwrap();
    let end = u64::from_le_bytes(packet[1..9].try_into().unwrap());
    assert!(
        (start..=hirsel_rt_kernel::tasks::clock::monotonic_ns()).contains(&(end - 2_500_000_000))
    );
    assert_eq!(
        packet,
        [
            &[exchange::LINK][..],
            &end.to_le_bytes(),
            &open[8 + 13..open.len() - 1]
        ]
        .concat()
    );
    let admit = |relay: &mut PlacesStream, n: u64, ticket: Option<u64>| {
        let scoped = relay.answered(&child, n, &[0], &mut Vec::new()).unwrap();
        assert_eq!(scoped.n, n);
        relay.direct(&child, n, ticket, &mut Vec::new());
        scoped
    };
    let scoped = admit(&mut relay, n, Some(1));
    assert_eq!((&scoped.birth[..], scoped.end), (&packet[9..50], end));
    assert!(
        relay
            .linked(&child, n, 2, &[0, 0], &mut Vec::new())
            .is_none()
    );
    assert!(
        relay
            .linked(&child, n, 1, &[0, 0], &mut Vec::new())
            .is_none()
    );
    assert_eq!(heard(&mut client), fixture("LinkPublic"));
    assert!(ask(&mut relay, &mut client, &link(fixture_id + 1, 9)).is_none());
    assert_eq!(heard(&mut client), answer(fixture_id + 1, &[4]));
    let hub_answers: [(u64, &[u8], u8); 5] = [
        (2, &[0, 1], 5),
        (3, &[24], 5),
        (4, &[20], 20),
        (5, &[0, 0], 5),
        (6, &[4], 4),
    ];
    for (k, reply, status) in hub_answers {
        let (n, _) = ask(&mut relay, &mut client, &link(fixture_id + k, 3)).unwrap();
        assert!(relay.answered(&child, n, reply, &mut Vec::new()).is_none());
        assert_eq!(heard(&mut client), answer(fixture_id + k, &[status]));
    }
    let (n, _) = ask(&mut relay, &mut client, &link(fixture_id + 7, 3)).unwrap();
    admit(&mut relay, n, None);
    assert_eq!(heard(&mut client), answer(fixture_id + 7, &[5]));
    for (k, reply, status) in [(8, &[3][..], 3), (9, &[4], 5), (10, &[0, 1, 7], 5)] {
        let (n, _) = ask(&mut relay, &mut client, &link(fixture_id + k, 3)).unwrap();
        admit(&mut relay, n, Some(k));
        assert!(relay.linked(&child, n, k, reply, &mut Vec::new()).is_none());
        assert_eq!(heard(&mut client), answer(fixture_id + k, &[status]));
    }
    let (cancelled, _) = ask(&mut relay, &mut client, &link(fixture_id + 11, 3)).unwrap();
    let cancel = Exchange {
        id: NonZeroU64::new(fixture_id + 11).unwrap(),
        message: Message::Cancel,
    };
    client.write_all(&cancel.encode().unwrap()).unwrap();
    relay.read(&child, &mut notices);
    assert_eq!(heard(&mut client), answer(fixture_id + 11, &[20]));
    let local = [&[0, 1][..], &7u64.to_le_bytes()].concat();
    assert!(
        relay
            .answered(&child, cancelled, &[0], &mut Vec::new())
            .is_none()
    );
    let (cancelled, _) = ask(&mut relay, &mut client, &link(fixture_id + 12, 3)).unwrap();
    admit(&mut relay, cancelled, Some(12));
    let cancel = Exchange {
        id: NonZeroU64::new(fixture_id + 12).unwrap(),
        message: Message::Cancel,
    };
    client.write_all(&cancel.encode().unwrap()).unwrap();
    relay.read(&child, &mut notices);
    assert_eq!(heard(&mut client), answer(fixture_id + 12, &[20]));
    assert!(
        relay
            .linked(&child, cancelled, 12, &local, &mut Vec::new())
            .is_none()
    );
    let (_, _) = ask(&mut relay, &mut client, &link(fixture_id + 13, 3)).unwrap();
    relay.expire(u64::MAX);
    assert_eq!(heard(&mut client), answer(fixture_id + 13, &[20]));
    let (directed, _) = ask(&mut relay, &mut client, &link(fixture_id + 14, 3)).unwrap();
    admit(&mut relay, directed, Some(14));
    let (_, _) = ask(&mut relay, &mut client, &link(fixture_id + 15, 3)).unwrap();
    relay.abandon();
    assert_eq!(heard(&mut client), answer(fixture_id + 15, &[5]));
    assert!(
        relay
            .linked(&child, directed, 14, &[3], &mut Vec::new())
            .is_none()
    );
    assert_eq!(heard(&mut client), answer(fixture_id + 14, &[3]));
    let (holder_client, mut holder) = stream(hirsel_launch::PlacesService {
        params: Vec::new(),
        called: Vec::new(),
        seed: false,
    });
    let (n, _) = ask(&mut relay, &mut client, &link(fixture_id + 16, 3)).unwrap();
    admit(&mut relay, n, Some(16));
    let local = relay
        .linked(&child, n, 16, &local, &mut Vec::new())
        .unwrap();
    let minted = holder.offer_link(7, false, exchange::LinkPolicy::AnyHostLink, LinkSource::Hub);
    client.set_nonblocking(true).unwrap();
    assert!(
        client.read(&mut [0]).is_err(),
        "the caller heard before the holder"
    );
    client.set_nonblocking(false).unwrap();
    let (offer, mut theirs) = heard_with_rights(&holder_client);
    assert_eq!(
        Exchange::decode(&offer[8..]).unwrap().message,
        Message::Offer {
            kind: exchange::LinkKind::Wire,
            carrier: exchange::Carrier::Tier1,
            registration: 7,
            source: LinkSource::Hub,
        }
    );
    relay.answer_link(&local, minted);
    relay.read(&child, &mut notices);
    let (reply, mut ours) = heard_with_rights(&client);
    assert_eq!(
        reply,
        answer(
            fixture_id + 16,
            &[&[0, 2][..], &7u64.to_le_bytes()].concat()
        )
    );
    let (mut theirs, mut ours) = (
        UnixStream::from(theirs.pop().unwrap()),
        UnixStream::from(ours.pop().unwrap()),
    );
    ours.write_all(b"hi").unwrap();
    let mut got = [0; 2];
    theirs.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"hi", "the two ends are one pair");
    let mut narrow = link(fixture_id + 17, 3);
    *narrow.last_mut().unwrap() = 1;
    let (n, _) = ask(&mut relay, &mut client, &narrow).unwrap();
    admit(&mut relay, n, Some(17));
    let local = relay
        .linked(
            &child,
            n,
            17,
            &[&[0, 1][..], &7u64.to_le_bytes()].concat(),
            &mut Vec::new(),
        )
        .unwrap();
    let birth = [b'c'; 41];
    assert_eq!(local.policy, exchange::LinkPolicy::SamePack);
    let minted = holder.offer_link(7, true, local.policy, LinkSource::Child(&birth));
    let Minted::Tier0(token) = minted else {
        panic!("a same-process holder gets a token")
    };
    let (offer, fds) = heard_with_rights(&holder_client);
    assert!(fds.is_empty());
    assert_eq!(
        Exchange::decode(&offer[8..]).unwrap().message,
        Message::Offer {
            kind: exchange::LinkKind::Wire,
            carrier: exchange::Carrier::Tier0(token),
            registration: 7,
            source: LinkSource::Child(&birth),
        }
    );
    relay.answer_link(&local, Minted::Tier0(token));
    relay.read(&child, &mut notices);
    let (reply, fds) = heard_with_rights(&client);
    assert!(fds.is_empty());
    assert_eq!(
        reply,
        answer(
            fixture_id + 17,
            &[&[0, 1][..], &7u64.to_le_bytes(), &token].concat()
        )
    );

    let mut moved = link(fixture_id + 18, 3);
    *moved.last_mut().unwrap() = 1;
    let (n, _) = ask(&mut relay, &mut client, &moved).unwrap();
    admit(&mut relay, n, Some(18));
    let local = relay
        .linked(
            &child,
            n,
            18,
            &[&[0, 1][..], &8u64.to_le_bytes()].concat(),
            &mut notices,
        )
        .unwrap();
    let minted = holder.offer_link(local.registration, false, local.policy, LinkSource::Hub);
    relay.answer_link(&local, minted);
    relay.read(&child, &mut notices);
    assert_eq!(heard(&mut client), answer(fixture_id + 18, &[0, 0]));
    assert_eq!(holder.last_offer, 2);
    holder_client.set_nonblocking(true).unwrap();
    assert_eq!(
        (&holder_client).read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    for (offset, status, expected) in [(19, 4, &[4][..]), (20, 0, &[0, 0][..])] {
        let mut public = link(fixture_id + offset, 3);
        *public.last_mut().unwrap() = 0;
        let (n, _) = ask(&mut relay, &mut client, &public).unwrap();
        assert!(relay.answered(&child, n, &[status], &mut notices).is_none());
        assert_eq!(heard(&mut client), answer(fixture_id + offset, expected));
    }
}

#[test]
fn withdrawing_holder_refuses_link_and_cutover_hands_new_registration() {
    use super::super::front::Fronts;
    use super::{ChildNotice, Conn, Event, Minted, PlacesStream, UNAVAILABLE};
    use crate::launcher::{
        ready::Readiness,
        session::{Child, Group, Role},
    };
    use hirsel_core_ids::launch::exchange::{self, Exchange, LinkSource, Message};
    use std::{
        io::{Read, Write},
        num::NonZeroU64,
        os::unix::net::UnixStream,
    };

    let poll = Readiness::new().unwrap();
    let stream = |grants| {
        let (client, server) = UnixStream::pair().unwrap();
        (
            client,
            PlacesStream::new(Conn::new(&poll, server).unwrap(), grants),
        )
    };
    let caller = Child {
        group: Group {
            name: "hub".into(),
            incarnation: 1,
        },
        role: Role::Serving(1),
    };
    let target_group = Group {
        name: format!("c{}", "b".repeat(40)),
        incarnation: 2,
    };
    let holder_old = Child {
        group: target_group.clone(),
        role: Role::Serving(1),
    };
    let holder_new = Child {
        group: target_group.clone(),
        role: Role::Serving(2),
    };

    let (mut caller_client, mut caller_stream) = stream(hirsel_launch::PlacesService {
        params: vec![(3, "items".into())],
        called: Vec::new(),
        seed: false,
    });
    let (mut holder_old_client, mut holder_old_stream) = stream(hirsel_launch::PlacesService {
        params: Vec::new(),
        called: Vec::new(),
        seed: false,
    });
    let (holder_new_client, mut holder_new_stream) = stream(hirsel_launch::PlacesService {
        params: Vec::new(),
        called: Vec::new(),
        seed: false,
    });

    let mut fronts = Fronts::default();

    let link_frame = |id: u64| {
        let birth = [b'c'; 41];
        let tail = [&3u64.to_le_bytes()[..], &[0; 16], &[0]].concat();
        Exchange {
            id: NonZeroU64::new(id).unwrap(),
            message: Message::Link {
                policy: exchange::LinkPolicy::AnyHostLink,
                timeout_ms: 2500,
                birth: &birth,
                base: b"ws://h/p",
                tail: &tail,
            },
        }
        .encode()
        .unwrap()
    };
    let answer_frame = |id: u64, reply: &[u8]| {
        Exchange {
            id: NonZeroU64::new(id).unwrap(),
            message: Message::Answer(reply),
        }
        .encode()
        .unwrap()
    };
    let mint = |fronts: &Fronts,
                old: &mut PlacesStream,
                new: &mut PlacesStream,
                registration: u64|
     -> Minted {
        let Some(holder) = fronts.holder(registration) else {
            return Minted::Refused(UNAVAILABLE);
        };
        if holder == &holder_old {
            old.offer_link(
                registration,
                false,
                exchange::LinkPolicy::AnyHostLink,
                LinkSource::Hub,
            )
        } else if holder == &holder_new {
            new.offer_link(
                registration,
                false,
                exchange::LinkPolicy::AnyHostLink,
                LinkSource::Hub,
            )
        } else {
            Minted::Refused(UNAVAILABLE)
        }
    };

    fronts.set_accepting(target_group.clone(), 7, holder_old.clone(), true);

    caller_client.write_all(&link_frame(1)).unwrap();
    let mut notices = Vec::new();
    caller_stream.read(&caller, &mut notices);
    let [ChildNotice::Event(Event::PlacesAsked(_, n1, _, _))] = &notices[..] else {
        panic!("first 0c must reach the host")
    };
    let n1 = *n1;
    notices.clear();

    let scoped1 = caller_stream
        .answered(&caller, n1, &[0], &mut Vec::new())
        .unwrap();
    assert_eq!(scoped1.n, n1);
    caller_stream.direct(&caller, n1, Some(101), &mut Vec::new());
    let local1 = caller_stream
        .linked(
            &caller,
            n1,
            101,
            &[&[0, 1][..], &7u64.to_le_bytes()].concat(),
            &mut Vec::new(),
        )
        .unwrap();
    let minted1 = mint(
        &fronts,
        &mut holder_old_stream,
        &mut holder_new_stream,
        local1.registration,
    );
    caller_stream.answer_link(&local1, minted1);
    caller_stream.read(&caller, &mut notices);

    let (reply1, fds1) = heard_with_rights(&caller_client);
    assert!(fds1.is_empty());
    assert_eq!(reply1, answer_frame(1, &[5]));

    holder_old_client.set_nonblocking(true).unwrap();
    assert_eq!(
        holder_old_client.read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "withdrawing holder must receive no 81 offer"
    );

    fronts.set_accepting(target_group, 8, holder_new.clone(), false);
    assert!(fronts.holder(7).is_none());
    assert_eq!(fronts.holder(8), Some(&holder_new));

    caller_client.write_all(&link_frame(2)).unwrap();
    caller_stream.read(&caller, &mut notices);
    let [ChildNotice::Event(Event::PlacesAsked(_, n2, _, _))] = &notices[..] else {
        panic!("second 0c must reach the host")
    };
    let n2 = *n2;

    let scoped2 = caller_stream
        .answered(&caller, n2, &[0], &mut Vec::new())
        .unwrap();
    assert_eq!(scoped2.n, n2);
    caller_stream.direct(&caller, n2, Some(102), &mut Vec::new());
    let local2 = caller_stream
        .linked(
            &caller,
            n2,
            102,
            &[&[0, 1][..], &8u64.to_le_bytes()].concat(),
            &mut Vec::new(),
        )
        .unwrap();
    let minted2 = mint(
        &fronts,
        &mut holder_old_stream,
        &mut holder_new_stream,
        local2.registration,
    );
    caller_stream.answer_link(&local2, minted2);
    caller_stream.read(&caller, &mut notices);

    let (offer2, offer_fds) = heard_with_rights(&holder_new_client);
    assert_eq!(offer_fds.len(), 1);
    assert_eq!(
        Exchange::decode(&offer2[8..]).unwrap().message,
        Message::Offer {
            kind: exchange::LinkKind::Wire,
            carrier: exchange::Carrier::Tier1,
            registration: 8,
            source: LinkSource::Hub,
        }
    );
    let (reply2, reply_fds) = heard_with_rights(&caller_client);
    assert_eq!(reply_fds.len(), 1);
    assert_eq!(
        reply2,
        answer_frame(2, &[&[0, 2][..], &8u64.to_le_bytes()].concat())
    );
    assert_eq!(
        holder_old_client.read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "old holder must still receive no 81 offer after cutover"
    );
}
