// The Rust port's client conformance driver. core/tools/client_corpus.py --rust compiles it with
// the kernel and Place crates `hirsel sdk rust-remote` published, and runs the cases the
// TypeScript and Swift clients run.
use hirsel_client::bindings::{
    CallBinding, EntryRole, EntryValidation, EventBinding, PlaceConfiguration, RoomBinding,
    SlotValidation,
};
use hirsel_client::codec::{Codec, decode, encode};
use hirsel_client::frame::Driver;
use hirsel_client::kernel::{ClientState, HandshakeRefusal, Roster};
use hirsel_client::live::Address;
use hirsel_client::protocol::*;
use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

#[path = "client_corpus_rust_json.rs"]
mod json;
#[path = "client_corpus_rust_live.rs"]
mod live;
#[path = "client_corpus_rust_roles.rs"]
mod roles;
#[path = "client_corpus_rust_room.rs"]
mod room;
use json::*;
use live::*;
use room::*;

#[cfg(hirsel_tap)]
#[path = "client_tap_rust.rs"]
mod tap_laws;

type Law<T = ()> = Result<T, String>;

fn require(condition: bool, assertion: &str) -> Law {
    if condition { Ok(()) } else { Err(assertion.to_owned()) }
}

fn codec<T>(result: Result<T, hirsel_client::codec::CodecError>) -> Law<T> {
    result.map_err(|error| format!("codec: {error}"))
}

// ---------------------------------------------------------------------------
// The in-memory peer: a kernel whose effects the test answers.

const DIGEST: [u8; 2] = [37, 99];
const NOW: u64 = 1_369_353_600_000;

fn budget() -> Budget {
    Budget { bytes: 1_000_000, work: 10_000 }
}

fn config() -> Open {
    Open {
        required: vec![Capability::SessionMemory, Capability::Live],
        hard: budget(),
        reserve: Budget { bytes: 1024, work: 32 },
    }
}

fn anything(_: &[u8]) -> Result<(), hirsel_client::codec::CodecError> {
    Ok(())
}

fn entry(want: Want, role: EntryRole) -> EntryValidation {
    EntryValidation {
        want,
        arguments: anything,
        result: anything,
        slots: Vec::new(),
        role,
    }
}

fn place_of(entries: Vec<EntryValidation>) -> PlaceConfiguration {
    PlaceConfiguration {
        digest: DIGEST.to_vec(),
        target: "corpus".into(),
        allowance: 1_048_576,
        entries,
    }
}

fn memory_place() -> PlaceConfiguration {
    place_of(
        (0..12u8)
            .map(|index| {
                let kind = if index == 6 || index == 11 { EntryRole::Query } else { EntryRole::Call };
                let want = Want {
                    identity: vec![index],
                    args_fp: u64::from(index) * 2 + 1,
                    result_fp: u64::from(index) * 2 + 2,
                    recovery: matches!(kind, EntryRole::Call).then_some(Recovery::Recovered),
                };
                // The corpus records malformed arguments the Runner is expected to refuse.
                let mut entry = entry(want, kind);
                entry.slots = vec![SlotValidation {
                    key: |bytes| Codec::<u64>::key().check(bytes),
                    value: |bytes| Codec::<u64>::value().check(bytes),
                }];
                entry
            })
            .collect(),
    )
}

fn room_place() -> (Want, PlaceConfiguration) {
    let want = Want { identity: vec![1], args_fp: 1, result_fp: 2, recovery: None };
    let entry = entry(want.clone(), EntryRole::Room { state: anything, message: anything });
    (want, place_of(vec![entry]))
}

