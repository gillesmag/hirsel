// The Room cases of the Rust conformance driver, against the in-memory peer.
use super::*;

pub fn room_image(image: &Json, sub: u32) -> Frame {
    let caller = Caller { issuer: 2, subject: vec![1] };
    Frame::Live(vec![Part {
        sub,
        kind: PartKind::Complete(image.get("seat").u32()),
        incarnation: (1, 0),
        revision: image.get("revision").u64().unwrap(),
        snapshot: true,
        joined: image.get("peers").list().iter().map(|p| (p.u32().unwrap(), caller.clone())).collect(),
        states: Vec::new(),
        msgs: Vec::new(),
        left: Vec::new(),
        gap: 0,
        lost: 0,
    }])
}

pub fn assert_roster(
    expected: &Json,
    roster: Option<&Roster>,
    seat_changes: &[(Option<u32>, Option<u32>)],
    context: &str,
) -> Law {
    let revision = expected.get("revision").u64();
    let on_seat: Vec<(Option<u32>, Option<u32>)> = expected
        .get("onSeat")
        .list()
        .iter()
        .map(|pair| (pair.list()[0].u32(), pair.list()[1].u32()))
        .collect();
    require(
        roster.and_then(|r| r.seat) == expected.get("self").u32()
            && roster.map_or(0, |r| r.members.len() as u64) == expected.get("peers").u64().unwrap()
            && roster.and_then(|r| r.snapshot_revision) == revision
            && seat_changes == on_seat,
        &format!("{context}: wrong seat, roster, revision or seat transition"),
    )?;
    match (revision, roster) {
        (None, roster) => require(roster.is_none(), &format!("{context}: stale incarnation")),
        (Some(_), roster) => require(
            roster.map(|r| r.incarnation) == Some((1, 0)),
            &format!("{context}: wrong incarnation"),
        ),
    }
}

pub fn grant_bytes(name: &Json) -> Vec<u8> {
    let tag = ["Denied", "Watch", "Spoke", "Join"]
        .iter()
        .position(|grant| name.text() == Some(grant))
        .expect("unknown Grant");
    vec![tag as u8, 0, 0, 0]
}

/// Opens a Room subscription with handle 90 and returns its wire ID.
pub fn room_subscribe(peer: &mut Peer, want: &Want) -> Law<u32> {
    peer.open()?;
    peer.host(HostCommand::Subscribe(90, want.clone(), Vec::new()))?;
    match peer.sends.last() {
        Some(Frame::Subscribe(wire, ..)) => Ok(*wire),
        _ => Err("Subscribe missing".into()),
    }
}

pub fn room_grant_transitions(file: &Path) -> Law {
    let (want, place) = room_place();
    for test in Json::read(file).list() {
        let (from, to) = (grant_bytes(test.get("from")), grant_bytes(test.get("to")));
        let name = format!("{:?} to {:?}", test.get("from").text(), test.get("to").text());
        let mut peer = Peer::new(place.clone());
        let wire = room_subscribe(&mut peer, &want)?;
        let granted = Group::Complete(wire, from, Vec::new());
        peer.received(Frame::Batch(1, vec![granted], Vec::new(), Vec::new()))?;
        peer.page()?;
        if test.get("initial") != &Json::Null {
            peer.received(room_image(test.get("initial"), wire))?;
            let Publication::Room(_) = peer.page()? else {
                return Err("initial roster missing".into());
            };
        }
        let seat = |peer: &Peer| peer.state.room_roster(90).and_then(|r| r.seat);
        let initial_seat = seat(&peer);
        let changed = Group::Delta(wire, Some(to.clone()), Vec::new(), Vec::new());
        peer.received(Frame::Batch(2, vec![changed], Vec::new(), Vec::new()))?;
        let delivered = vec![Group::Delta(90, Some(to), Vec::new(), Vec::new())];
        match peer.page()? {
            Publication::Batch(batch) if batch.groups == delivered => {}
            _ => return Err("grant Batch missing".into()),
        }
        let at_batch = seat(&peer);
        let mut seat_changes = Vec::new();
        if initial_seat != at_batch {
            seat_changes.push((at_batch, initial_seat));
        }
        assert_roster(test.get("batchState"), peer.state.room_roster(90), &seat_changes, &format!("{name} at Batch"))?;
        if test.get("part") != &Json::Null {
            peer.received(room_image(test.get("part"), wire))?;
            let Publication::Room(_) = peer.page()? else {
                return Err(format!("{name} roster missing"));
            };
        }
        let after = seat(&peer);
        if at_batch != after {
            seat_changes.push((after, at_batch));
        }
        assert_roster(test.get("after"), peer.state.room_roster(90), &seat_changes, &format!("{name} after Live"))?;
        require(
            peer.sends == [Frame::Subscribe(wire, 0, Vec::new(), None)],
            &format!("{name} changed its room subscription"),
        )?;
    }
    Ok(())
}

