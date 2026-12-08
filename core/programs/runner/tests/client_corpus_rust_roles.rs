use super::*;
use remote_place::place::runner::{corpus_query, swift_events, swift_room};

pub fn entry_validators_follow_the_entry_variant() -> Law {
    let place = remote_place::configuration();
    let event = GroupEvent {
        order: 0,
        payload: vec![65],
    };
    for (command, expected) in [
        (
            swift_events.query.command(&place, 90, &7),
            Publication::Batch(PublishedBatch {
                version: Some(2),
                groups: vec![Group::Delta(90, None, Vec::new(), vec![event.clone()])],
                fates: Vec::new(),
            }),
        ),
        (
            corpus_query.command(&place, 90, &7),
            Publication::Ended(PublishedEnd {
                reason: EndReason::Malformed,
                fates: Vec::new(),
            }),
        ),
    ] {
        let mut peer = Peer::new(place.clone());
        peer.open()?;
        peer.host(codec(command)?)?;
        let Some(Frame::Subscribe(wire, ..)) = peer.sends.last() else {
            return Err("generated subscription was not sent".into());
        };
        let wire = *wire;
        let complete = Group::Complete(wire, Vec::new(), Vec::new());
        peer.received(Frame::Batch(
            1,
            Server::Holder,
            0,
            vec![complete],
            Vec::new(),
            Vec::new(),
        ))?;
        require(
            peer.page()?
                == Publication::Batch(PublishedBatch {
                    version: Some(1),
                    groups: vec![Group::Complete(90, Vec::new(), Vec::new())],
                    fates: Vec::new(),
                }),
            "generated subscription was not established",
        )?;
        let delta = Group::Delta(wire, None, Vec::new(), vec![event.clone()]);
        peer.received(Frame::Batch(
            2,
            Server::Holder,
            0,
            vec![delta],
            Vec::new(),
            Vec::new(),
        ))?;
        require(
            peer.page()? == expected,
            "wrong publication for identical event bytes",
        )?;
        require(
            peer.host(HostCommand::Pull(budget()))? == Some(PullResult::Empty),
            "the offending batch or a duplicate event escaped validation",
        )?;
    }

    let room_command = codec(swift_room.query.command(&place, 90, &()))?;
    let mut peer = Peer::new(place);
    peer.open()?;
    peer.host(room_command)?;
    let Some(Frame::Subscribe(wire, ..)) = peer.sends.last() else {
        return Err("generated Room subscription was not sent".into());
    };
    let wire = *wire;
    let complete = Group::Complete(wire, vec![3, 0, 0, 0], Vec::new()); // Grant::Join
    peer.received(Frame::Batch(
        1,
        Server::Holder,
        0,
        vec![complete],
        Vec::new(),
        Vec::new(),
    ))?;
    peer.page()?;
    let part = Part {
        sub: wire,
        kind: PartKind::Complete(Some(1)),
        incarnation: (1, 0),
        revision: 1,
        snapshot: true,
        joined: vec![(
            1,
            Caller {
                issuer: 2,
                subject: vec![1],
            },
        )],
        states: vec![(1, Some(42u64.to_le_bytes().to_vec()))],
        msgs: vec![(1, false, 43u64.to_le_bytes().to_vec())],
        left: Vec::new(),
        gap: 0,
        lost: 0,
    };
    peer.received(Frame::Live(vec![part.clone()]))?;
    require(
        peer.page()? == Publication::Room(vec![Part { sub: 90, ..part }]),
        "generated Room did not publish valid state and message",
    )?;
    println!("PASS entry_validators_follow_the_entry_variant");
    Ok(())
}