struct Peer {
    place: PlaceConfiguration,
    state: ClientState,
    attempt: u64,
    sends: Vec<Frame>,
    /// Corpus wire ID to host handle, corpus wire ID to the wire ID this kernel chose, and the
    /// arguments each corpus subscription carried.
    subscriptions: HashMap<u32, u32>,
    handles: HashMap<u32, u32>,
    arguments: HashMap<u32, Vec<u8>>,
    images: HashMap<u32, BTreeMap<Vec<u8>, Vec<u8>>>,
    calls: HashMap<(u64, u64), (CallItem, Vec<u8>)>,
    next_call: u64,
    now: u64,
    credential: Option<Vec<u8>>,
    asked: u32,
}

impl Peer {
    fn new(place: PlaceConfiguration) -> Self {
        Self {
            state: ClientState::new(place.clone(), 3799),
            place,
            attempt: 0,
            sends: Vec::new(),
            subscriptions: HashMap::new(),
            handles: HashMap::new(),
            arguments: HashMap::new(),
            images: HashMap::new(),
            calls: HashMap::new(),
            next_call: 1,
            now: NOW,
            credential: None,
            asked: 0,
        }
    }

    fn input(&mut self, value: StepInput) -> Law<Option<PullResult>> {
        self.arrived(value, 0)
    }

    fn arrived(&mut self, value: StepInput, arrival_us: u64) -> Law<Option<PullResult>> {
        let bytes = match &value {
            StepInput::Received(_, frame) => codec(encode(frame))?.len(),
            _ => 0,
        };
        let output = self.state.step_measured(value, bytes, arrival_us, true);
        if let Some(refusal) = output.refusal {
            return Err(format!("command refused {refusal:?}"));
        }
        for effect in output.effects {
            let done = match effect.request {
                DriverRequest::Credential => {
                    self.asked += 1;
                    Completion::Credential(self.credential.clone())
                }
                DriverRequest::Connect => {
                    self.attempt = effect.operation;
                    Completion::Done
                }
                DriverRequest::Send(frame) => {
                    self.sends.push(frame);
                    Completion::Done
                }
                DriverRequest::Hangup => Completion::Done,
                DriverRequest::Clock => Completion::Time(self.now),
                other => return Err(format!("unexpected memory effect {other:?}")),
            };
            self.input(StepInput::Completed(effect.operation, done))?;
        }
        Ok(output.pull)
    }

    fn host(&mut self, command: HostCommand) -> Law<Option<PullResult>> {
        self.input(StepInput::Host(command))
    }

    fn received(&mut self, frame: Frame) -> Law {
        self.input(StepInput::Received(self.attempt, frame)).map(drop)
    }

    fn hello(&mut self, reconnecting: bool, configuration: Open) -> Law {
        self.host(if reconnecting { HostCommand::Reconnect } else { HostCommand::Open(configuration) })?;
        let Some(Frame::Hello(wants, _, _)) = self.sends.first().cloned() else {
            return Err("Hello missing".into());
        };
        let expected: Vec<Want> = self.place.entries.iter().map(|e| e.want.clone()).collect();
        require(wants == expected, "Hello changed Want.recovery")?;
        self.sends.clear();
        Ok(())
    }

    fn open(&mut self) -> Law {
        self.open_with(false, config())
    }

    fn open_with(&mut self, reconnecting: bool, configuration: Open) -> Law {
        self.hello(reconnecting, configuration)?;
        let grant = CallCredit {
            calls: 100_000,
            byte_count: 10_000_000,
            share_calls: 256,
            share_bytes: 1_000_000,
        };
        let caller = Caller { issuer: 2, subject: vec![1] };
        self.received(Frame::Welcome(
            caller,
            self.attempt,
            grant,
            262_144,
            0,
            self.place.digest.clone(),
            self.place.target.clone(),
            self.place.allowance,
            NOW,
            100_000, StoreId { hi: 0, lo: 0 }, 0,
        ))?;
        for i in 0..self.place.entries.len() as u32 {
            self.received(Frame::Placed(Entry::Ready(if i == 11 { 0 } else { i })))?;
        }
        Ok(())
    }

