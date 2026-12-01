// The Rust conformance driver against a real Runner, through the frame adapter.
use super::*;

pub type Image = (Vec<u8>, BTreeMap<(u16, Vec<u8>), Vec<u8>>);

/// What a host keeps of a session: its images by handle and the last unit's events.
#[derive(Default)]
pub struct View {
    pub images: BTreeMap<u32, (Option<u64>, Image)>,
    pub events: Vec<Vec<u8>>,
    pub unit: Option<Publication>,
}

impl View {
    pub fn fold(&mut self, unit: Publication) {
        self.events.clear();
        match &unit {
            Publication::Batch(batch) => {
                for group in &batch.groups {
                    let (handle, rows) = match group {
                        Group::Complete(handle, value, rows) => {
                            self.images.insert(*handle, (batch.version, (value.clone(), BTreeMap::new())));
                            (handle, rows)
                        }
                        Group::Delta(handle, value, rows, events) => {
                            if let (Some(image), Some(value)) = (self.images.get_mut(handle), value) {
                                image.1.0 = value.clone();
                            }
                            self.events.extend(events.iter().map(|event| event.payload.clone()));
                            (handle, rows)
                        }
                    };
                    let Some(image) = self.images.get_mut(handle) else { continue };
                    image.0 = batch.version;
                    for row in rows {
                        let key = (row.slot, row.key.clone());
                        match &row.value {
                            Some(value) => drop(image.1.1.insert(key, value.clone())),
                            None => drop(image.1.1.remove(&key)),
                        }
                    }
                }
            }
            Publication::Gap(gap) => gap.handles.iter().for_each(|h| drop(self.images.remove(h))),
            Publication::Ended(end) => match &end.reason {
                EndReason::Subscription(handle, _) => drop(self.images.remove(handle)),
                _ => self.images.clear(),
            },
            Publication::Room(_) | Publication::Latest(..) => {}
        }
        self.unit = Some(unit);
    }

    pub fn first_row(&self, handle: u32) -> Option<&Vec<u8>> {
        self.images.get(&handle)?.1.1.values().next()
    }
}

pub struct Live {
    pub address: Address,
    pub place: PlaceConfiguration,
}

impl Live {
    pub fn session(&self, credential: &[u8]) -> Driver {
        Driver::websocket(self.place.clone(), self.address.clone(), Duration::from_secs(20))
            .expect("entropy")
            .credential(Some(credential.to_vec()))
    }
}

pub fn soon() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

pub fn submit(driver: &mut Driver, command: HostCommand) -> Law {
    driver.submit(command).map_err(|refusal| format!("command refused {refusal:?}"))
}

/// The next unit, released.
pub fn unit(driver: &mut Driver) -> Law<Publication> {
    match driver.next(&budget(), soon()) {
        PullResult::Page(page) => {
            driver.release(page.id);
            Ok(page.unit)
        }
        other => Err(format!("expected a page, pulled {other:?}; dial: {:?}", driver.dial_error())),
    }
}

pub fn advance(driver: &mut Driver, view: &mut View) -> Law {
    view.fold(unit(driver)?);
    Ok(())
}

pub type Emit = CallBinding<u64, Result<u64, ()>>;