pub fn empty_part(sub: u32, kind: PartKind) -> Part {
    Part {
        sub,
        kind,
        incarnation: (0, 0),
        revision: 0,
        snapshot: false,
        joined: Vec::new(),
        states: Vec::new(),
        msgs: Vec::new(),
        left: Vec::new(),
        gap: 0,
        lost: 0,
    }
}

pub fn room_full(file: &Path) -> Law {
    let (want, place) = room_place();
    for test in Json::read(file).list() {
        let reason = test.get("reason").text().unwrap_or("");
        let mut peer = Peer::new(place.clone());
        let wire = room_subscribe(&mut peer, &want)?;
        let kind = codec(decode::<PartKind>(&unhex(test.get("kind").text().unwrap_or(""))))?;
        peer.received(Frame::Live(vec![empty_part(wire, kind)]))?;
        match peer.page()? {
            Publication::Room(parts) => match parts.as_slice() {
                [Part { kind: PartKind::Waiting(waiting), .. }] if format!("{waiting:?}") == reason => {}
                _ => return Err(reason.to_owned()),
            },
            _ => return Err(reason.to_owned()),
        }
    }
    Ok(())
}

pub fn room_playout(file: &Path) -> Law {
    let (want, place) = room_place();
    for test in Json::read(file).list() {
        let name = test.get("name").text().unwrap_or("");
        let mismatch = || format!("room playout trace {name}");
        let mut peer = Peer::new(place.clone());
        let wire = room_subscribe(&mut peer, &want)?;
        let (rate, floor) = (test.get("rate").u32().unwrap(), test.get("minDelayUs").u32().unwrap());
        codec(peer.state.playout(90, &want, rate, floor, 7, |state| state.first().map(|b| u32::from(*b))))?;
        let initial = Json::Object(vec![
            ("seat".into(), Json::Number("1".into())),
            ("peers".into(), Json::List(vec![Json::Number("1".into())])),
            ("revision".into(), Json::Number("1".into())),
        ]);
        peer.received(room_image(&initial, wire))?;
        peer.page()?;
        let delta = |tick: Option<u8>, left: Vec<u32>| {
            let mut part = empty_part(wire, PartKind::Delta);
            part.incarnation = (1, 0);
            part.revision = 1;
            part.snapshot = true;
            part.states = tick.map(|t| (1, Some(vec![t, 255 - t]))).into_iter().collect();
            part.left = left;
            Frame::Live(vec![part])
        };
        let arrivals = test.get("arrivals").list();
        let mut at = 0;
        for row in test.get("samples").list() {
            let row: Vec<f64> = row.list().iter().map(Json::f64).collect();
            while at < arrivals.len() && arrivals[at].list()[1].f64() <= row[0] {
                let (tick, us) = (arrivals[at].list()[0].u32().unwrap(), arrivals[at].list()[1].u64().unwrap());
                peer.arrived(StepInput::Received(peer.attempt, delta(Some(tick as u8), Vec::new())), us)?;
                peer.page()?;
                at += 1;
            }
            let (before, after) = (row[1] as u8, row[2] as u8);
            let sample = peer.state.room_sample(90, 7, 1, row[0] as u64).ok_or_else(mismatch)?;
            require(
                *sample.before == [before, 255 - before]
                    && *sample.after == [after, 255 - after]
                    && sample.fraction == row[3]
                    && sample.past_us == row[4] as u64
                    && sample.stale == (row[5] == 1.0),
                &mismatch(),
            )?;
        }
        if test.get("leave") == &Json::Bool(true) {
            peer.received(delta(None, vec![1]))?;
            peer.page()?;
            require(peer.state.room_sample(90, 7, 1, 0).is_none(), &mismatch())?;
        }
    }
    Ok(())
}