    fn page(&mut self) -> Law<Publication> {
        let Some(PullResult::Page(page)) = self.host(HostCommand::Pull(budget()))? else {
            return Err("missing page".into());
        };
        self.host(HostCommand::Release(page.id))?;
        Ok(page.unit)
    }

    fn pending(&self) -> Vec<Vec<u8>> {
        self.state.pending().into_iter().map(|intent| intent.intent).collect()
    }

    fn call(&mut self, item: &CallItem) -> Law<(CallItem, Vec<u8>)> {
        let id = codec(encode(&self.next_call))?;
        self.next_call += 1;
        let want = self.place.entries[item.slot as usize].want.clone();
        self.host(HostCommand::Call(id.clone(), want, item.arg.clone(), Some(item.deadline_ms), Vec::new()))?;
        let sent = match self.sends.last() {
            Some(Frame::Call(items, local)) if local.is_empty() && !items.is_empty() => {
                items[items.len() - 1].clone()
            }
            _ => return Err("Call missing".into()),
        };
        require(
            sent.slot == item.slot && sent.deadline_ms == item.deadline_ms && sent.arg == item.arg,
            "Call changed its binding, argument or deadline",
        )?;
        self.calls.insert((item.stream.n, item.p), (sent.clone(), id.clone()));
        self.sends.clear();
        Ok((sent, id))
    }

    fn up(&mut self, frame: Frame) -> Law {
        match frame {
            Frame::Call(items, local) => {
                require(local.is_empty(), "the recorded case expected stored calls")?;
                for item in &items {
                    self.call(item)?;
                }
            }
            Frame::Subscribe(wire, slot, arg, cursor, _, _) => {
                let mut waiting: Vec<u32> = self.handles.keys().copied().collect();
                waiting.sort_unstable();
                let known = waiting.into_iter().find(|id| {
                    !self.subscriptions.contains_key(id) && self.arguments.get(id) == Some(&arg)
                });
                let handle = known.unwrap_or(wire);
                if known.is_none() {
                    let entry = &self.place.entries[if slot == 0 { 11 } else { slot as usize }];
                    let want = entry.want.clone();
                    self.host(HostCommand::Subscribe(handle, want, arg.clone()))?;
                }
                let Some(Frame::Subscribe(actual, placed, bytes, sent_cursor, _, _)) = self.sends.last()
                else {
                    return Err("Subscribe missing".into());
                };
                let actual = *actual;
                require(
                    *placed == slot && *bytes == arg && *sent_cursor == cursor,
                    "Subscribe changed its binding",
                )?;
                if let Some(previous) = self.handles.get(&handle) {
                    require(actual > *previous, "subscription ID reused")?;
                }
                if handle != wire {
                    self.handles.remove(&handle);
                }
                self.handles.insert(wire, actual);
                self.subscriptions.insert(wire, handle);
                self.arguments.insert(wire, arg);
                self.sends.clear();
            }
            Frame::Unsubscribe(wire) => {
                let handle = self.subscriptions.remove(&wire).ok_or("Unsubscribe of an unknown ID")?;
                self.host(HostCommand::Unsubscribe(handle))?;
                require(
                    self.sends.last() == Some(&Frame::Unsubscribe(self.handles[&wire])),
                    "Unsubscribe sent the host handle",
                )?;
                self.images.remove(&handle);
                self.handles.remove(&wire);
                self.arguments.remove(&wire);
                self.sends.clear();
            }
            other => return Err(format!("unexpected corpus input {other:?}")),
        }
        Ok(())
    }

    fn translated(&self, stored: Vec<Done>) -> Vec<Done> {
        stored
            .into_iter()
            .map(|done| {
                let (item, _) = &self.calls[&(done.stream.n, done.p)];
                Done { stream: item.stream.clone(), p: item.p, outcome: done.outcome }
            })
            .collect()
    }