pub fn live_feature(live: &Live, event: &EventBinding<u8, (), u8>, write: &Emit) -> Law {
    let place = &live.place;
    let mut oversized = live.session(&[65; 65]);
    let expected = Some(HandshakeRefusal::SubjectTooLong { limit: 64, actual: 65 });
    submit(&mut oversized, HostCommand::Open(config()))?;
    require(
        oversized.next(&budget(), soon()) == PullResult::Empty
            && oversized.state().handshake_refusal() == expected,
        "pre-Welcome refusal became a publication or lost its subject byte counts",
    )?;
    let _ = oversized.submit(HostCommand::Close);
    require(
        oversized.state().handshake_refusal() == expected,
        "Close replaced the handshake refusal",
    )?;
    println!("PASS typed pre-Welcome SubjectTooLong on open and pull");

    let mut denied = live.session(b"deny");
    submit(&mut denied, HostCommand::Open(config()))?;
    match unit(&mut denied)? {
        Publication::Ended(end) if end.reason == EndReason::Fenced => {}
        other => return Err(format!("Runner connect hook did not deny: {other:?}")),
    }
    println!("PASS Runner connect hook denial");

    let mut remote = live.session(b"allow");
    let mut view = View::default();
    submit(&mut remote, HostCommand::Open(config()))?;
    submit(&mut remote, codec(event.query.command(place, 90, &7))?)?;
    let PullResult::NeedBudget(required) = remote.next(&Budget { bytes: 0, work: 0 }, soon()) else {
        return Err("initial image did not report its pull cost".into());
    };
    let PullResult::Page(page) = remote.next(&required, soon()) else {
        return Err("the reported pull cost did not buy the initial image".into());
    };
    remote.release(page.id);
    view.fold(page.unit);
    require(
        view.images.contains_key(&90) && view.events.is_empty(),
        "initial complete did not decode its unit result or replayed events",
    )?;

    let id = vec![1];
    submit(&mut remote, codec(write.command(place, id.clone(), &9, 10_000))?)?;
    advance(&mut remote, &mut view)?;
    let Some(Publication::Batch(update)) = &view.unit else {
        return Err("Runner write did not publish its content and Fate".into());
    };
    let [Fate { intent, outcome: FateOutcome::Runner(Outcome::Returned(answer), _) }] = update.fates.as_slice()
    else {
        return Err("Runner write did not publish its content and Fate".into());
    };
    require(*intent == id && remote.state().pending().is_empty(), "pending survived its Fate")?;
    require(codec(write.result.decode(answer))? == Ok(9), "Runner write returned the wrong result")?;
    require(
        view.images[&90].0 == update.version && view.first_row(90) == Some(&codec(encode(&9u64))?),
        "Fate preceded its versioned image",
    )?;
    let events: Law<Vec<u8>> = view.events.iter().map(|e| codec(event.payload.decode(e))).collect();
    require(events? == [65, 65], "exact events lost order or multiplicity")?;

    submit(&mut remote, codec(event.query.command(place, 91, &8))?)?;
    let refused = EndReason::Subscription(91, Outcome::Refused(Refusal::NotAllowed));
    match unit(&mut remote)? {
        Publication::Ended(end) if end.reason == refused => {}
        other => return Err(format!("event admission did not deny the other topic: {other:?}")),
    }
    submit(&mut remote, HostCommand::Reconnect)?;
    // The gap is still queued, so the first driver's new attempt has not read Welcome or
    // subscribed. A different session commits two exact events during that gap.
    let mut writer = live.session(b"allow");
    submit(&mut writer, HostCommand::Open(config()))?;
    let missed = vec![2];
    submit(&mut writer, codec(write.command(place, missed.clone(), &11, 10_000))?)?;
    let Publication::Batch(writes) = unit(&mut writer)? else {
        return Err("second session did not commit during the gap".into());
    };
    let [Fate { intent, outcome: FateOutcome::Runner(Outcome::Returned(bytes), _) }] = writes.fates.as_slice()
    else {
        return Err("second session did not commit during the gap".into());
    };
    require(
        *intent == missed && codec(write.result.decode(bytes))? == Ok(11),
        "second session returned the wrong value",
    )?;
    submit(&mut writer, HostCommand::Close)?;

    advance(&mut remote, &mut view)?;
    match &view.unit {
        Some(Publication::Gap(gap)) if gap.handles == [90] && !view.images.contains_key(&90) => {}
        other => return Err(format!("transport gap preserved the old event image: {other:?}")),
    }
    advance(&mut remote, &mut view)?;
    require(
        view.first_row(90) == Some(&codec(encode(&11u64))?) && view.events.is_empty(),
        "reconnect did not repair without replaying missed events",
    )?;

    submit(&mut remote, HostCommand::Unsubscribe(90))?;
    submit(&mut remote, HostCommand::Close)?;
    advance(&mut remote, &mut view)?;
    match &view.unit {
        Some(Publication::Ended(end)) if end.reason == EndReason::Closed && view.images.is_empty() => {}
        other => return Err(format!("close did not publish a terminal unit: {other:?}")),
    }
    println!("PASS Runner allowance, exact events, reconnect gap, repair, close and budgeted pull");
    Ok(())
}

