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
    let bound_slot = frame(&[&[9], &slot, &0u32.to_le_bytes(), &word]);
    let begin = |param: &[u8]| frame(&[&[129], &tag_size, b"birth", &word, param, &word, &word]);
    for refused in [
        frame(&[&[4], &word, &word]),
        raw,
        bound_slot,
        grant(&missing),
        begin(&missing),
    ] {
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
    for (i, approved) in [grant(&slot), begin(&slot)].into_iter().enumerate() {
        client
            .write_all(&(approved.len() as u64).to_le_bytes())
            .unwrap();
        client.write_all(&approved).unwrap();
        relay.read(&child, &mut events);
        let number = 5 + i as u64;
        assert!(
            matches!(events.as_slice(), [ChildNotice::Event(Event::PlacesAsked(c, n, name, actual))]
            if c == &child && *n == number && name == "books" && actual == &approved)
        );
        events.clear();
        relay.answered(&child, number, &[10], &mut events);
    }
}

#[test]
fn only_a_serving_called_slot_relays_one_deadline_and_one_answer() {
    use super::{ChildNotice, Conn, Event, PlacesStream};
    use crate::launcher::ready::Readiness;
    use crate::launcher::session::{Child, Group, Role};
    use std::{
        io::{Read, Write},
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
            called: vec![(2, "sessions".into())],
            seed: false,
        },
    );
    let mut notices = Vec::new();
    let send = |client: &mut UnixStream, body: &[u8]| {
        client
            .write_all(&(body.len() as u64).to_le_bytes())
            .unwrap();
        client.write_all(body).unwrap();
    };
    let answer = |client: &mut UnixStream, payload: &[u8]| {
        let mut size = [0; 8];
        client.read_exact(&mut size).unwrap();
        assert_eq!(u64::from_le_bytes(size), payload.len() as u64);
        let mut body = vec![0; payload.len()];
        client.read_exact(&mut body).unwrap();
        assert_eq!(body, payload);
    };
    let slot = 2u64.to_le_bytes();
    let mut call = frame(&[
        &[9],
        &slot,
        &10_000u32.to_le_bytes(),
        &1u64.to_le_bytes(),
        b"B",
    ]);
    for (role, body, tag) in [
        (Role::Install(23), call.clone(), 4),
        (child.role, vec![4], 4),
        (
            child.role,
            frame(&[
                &[1],
                &0u64.to_le_bytes(),
                &0u64.to_le_bytes(),
                &slot,
                &[0; 16],
            ]),
            4,
        ),
        (child.role, frame(&[&call, b"forged"]), 22),
    ] {
        send(&mut client, &body);
        relay.read(
            &Child {
                role,
                ..child.clone()
            },
            &mut notices,
        );
        answer(&mut client, &[tag]);
        assert!(notices.is_empty());
    }
    let start = hirsel_rt_kernel::tasks::clock::monotonic_ns();
    send(&mut client, &call);
    relay.read(&child, &mut notices);
    let [ChildNotice::Event(Event::PlacesAsked(c, n, param, body))] = &notices[..] else {
        panic!("missing attributed call")
    };
    assert_eq!(c, &child);
    assert_eq!(param, "sessions");
    let end = u64::from_le_bytes(body[9..17].try_into().unwrap());
    assert!(
        (start..=hirsel_rt_kernel::tasks::clock::monotonic_ns()).contains(&(end - 10_000_000_000))
    );
    assert_eq!(&body[17..], &call[13..]);
    let old = *n;
    relay.abandon();
    answer(&mut client, &[24]);
    notices.clear();
    // Reuse the slot in the replacement session. The old answer has no owner here.
    *call.last_mut().unwrap() = b'C';
    send(&mut client, &call);
    relay.read(&child, &mut notices);
    let [ChildNotice::Event(Event::PlacesAsked(_, fresh, _, _))] = &notices[..] else {
        panic!("missing replacement call")
    };
    let fresh = *fresh;
    assert!(fresh > old);
    relay.answered(&child, old, &[0, b'B'], &mut Vec::new());
    relay.answered(&child, fresh, &[0, b'C'], &mut Vec::new());
    answer(&mut client, &[0, b'C']);
}

/// The launcher finds the position where the client's encoder put it, after a request
/// of each kind, and refuses a frame cut inside a field.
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