    fn down(&mut self, frame: Frame, step: &Json) -> Law {
        let version = step.get("version").u64();
        let translated = match frame.clone() {
            Frame::Batch(version, _, _, groups, stored, local) => {
                let groups = groups
                    .into_iter()
                    .map(|group| match group {
                        Group::Complete(wire, value, rows) => {
                            Group::Complete(self.handles[&wire], value, rows)
                        }
                        Group::Delta(wire, value, rows, events) => {
                            Group::Delta(self.handles[&wire], value, rows, events)
                        }
                    })
                    .collect();
                Frame::Batch(version, Server::Holder, 0, groups, self.translated(stored), local)
            }
            Frame::Reset(version, _, _, stored, local) => {
                Frame::Reset(version, Server::Holder, 0, self.translated(stored), local)
            }
            Frame::Ended(wire, outcome) => Frame::Ended(self.handles[&wire], outcome),
            other => return Err(format!("unexpected corpus output {other:?}")),
        };
        self.received(translated)?;
        let unit = self.page()?;
        let fates = match (step.get("unit").text().unwrap_or(""), unit) {
            ("batch", Publication::Batch(batch)) => {
                require(batch.version == version, "wrong Batch version")?;
                let mut changed: HashMap<u32, bool> = HashMap::new();
                for group in &batch.groups {
                    let (handle, rows) = match group {
                        Group::Complete(id, _, writes) => {
                            changed.insert(*id, true);
                            self.images.insert(*id, BTreeMap::new());
                            (id, writes)
                        }
                        Group::Delta(id, _, writes, _) => {
                            changed.entry(*id).or_insert(false);
                            (id, writes)
                        }
                    };
                    if let Some(image) = self.images.get_mut(handle) {
                        for row in rows {
                            match &row.value {
                                Some(value) => drop(image.insert(row.key.clone(), value.clone())),
                                None => drop(image.remove(&row.key)),
                            }
                        }
                    }
                }
                let cuts = step.get("cuts").list();
                require(changed.len() == cuts.len(), "wrong set of changed handles")?;
                for cut in cuts {
                    let handle = self.subscriptions[&cut.get("sub").u32().unwrap()];
                    let image = self.images.get(&handle).ok_or("Cut names an absent image")?;
                    require(
                        changed.get(&handle) == Some(&(cut.get("complete") == &Json::Bool(true)))
                            && image.len() as u64 == cut.get("rows").u64().unwrap()
                            && Some(cut_digest(image).as_str()) == cut.get("digest").text(),
                        "image differs from Store Cut",
                    )?;
                }
                batch.fates
            }
            ("gap", Publication::Gap(gap)) => {
                self.subscriptions.clear();
                self.images.clear();
                gap.fates
            }
            ("ended", Publication::Ended(end)) => {
                let (EndReason::Subscription(handle, outcome), Frame::Ended(_, wire_outcome)) =
                    (&end.reason, &frame)
                else {
                    return Err("wrong terminal reason".into());
                };
                let sub = step.get("sub").u32().ok_or("ended step without sub")?;
                require(
                    Some(handle) == self.subscriptions.get(&sub) && outcome == wire_outcome,
                    "wrong subscription end",
                )?;
                self.images.remove(handle);
                end.fates
            }
            (_, unit) => return Err(format!("wrong unit {unit:?}")),
        };
        let expected = step.get("fates").list();
        require(fates.len() == expected.len(), "wrong Fate count")?;
        for (fate, expected) in fates.iter().zip(expected) {
            let key = (expected.get("n").u64().unwrap(), expected.get("p").u64().unwrap());
            let (_, id) = &self.calls[&key];
            let FateOutcome::Runner(outcome, delivered_at) = &fate.outcome else {
                return Err("wrong Fate kind".into());
            };
            require(
                fate.intent == *id
                    && expected.get("outcome").text() == Some(hex(&codec(encode(outcome))?).as_str())
                    && Some(*delivered_at) == version,
                "wrong Fate, outcome or delivery version",
            )?;
            require(!self.pending().contains(id), "Fate published before pending retired")?;
        }
        Ok(())
    }
}