pub fn room_feature<V: hirsel_client::codec::Wire>(live: &Live, room: &RoomBinding<(), V, u64, u64>) -> Law {
    let join = || -> Law<Driver> {
        let mut session = live.session(b"allow");
        submit(&mut session, HostCommand::Open(config()))?;
        submit(&mut session, codec(room.query.command(&live.place, 1, &()))?)?;
        Ok(session)
    };
    fn parts(session: &mut Driver) -> Law<Vec<Part>> {
        loop {
            match unit(session)? {
                Publication::Room(parts) => return Ok(parts),
                Publication::Batch(_) => {}
                other => return Err(format!("Room ended before its next Part: {other:?}")),
            }
        }
    }
    fn seat(session: &mut Driver) -> Law<u32> {
        match parts(session)?.first().map(|part| &part.kind) {
            Some(PartKind::Complete(Some(me))) => Ok(*me),
            _ => Err("Room join did not return a seat".into()),
        }
    }
    let mut a = join()?;
    let seat_a = seat(&mut a)?;
    let mut b = join()?;
    let seat_b = seat(&mut b)?;
    let joined: Vec<u32> = parts(&mut a)?.iter().flat_map(|p| p.joined.iter().map(|j| j.0)).collect();
    require(seat_a != seat_b && joined == [seat_b], "Room joined seats")?;
    let mut c = join()?;
    let full = parts(&mut c)?;
    require(
        full.first().map(|p| &p.kind) == Some(&PartKind::Waiting(RoomFullReason::RoomSeats)),
        "Room at capacity",
    )?;
    submit(&mut c, HostCommand::Close)?;
    submit(&mut b, HostCommand::Set(1, Some(codec(room.state.encode(&513))?)))?;
    let set = parts(&mut a)?;
    let Some((peer, Some(value))) = set.iter().flat_map(|p| p.states.iter()).next() else {
        return Err("Room missing state".into());
    };
    require(*peer == seat_b && codec(room.state.decode(value))? == 513, "Room state")?;
    submit(&mut b, HostCommand::Send(1, Some(seat_a), codec(room.message.encode(&514))?))?;
    let message = parts(&mut a)?;
    let Some((from, direct, bytes)) = message.iter().flat_map(|p| p.msgs.iter()).next() else {
        return Err("Room missing message".into());
    };
    require(
        *from == seat_b && *direct && codec(room.message.decode(bytes))? == 514,
        "Room direct message",
    )?;
    submit(&mut b, HostCommand::Unsubscribe(1))?;
    let left: Vec<u32> = parts(&mut a)?.iter().flat_map(|p| p.left.clone()).collect();
    require(left == [seat_b], "Room departure")?;
    submit(&mut a, HostCommand::Unsubscribe(1))?;
    submit(&mut a, HostCommand::Close)?;
    submit(&mut b, HostCommand::Close)
}

/// The frame workload: one write and one image update per frame at `hz`, for `seconds`.
/// Prints the time each frame's driver work took, for the Verification lane's frame gate.
pub fn frames(live: &Live, event: &EventBinding<u8, (), u8>, write: &Emit, hz: u64, seconds: u64) -> Law {
    let mut session = live.session(b"allow");
    // The reserve holds every call in flight. A loaded Runner may answer a second late, so it
    // has room for more than the default.
    let reserve = Budget { bytes: 65_536, work: 2048 };
    submit(&mut session, HostCommand::Open(Open { reserve, ..config() }))?;
    submit(&mut session, codec(event.query.command(&live.place, 90, &7))?)?;
    unit(&mut session)?;
    let period = Duration::from_nanos(1_000_000_000 / hz);
    let (mut spent, mut settled, mut pages) = (Vec::new(), 0u64, 0u64);
    let start = Instant::now();
    for frame in 0..hz * seconds {
        let due = start + period * frame as u32;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let began = Instant::now();
        let id = codec(encode(&frame))?;
        submit(&mut session, codec(write.command(&live.place, id, &frame, 10_000))?)?;
        loop {
            match session.frame(&budget()) {
                PullResult::Page(page) => {
                    if let Publication::Batch(batch) = &page.unit {
                        settled += batch.fates.len() as u64;
                    }
                    pages += 1;
                    session.release(page.id);
                }
                PullResult::Empty => break,
                PullResult::NeedBudget(need) => return Err(format!("frame budget too small: {need:?}")),
            }
        }
        spent.push(began.elapsed());
        require(!session.state().is_ended(), "the session ended under the frame workload")?;
    }
    while settled < hz * seconds {
        match unit(&mut session)? {
            Publication::Batch(batch) => settled += batch.fates.len() as u64,
            other => return Err(format!("the frame workload lost a call: {other:?}")),
        }
    }
    spent.sort();
    let at = |q: f64| spent[((spent.len() - 1) as f64 * q) as usize].as_micros();
    let over = spent.iter().filter(|took| **took > period).count();
    println!(
        "frames hz={hz} frames={} calls_settled={settled} pages={pages} frame_work_us p50={} p99={} max={} budget_us={} over_budget={over}",
        spent.len(),
        at(0.5),
        at(0.99),
        at(1.0),
        period.as_micros(),
    );
    submit(&mut session, HostCommand::Close)
}

