use super::*;
use remote_place::place::modules::runner::entries::{corpus_query, swift_events, swift_room};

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
                groups: vec![Group::Delta(90, None, Vec::new(), vec![event.clone()], Vec::new())],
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
        let complete = Group::Complete(wire, Vec::new(), Vec::new(), Vec::new());
        peer.received(Frame::Batch(
            1,
            Server::Holder,
            0,
            vec![complete],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            None,
        ))?;
        require(
            peer.page()?
                == Publication::Batch(PublishedBatch {
                    version: Some(1),
                    groups: vec![Group::Complete(90, Vec::new(), Vec::new(), Vec::new())],
                    fates: Vec::new(),
                }),
            "generated subscription was not established",
        )?;
        let delta = Group::Delta(wire, None, Vec::new(), vec![event.clone()], Vec::new());
        peer.received(Frame::Batch(
            2,
            Server::Holder,
            0,
            vec![delta],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            None,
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
    let complete = Group::Complete(wire, vec![3, 0, 0, 0], Vec::new(), Vec::new()); // Grant::Join
    peer.received(Frame::Batch(
        1,
        Server::Holder,
        0,
        vec![complete],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
        None,
    ))?;
    peer.page()?;
    let update = RoomUpdate {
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
    peer.received(Frame::Live(vec![Part::Complete(wire, Some(1), update.clone())]))?;
    require(
        peer.page()? == Publication::Room(vec![Part::Complete(90, Some(1), update)]),
        "generated Room did not publish valid state and message",
    )?;
    println!("PASS entry_validators_follow_the_entry_variant");
    Ok(())
}

pub(super) fn call_routes(file: &Path) -> Law {
    let routes = Json::read(file);
    let routes = routes.list();
    let entries: Vec<EntryValidation> = routes
        .iter()
        .enumerate()
        .map(|(slot, route)| {
            let recovery = match route.get("recovery").text() {
                None => None,
                Some("Recovered") => Some(Recovery::Recovered),
                Some("Unrecovered") => Some(Recovery::Unrecovered),
                Some("Participating") => Some(Recovery::Participating),
                Some(other) => panic!("unknown recovery mode {other}"),
            };
            let want = Want {
                identity: vec![slot as u8],
                args_fp: 1,
                result_fp: 2,
                recovery,
            };
            let granted = route.get("kind").text() == Some("granted");
            entry(
                want,
                if granted {
                    EntryRole::Granted
                } else {
                    EntryRole::Call
                },
            )
        })
        .collect();
    let mut peer = Peer::new(place_of(entries.clone()));
    peer.open()?;
    let mut stream_id: Option<StreamId> = None;
    for (slot, route) in routes.iter().enumerate() {
        let kind = route.get("kind").text().unwrap_or("");
        let id = vec![slot as u8];
        peer.host(HostCommand::Call(
            id.clone(),
            entries[slot].want.clone(),
            id.clone(),
            Some(1000),
            Vec::new(),
        ))?;
        let Some(Frame::Call(stream, local)) = peer.sends.pop() else {
            return Err(format!("missing call for {kind}"));
        };
        let sent = Frame::Call(stream.clone(), local.clone());
        let outcome = if route.get("reply").text() == Some("InDoubt") {
            Outcome::InDoubt
        } else {
            Outcome::Returned(id.clone())
        };
        let reply = match route.get("wire").text() {
            Some("CallItem") => {
                let [CallStart::StreamStart(n, item)] = stream.as_slice() else {
                    return Err(format!("{kind} must use CallItem"));
                };
                require(local.is_empty() && *n as usize == item.arg.len(), "invalid stored start")?;
                let stream_id = stream_id.get_or_insert_with(|| item.stream.clone());
                require(
                    item.slot == slot as u32
                        && item.stream == *stream_id
                        && Some(item.p) == route.get("position").u64()
                        && item.arg == id,
                    &format!("wrong stream, position or arguments for {kind}"),
                )?;
                let done = Done {
                    stream: item.stream.clone(),
                    p: item.p,
                    outcome: outcome.clone(),
                };
                Frame::Batch(1, Server::Holder, 0, Vec::new(), vec![done], Vec::new(), Vec::new(), None, None)
            }
            Some("LocalItem") => {
                let [CallStart::LocalStart(n, item)] = stream.as_slice() else {
                    return Err("missing LocalItem".into());
                };
                require(
                    local.is_empty() && *n as usize == item.arg.len() && item.slot == slot as u32 && item.arg == id,
                    "wrong local slot or arguments",
                )?;
                let done = LocalDone {
                    id: item.id,
                    outcome: outcome.clone(),
                };
                Frame::Batch(1, Server::Holder, 0, Vec::new(), Vec::new(), vec![done], Vec::new(), None, None)
            }
            _ => return Err("unknown wire list".into()),
        };
        if let Some(code) = route.get("loss").u32() {
            peer.input(StepInput::Lost(peer.attempt, code))?;
            let Publication::Gap(gap) = peer.page()? else {
                return Err("missing transport gap".into());
            };
            peer.open_with(true, config())?;
            if route.get("reconnect").text() == Some("LocallyUnknown") {
                let unknown = Fate {
                    intent: id,
                    outcome: FateOutcome::LocallyUnknown,
                };
                require(
                    gap.fates == [unknown] && peer.sends.is_empty(),
                    "granted call could run twice",
                )?;
                continue;
            }
            require(
                route.get("reconnect").text() == Some("resend")
                    && gap.fates.is_empty()
                    && peer.sends == [sent],
                "compute retry changed its identity, position or arguments",
            )?;
            peer.sends.clear();
        }
        peer.received(reply)?;
        let unit = peer.page()?;
        if route.get("end").text() == Some("Incompatible") {
            let rejected = PublishedEnd {
                reason: EndReason::Malformed,
                fates: vec![Fate {
                    intent: id,
                    outcome: FateOutcome::LocallyUnknown,
                }],
            };
            require(
                peer.state.is_ended() && unit == Publication::Ended(rejected),
                "wire InDoubt published a granted Fate",
            )?;
        } else {
            let Publication::Batch(batch) = unit else {
                return Err("missing call publication".into());
            };
            let fate = Fate {
                intent: id,
                outcome: FateOutcome::Runner(outcome, 1),
            };
            require(batch.fates == [fate], "wrong call fate")?;
        }
    }
    Ok(())
}