fn cut_digest(image: &BTreeMap<Vec<u8>, Vec<u8>>) -> String {
    let mut data = Vec::new();
    for (key, value) in image {
        for field in [key, value] {
            data.extend_from_slice(&(field.len() as u32).to_be_bytes());
            data.extend_from_slice(field);
        }
    }
    hex(&sha256(&data))
}

fn replay(test: &Json) -> Law {
    let mut peers: HashMap<String, Peer> = HashMap::new();
    for step in test.get("steps").list() {
        let name = step.get("peer").text().ok_or("step without peer")?;
        if step.get("open") == &Json::Bool(true) {
            let peer = peers.entry(name.to_owned()).or_insert_with(|| Peer::new(memory_place()));
            peer.open_with(peer.state.is_offline(), config())?;
            continue;
        }
        let peer = peers.get_mut(name).ok_or("step for a peer that never opened")?;
        if let Some(code) = step.get("lose").u32() {
            peer.input(StepInput::Lost(peer.attempt, code))?;
            peer.page()?;
        } else if let Some(up) = step.get("up").text() {
            peer.up(codec(decode(&unhex(up)))?)?;
        } else if let Some(down) = step.get("down").text() {
            peer.down(codec(decode(&unhex(down)))?, step)?;
        }
    }
    Ok(())
}

fn malformed_and_budget() -> Law {
    let mut peer = Peer::new(memory_place());
    peer.open()?;
    let want = peer.place.entries[6].want.clone();
    peer.host(HostCommand::Subscribe(101, want.clone(), Vec::new()))?;
    peer.host(HostCommand::Subscribe(102, want.clone(), Vec::new()))?;
    let row = Row {
        slot: 0,
        key: unhex("000000010000000000000001"),
        value: Some(codec(encode(&1u64))?),
    };
    let good = Group::Complete(1, Vec::new(), vec![row.clone()]);
    let frame = Frame::Batch(1, Server::Holder, 0, vec![good.clone()], Vec::new(), Vec::new());
    let size = Budget { bytes: codec(encode(&frame))?.len() as u64, work: 2 };
    peer.received(frame)?;
    let short = Budget { bytes: size.bytes, work: 1 };
    // Bug: a pull that cannot afford the head consumes it, or a second ask changes the price.
    for _ in 0..2 {
        require(
            peer.host(HostCommand::Pull(short.clone()))? == Some(PullResult::NeedBudget(size.clone())),
            "budget did not preserve the exact head",
        )?;
    }
    let Some(PullResult::Page(page)) = peer.host(HostCommand::Pull(size.clone()))? else {
        return Err("a sufficient retry delivered nothing".into());
    };
    let delivered = PublishedBatch {
        version: Some(1),
        groups: vec![Group::Complete(101, Vec::new(), vec![row.clone()])],
        fates: Vec::new(),
    };
    require(
        page.unit == Publication::Batch(delivered),
        "sufficient budget changed the held unit or exposed a wire ID",
    )?;
    // Bug: the unit is delivered twice, or the session reads past a page its host still holds.
    require(
        peer.host(HostCommand::Pull(budget()))? == Some(PullResult::Empty),
        "a sufficient retry delivered the unit more than once",
    )?;
    require(!peer.state.can_receive(), "the session would read while its host holds a page")?;
    peer.host(HostCommand::Release(page.id))?;
    require(peer.state.can_receive(), "a released page still holds the session")?;

    let invalid = Group::Delta(2, None, Vec::new(), Vec::new());
    let original = CallItem {
        stream: StreamId { t: 0, n: 0 },
        p: 0,
        slot: 0,
        deadline_ms: 1000,
        trace: None,
        arg: Vec::new(),
    };
    let (sent, id) = peer.call(&original)?;
    let owed = vec![Fate { intent: id, outcome: FateOutcome::LocallyUnknown }];
    let done = Done { stream: sent.stream, p: sent.p, outcome: Outcome::Returned(Vec::new()) };
    peer.received(Frame::Batch(2, Server::Holder, 0, vec![good, invalid], vec![done], Vec::new()))?;
    require(
        peer.page()? == Publication::Ended(PublishedEnd { reason: EndReason::Malformed, fates: owed }),
        "late malformed group exposed a partial unit or its staged reply",
    )?;

    let mut limited = Peer::new(memory_place());
    let hard = Budget { bytes: 1_000_000, work: 2 };
    let open = Open {
        required: vec![Capability::SessionMemory],
        hard: hard.clone(),
        reserve: Budget { bytes: 1024, work: 1 },
    };
    limited.open_with(false, open)?;
    limited.host(HostCommand::Subscribe(101, want, Vec::new()))?;
    let big = Frame::Batch(
        1,
        Server::Holder, 0,
        vec![Group::Complete(1, Vec::new(), vec![row.clone(), row])],
        Vec::new(),
        Vec::new(),
    );
    let required = Budget { bytes: codec(encode(&big))?.len() as u64, work: 3 };
    limited.received(big)?;
    let capacity = CapacityEnd { required, hard, owed: Vec::new() };
    let end = PublishedEnd { reason: EndReason::Capacity(capacity), fates: Vec::new() };
    require(
        limited.page()? == Publication::Ended(end),
        "oversize head failed to publish a capacity end",
    )
}