/// Asks the Place for `stream`'s latest completed position.
fn latest(session: &mut Driver, stream: &StreamId) -> Law<Option<(u64, Vec<u8>)>> {
    submit(session, HostCommand::Latest(stream.clone()))?;
    loop {
        match unit(session)? {
            Publication::Latest(answered, latest) if answered == *stream => return Ok(latest),
            Publication::Latest(other, _) => return Err(format!("Latest answered another stream {other:?}")),
            Publication::Batch(_) | Publication::Gap(_) => {}
            other => return Err(format!("Latest went unanswered: {other:?}")),
        }
    }
}

/// The one Fate of a call, as the Runner answered it.
fn answer(session: &mut Driver, id: Vec<u8>) -> Law<Outcome> {
    loop {
        let fates = match unit(session)? {
            Publication::Batch(batch) => batch.fates,
            Publication::Gap(gap) => gap.fates,
            other => return Err(format!("call went unanswered: {other:?}")),
        };
        if let Some(Fate { outcome: FateOutcome::Runner(outcome, _), .. }) = fates.into_iter().find(|f| f.intent == id) {
            return Ok(outcome);
        }
    }
}

/// CLIENT-SPEC §4 "Latest position": `Latest` reads what the Runner holds for a stream, and a
/// stream named at position q sends its next call at q. The oracle is the Runner's own answer:
/// a call at position 1 of a stream whose latest is 0 is admitted, where position 0 with other
/// arguments is a `RequestMismatch` and a fresh stream at 1 is `HistoryUnavailable`.
pub fn latest_and_named_stream(live: &Live, write: &Emit) -> Law {
    let place = &live.place;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e| e.to_string())?;
    let stream = StreamId { t: now.as_millis() as u64, n: u64::from(now.subsec_nanos()) | 1 << 40 };

    let mut first = live.session(b"allow");
    submit(&mut first, HostCommand::Open(config()))?;
    require(latest(&mut first, &stream)?.is_none(), "a stream nothing ran on has a latest position")?;
    first.state_mut().name_stream(stream.clone(), 0);
    submit(&mut first, codec(write.command(place, vec![1], &9, 10_000))?)?;
    require(
        matches!(answer(&mut first, vec![1])?, Outcome::Returned(_)),
        "the first call on a named stream was not applied",
    )?;
    let Some((0, digest)) = latest(&mut first, &stream)? else {
        return Err("the call at position 0 is not the stream's latest".into());
    };
    require(digest.len() == 32, "the request digest is not a SHA-256")?;
    submit(&mut first, HostCommand::Close)?;

    // A later process continues the stream at the position after the one the Place reports.
    let mut next = live.session(b"allow");
    submit(&mut next, HostCommand::Open(config()))?;
    let Some((q, _)) = latest(&mut next, &stream)? else {
        return Err("the stream lost its latest position".into());
    };
    next.state_mut().name_stream(stream.clone(), q + 1);
    submit(&mut next, codec(write.command(place, vec![2], &11, 10_000))?)?;
    let outcome = answer(&mut next, vec![2])?;
    require(
        matches!(outcome, Outcome::Returned(_)),
        &format!("the call named at position {} was not applied: {outcome:?}", q + 1),
    )?;
    require(
        latest(&mut next, &stream)?.map(|(p, _)| p) == Some(q + 1),
        "the continued call did not take the named position",
    )?;
    submit(&mut next, HostCommand::Close)?;
    println!("PASS Latest position and a named stream's start position");
    Ok(())
}