fn call_routes(file: &Path) -> Law {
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
            let want = Want { identity: vec![slot as u8], args_fp: 1, result_fp: 2, recovery };
            let granted = route.get("kind").text() == Some("granted");
            entry(want, if granted { EntryRole::Granted } else { EntryRole::Call })
        })
        .collect();
    let mut peer = Peer::new(place_of(entries.clone()));
    peer.open()?;
    let mut stream_id: Option<StreamId> = None;
    for (slot, route) in routes.iter().enumerate() {
        let kind = route.get("kind").text().unwrap_or("");
        let id = vec![slot as u8];
        peer.host(HostCommand::Call(id.clone(), entries[slot].want.clone(), id.clone(), Some(1000), Vec::new()))?;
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
                let [item] = stream.as_slice() else {
                    return Err(format!("{kind} must use CallItem"));
                };
                require(local.is_empty(), "a stored call carried a local item")?;
                let stream_id = stream_id.get_or_insert_with(|| item.stream.clone());
                require(
                    item.slot == slot as u32
                        && item.stream == *stream_id
                        && Some(item.p) == route.get("position").u64()
                        && item.arg == id,
                    &format!("wrong stream, position or arguments for {kind}"),
                )?;
                let done = Done { stream: item.stream.clone(), p: item.p, outcome: outcome.clone() };
                Frame::Batch(1, Server::Holder, 0, Vec::new(), vec![done], Vec::new())
            }
            Some("LocalItem") => {
                let [item] = local.as_slice() else {
                    return Err("missing LocalItem".into());
                };
                require(
                    stream.is_empty() && item.slot == slot as u32 && item.arg == id,
                    "wrong local slot or arguments",
                )?;
                let done = LocalDone { id: item.id, outcome: outcome.clone() };
                Frame::Batch(1, Server::Holder, 0, Vec::new(), Vec::new(), vec![done])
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
                let unknown = Fate { intent: id, outcome: FateOutcome::LocallyUnknown };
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
                fates: vec![Fate { intent: id, outcome: FateOutcome::LocallyUnknown }],
            };
            require(
                peer.state.is_ended() && unit == Publication::Ended(rejected),
                "wire InDoubt published a granted Fate",
            )?;
        } else {
            let Publication::Batch(batch) = unit else {
                return Err("missing call publication".into());
            };
            let fate = Fate { intent: id, outcome: FateOutcome::Runner(outcome, 1) };
            require(batch.fates == [fate], "wrong call fate")?;
        }
    }
    Ok(())
}

fn five() -> Law<CallItem> {
    Ok(CallItem {
        stream: StreamId { t: 0, n: 0 },
        p: 0,
        slot: 0,
        deadline_ms: 1000,
        trace: None,
        arg: codec(encode(&5u64))?,
    })
}

fn crash_at_send() -> Law {
    let mut peer = Peer::new(memory_place());
    peer.open()?;
    let item = five()?;
    let (original, id) = peer.call(&item)?;
    peer.input(StepInput::Lost(peer.attempt, 1006))?;
    peer.page()?;
    peer.host(HostCommand::Detach(id.clone()))?;
    require(peer.pending() == [id.clone()], "detach forgot a potentially executed request")?;
    peer.open_with(true, config())?;
    require(
        peer.sends == [Frame::Call(vec![original.clone()], Vec::new())],
        "same-process retry changed the send identity",
    )?;
    let returned = Outcome::Returned(item.arg.clone());
    let done = Done { stream: original.stream.clone(), p: original.p, outcome: returned.clone() };
    peer.received(Frame::Batch(8, Server::Holder, 0, Vec::new(), vec![done], Vec::new()))?;
    let settled = PublishedBatch {
        version: Some(8),
        groups: Vec::new(),
        fates: vec![Fate { intent: id, outcome: FateOutcome::Runner(returned, 8) }],
    };
    require(
        peer.page()? == Publication::Batch(settled),
        "stored reply did not settle the original intent",
    )?;
    let mut fresh = ClientState::new(memory_place(), 3800);
    let required = Open { required: vec![Capability::CrashDurable], ..config() };
    let output = fresh.step(StepInput::Host(HostCommand::Open(required)));
    require(
        output.refusal == Some(EndReason::CapabilityUnavailable(Capability::CrashDurable))
            && output.effects.is_empty(),
        "process restart offered recovery the Rust profile cannot supply",
    )?;

    peer.now += 100_001;
    let (renewed, _) = peer.call(&item)?;
    require(
        renewed.stream.t == peer.now && renewed.p == 0,
        "new work reused a stream past the retention window",
    )?;

    let mut expired = Peer::new(memory_place());
    expired.open()?;
    let (old, lost_id) = expired.call(&item)?;
    expired.input(StepInput::Lost(expired.attempt, 1006))?;
    expired.page()?;
    expired.open_with(true, config())?;
    let refused = Outcome::Refused(Refusal::HistoryUnavailable);
    let done = Done { stream: old.stream, p: old.p, outcome: refused };
    expired.received(Frame::Batch(8, Server::Holder, 0, Vec::new(), vec![done], Vec::new()))?;
    let unknown = PublishedBatch {
        version: Some(8),
        groups: Vec::new(),
        fates: vec![Fate { intent: lost_id, outcome: FateOutcome::LocallyUnknown }],
    };
    require(
        expired.page()? == Publication::Batch(unknown),
        "expired retry reported a refusal as the original call's outcome",
    )
}

fn crashed_process() -> Law {
    let program = std::env::args().next().ok_or("no program name")?;
    let child = std::process::Command::new(program)
        .arg("--crash-at-send")
        .output()
        .map_err(|e| e.to_string())?;
    require(
        child.status.code() == Some(86) && child.stdout == b"sent",
        "process did not exit with an unsettled Send",
    )?;
    // The supervising host knows the child accepted a Send, but has no recorded reply or
    // recoverable identity, so the interrupted submission has an unknown outcome.
    let restarted = ClientState::new(memory_place(), 3801);
    require(restarted.pending().is_empty(), "process restart exposed volatile intent")
}

fn exit_at_send() -> Law {
    let mut peer = Peer::new(memory_place());
    peer.open()?;
    peer.call(&five()?)?;
    require(peer.pending().len() == 1, "the child retired the unsatisfied intent")?;
    let mut out = std::io::stdout();
    out.write_all(b"sent").and_then(|()| out.flush()).map_err(|e| e.to_string())?;
    std::process::exit(86)
}

fn close_loss(file: &Path) -> Law {
    for test in Json::read(file).list() {
        let name = test.get("name").text().unwrap_or("");
        let mut peer = Peer::new(memory_place());
        // The driver sends the credential with each upgrade, so the kernel asks for it once per
        // attempt and no frame carries it (RUNNER-SPEC "Upgrade credential").
        peer.credential = Some(vec![17, 21]);
        peer.hello(false, config())?;
        require(peer.asked == 1, &format!("{name}: the open did not ask for one credential"))?;
        let code = test.get("transportCode").u32().ok_or("close case without a code")?;
        peer.input(StepInput::Lost(peer.attempt, code))?;
        require(
            peer.state.is_offline() && peer.state.last_close_code() == test.get("peerCode").u32(),
            &format!("{name}: wrong offline state or peer close code"),
        )?;
        peer.page()?;
        peer.hello(true, config())?;
        require(peer.asked == 2, &format!("{name}: the retry did not ask for a fresh credential"))?;
        println!("PASS {name}");
    }
    Ok(())
}

fn run(args: &[String]) -> Law {
    if args.get(1).map(String::as_str) == Some("--crash-at-send") {
        return exit_at_send();
    }
    let live = |url: &str| -> Law<Live> {
        let address = Address::parse(url).ok_or("expected a ws:// URL")?;
        Ok(Live { address, place: remote_place::configuration() })
    };
    let (events, emit, room) = (
        &remote_place::place::runner::swift_events,
        &remote_place::place::runner::swift_emit,
        &remote_place::place::runner::swift_room,
    );
    if args.get(1).map(String::as_str) == Some("--frames") {
        let number = |at: usize| args.get(at).and_then(|n| n.parse().ok()).ok_or("--frames HZ SECONDS URL");
        return frames(&live(args.get(4).ok_or("--frames HZ SECONDS URL")?)?, events, emit, number(2)?, number(3)?);
    }
    let corpus = Path::new(args.get(1).ok_or("usage: corpus CORPUS DIGEST [URL]")?);
    require(
        CLIENT_CONTRACT_DIGEST == args.get(2).map(String::as_str),
        "Rust contract digest did not match the independent corpus",
    )?;
    let other: PlaceConfiguration = second_place::configuration();
    require(
        other.digest == remote_place::configuration().digest,
        "Place bindings did not share one kernel",
    )?;
    for test in Json::read(corpus).get("cases").list() {
        let name = test.get("name").text().unwrap_or("");
        replay(test).map_err(|error| format!("{name}: {error}"))?;
        println!("PASS {name}");
    }
    roles::entry_validators_follow_the_entry_variant()?;
    let beside = |name: &str| corpus.with_file_name(name);
    close_loss(&beside("client-close-loss.json"))?;
    malformed_and_budget()?;
    println!("PASS malformed_peers and budgeted_pull");
    call_routes(&beside("client-call-routes.json"))?;
    println!("PASS compute, granted, recovered, unrecovered and participating call routes");
    crash_at_send()?;
    crashed_process()?;
    println!("PASS crash_at_send memory profile");
    room_grant_transitions(&beside("client-room-grants.json"))?;
    println!("PASS room_grant_transitions");
    room_full(&beside("client-room-full.json"))?;
    println!("PASS room_full");
    room_send_credit()?;
    println!("PASS room_send_credit");
    room_playout(&beside("client-room-playout.json"))?;
    println!("PASS room_playout");
    if let Some(url) = args.get(3) {
        let live = live(url)?;
        live_feature(&live, events, emit)?;
        latest_and_named_stream(&live, emit)?;
        #[cfg(hirsel_tap)]
        tap_laws::tap_laws(&live, events, emit)?;
        room_feature(&live, room)?;
        println!("PASS Room seats, capacity, state, direct message and departure");
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Err(failure) = run(&args) {
        eprintln!("FAIL {failure}");
        std::process::exit(1);
    }
}
