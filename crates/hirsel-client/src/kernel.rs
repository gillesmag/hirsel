//! The client step (CLIENT-SPEC sections 2 to 6): one session's state, advanced by host
//! commands, received frames, losses and completions, answering with effects for a driver.
//!
//! This is the session-memory profile. Nothing here reads a clock, a socket or storage.
use crate::bindings::{EntryRole, PlaceConfiguration};
use crate::codec::{CodecError, encode};
use crate::lanes::Lane;
use crate::playout::{RoomPlayback, RoomSample, Tick};
use crate::protocol::{
    Budget, CallCredit, CallItem, Caller, Capability, CapacityEnd, Completion, DriverRequest,
    EndReason, Entry, Fate, FateOutcome, Frame, Group, HostCommand, IntentPhase, LocalItem, Open,
    Outcome, Page, Part, PartKind, PendingIntent, Publication, PublishedBatch, PublishedEnd,
    PublishedGap, PullResult, Recovery, Refusal, StepEffect, StepInput, StepOutput, StoreId,
    StorePosition, StreamId, Want, WindowWant,
};
use std::collections::VecDeque;

#[path = "traffic.rs"]
mod traffic;

const FRAME_HEADER: u64 = 12;
/// Units and held pages have room for this many before the session's first allocation after
/// open; a host that declares more work than this grows them once.
const PAGE_SLOTS: usize = 4096;

/// How long a driver waits before it dials again, and when a connection counts as stable.
pub const INITIAL_BACKOFF_MS: u64 = 100;
pub const MAX_BACKOFF_MS: u64 = 10_000;
pub const STABLE_MS: u64 = 30_000;

pub fn next_backoff(ms: u64) -> u64 {
    ms.saturating_mul(2).min(MAX_BACKOFF_MS)
}

#[derive(Clone, Copy, Default)]
struct Size {
    bytes: u64,
    work: u64,
}

impl Size {
    fn of(budget: &Budget) -> Self {
        Self {
            bytes: budget.bytes,
            work: budget.work,
        }
    }

    fn budget(self) -> Budget {
        Budget {
            bytes: self.bytes,
            work: self.work,
        }
    }

    fn fits(self, limit: Self) -> bool {
        self.bytes <= limit.bytes && self.work <= limit.work
    }

    fn plus(self, other: Self) -> Self {
        Self {
            bytes: self.bytes.saturating_add(other.bytes),
            work: self.work.saturating_add(other.work),
        }
    }

    fn minus(self, other: Self) -> Self {
        Self {
            bytes: self.bytes - other.bytes,
            work: self.work - other.work,
        }
    }
}

struct Subscription {
    handle: u32,
    entry: usize,
    arguments: Vec<u8>,
    wire: Option<u32>,
    established: bool,
    denied: bool,
    roster: Option<Roster>,
    playback: Option<RoomPlayback>,
}

/// A Room's membership as the last part left it.
#[derive(Clone, Debug, PartialEq)]
pub struct Roster {
    pub incarnation: (u64, u64),
    pub revision: u64,
    pub snapshot_revision: Option<u64>,
    pub seat: Option<u32>,
    pub members: Vec<u32>,
}

/// The part of an intent a step changes, kept apart so a refused step can put it back.
#[derive(Clone, Copy, Default)]
struct Marks {
    lane: Option<u64>,
    position: Option<u64>,
    sent: bool,
    retrying: bool,
    settling: bool,
}

struct Intent {
    id: Vec<u8>,
    order: u64,
    entry: usize,
    argument: Vec<u8>,
    deadline: u32,
    marks: Marks,
}

struct Unit {
    publication: Publication,
    size: Size,
}

fn fates(publication: &Publication) -> &[Fate] {
    match publication {
        Publication::Batch(batch) => &batch.fates,
        Publication::Gap(gap) => &gap.fates,
        Publication::Ended(end) => &end.fates,
        Publication::Room(_) | Publication::Latest(..) => &[],
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    Idle,
    Dialing,
    Welcome,
    Placing,
    Ready,
    Offline,
    Ended,
}

/// The kind of an effect whose completion is still owed.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Owed {
    Credential,
    Connect,
    Send,
    Hangup,
    Clock,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HandshakeRefusal {
    SubjectTooLong {
        limit: u64,
        actual: u64,
    },
    Behind(StorePosition),
    BookmarkReset,
    /// The Welcome named a launch other than the configured one. These are the Welcome's.
    Launch {
        digest: Vec<u8>,
        target: String,
        allowance: u64,
    },
}

impl Eq for HandshakeRefusal {}

type Step<T = ()> = Result<T, CodecError>;

pub struct ClientState {
    place: PlaceConfiguration,
    nonce: u64,
    phase: Phase,
    attempt: Option<u64>,
    next_operation: u64,
    in_flight: Vec<(u64, Owed)>,
    caller: Option<Caller>,
    sample: u64,
    clock_sample: Option<u64>,
    retention: u64,
    entries: Vec<Entry>,
    subscriptions: Vec<Subscription>,
    next_wire: u64,
    version: Option<u64>,
    position_domain: Option<(StoreId, u32)>,
    bookmark: Option<StorePosition>,
    credit: Option<CallCredit>,
    credit_epoch: u64,
    spent_calls: u64,
    spent_bytes: u64,
    window: Option<WindowWant>,
    intents: Vec<Intent>,
    lanes: Vec<Lane>,
    /// The stream whose latest position the host asked for, and whether this connection has
    /// sent the `Latest` frame. The Runner allows one outstanding per session.
    latest: Option<(StreamId, bool)>,
    next_lane: u64,
    next_intent: u64,
    open: Option<Open>,
    queued: VecDeque<Unit>,
    used: Size,
    held: Vec<(u64, Size)>,
    next_page: u64,
    frame_limit: usize,
    handshake_refusal: Option<HandshakeRefusal>,
    last_close_code: Option<u32>,
    /// The room `Send` frames this connection may have written, and those it has.
    send_credit: u64,
    sends: u64,
    /// Every intent's marks as the running step found them.
    undo: Vec<Marks>,
}

impl ClientState {
    pub fn new(place: PlaceConfiguration, nonce: u64) -> Self {
        Self {
            place,
            nonce,
            phase: Phase::Idle,
            attempt: None,
            next_operation: 1,
            in_flight: Vec::new(),
            caller: None,
            sample: 0,
            clock_sample: None,
            retention: 0,
            entries: Vec::new(),
            subscriptions: Vec::new(),
            next_wire: 1,
            version: None,
            position_domain: None,
            bookmark: None,
            credit: None,
            credit_epoch: 0,
            spent_calls: 0,
            spent_bytes: 0,
            window: None,
            intents: Vec::new(),
            lanes: Vec::new(),
            latest: None,
            next_lane: 0,
            next_intent: 1,
            open: None,
            queued: VecDeque::new(),
            used: Size::default(),
            held: Vec::new(),
            next_page: 1,
            frame_limit: 262_144,
            handshake_refusal: None,
            last_close_code: None,
            send_credit: 0,
            sends: 0,
            undo: Vec::new(),
        }
    }

    pub fn place(&self) -> &PlaceConfiguration {
        &self.place
    }

    pub fn handshake_refusal(&self) -> Option<HandshakeRefusal> {
        self.handshake_refusal.clone()
    }

    /// The Runner's answer for each configured entry, in order, once it has placed them.
    pub fn placed(&self) -> &[Entry] {
        &self.entries
    }

    /// The version of the newest Batch or Reset this connection has applied.
    pub fn version(&self) -> Option<u64> {
        self.version
    }

    /// The position of the last admitted Batch or Reset, across connections.
    pub fn bookmark(&self) -> Option<&StorePosition> {
        self.bookmark.as_ref()
    }

    /// Names the stream of the session's first lane and the position its next call takes, for
    /// a host that repeats or continues calls it made in an earlier process. Position 0 starts
    /// the stream; the position `Publication::Latest` reported resends that call, and each
    /// recorded reply moves the lane one on. Without it the lane's stream is leased at the
    /// Runner's time. A named stream is never given up for its age: the Runner answers for
    /// its history.
    pub fn name_stream(&mut self, stream: StreamId, position: u64) {
        if self.lanes.is_empty() {
            let mut lane = Lane::new(self.next_lane, stream);
            lane.named = true;
            lane.position = position;
            self.lanes.push(lane);
            self.next_lane += 1;
        }
    }

    pub fn awaiting_welcome(&self) -> bool {
        matches!(self.phase, Phase::Dialing | Phase::Welcome)
    }

    /// A driver reads the next frame only while no unit waits and no page is held.
    pub fn can_receive(&self) -> bool {
        self.attempt.is_some() && self.queued.is_empty() && self.held.is_empty()
    }

    pub fn receive_limit(&self) -> usize {
        match &self.open {
            Some(open) => usize::try_from(open.hard.bytes - open.reserve.bytes)
                .map_or(self.frame_limit, |room| room.min(self.frame_limit)),
            None => self.frame_limit,
        }
    }

    pub fn is_ended(&self) -> bool {
        self.phase == Phase::Ended
    }

    pub fn is_offline(&self) -> bool {
        self.phase == Phase::Offline
    }

    /// The close code of the last loss, when the peer sent one.
    pub fn last_close_code(&self) -> Option<u32> {
        self.last_close_code
    }

    pub fn pending(&self) -> Vec<PendingIntent> {
        self.intents
            .iter()
            .map(|intent| PendingIntent {
                intent: intent.id.clone(),
                queue: Vec::new(),
                order: intent.order,
                entry: self.place.entries[intent.entry].want.clone(),
                arguments: intent.argument.clone(),
                phase: match intent.marks.position {
                    Some(position) if intent.marks.sent => IntentPhase::Sent(position),
                    Some(position) => IntentPhase::Persisted(position),
                    None => IntentPhase::Queued,
                },
            })
            .collect()
    }

    pub fn room_roster(&self, handle: u32) -> Option<&Roster> {
        self.subscriptions
            .iter()
            .find(|sub| sub.handle == handle)?
            .roster
            .as_ref()
    }

    /// Starts playout for a Room subscription. `id` names this playout in `room_sample`.
    pub fn playout(
        &mut self,
        handle: u32,
        want: &Want,
        rate: u32,
        min_delay_us: u32,
        id: u64,
        tick: Tick,
    ) -> Step {
        let place = &self.place;
        let sub = self
            .subscriptions
            .iter_mut()
            .find(|sub| sub.handle == handle)
            .filter(|sub| {
                let entry = &place.entries[sub.entry];
                entry.want == *want && matches!(entry.role, EntryRole::Room { .. })
            })
            .ok_or(CodecError::InvalidTag)?;
        sub.playback =
            Some(RoomPlayback::new(rate, min_delay_us, id, tick).ok_or(CodecError::InvalidScalar)?);
        Ok(())
    }

    pub fn room_sample(
        &mut self,
        handle: u32,
        id: u64,
        peer: u32,
        now_us: u64,
    ) -> Option<RoomSample> {
        self.subscriptions
            .iter_mut()
            .find(|sub| sub.handle == handle)?
            .playback
            .as_mut()
            .filter(|playback| playback.id == id)?
            .sample(peer, now_us)
    }

    pub fn step(&mut self, input: StepInput) -> StepOutput {
        let bytes = match &input {
            StepInput::Received(_, frame) => {
                encode(frame).map_or(usize::MAX, |encoded| encoded.len())
            }
            _ => 0,
        };
        self.step_measured(input, bytes, 0, true)
    }

    /// `step` for a driver, which knows what `step` cannot: how many bytes the received frame
    /// took on the wire, when it arrived, and whether a loss was the peer's doing.
    pub fn step_measured(
        &mut self,
        input: StepInput,
        frame_bytes: usize,
        arrival_us: u64,
        from_peer: bool,
    ) -> StepOutput {
        let prior = (
            self.phase,
            self.attempt,
            self.next_operation,
            self.queued.len(),
            self.used,
            self.frame_limit,
            self.last_close_code,
        );
        self.undo.clear();
        self.undo
            .extend(self.intents.iter().map(|intent| intent.marks));
        let mut effects = Vec::new();
        let mut answer = (None, None);
        let stepped = match input {
            StepInput::Host(command) => self.command(command, &mut effects).map(|a| answer = a),
            StepInput::Completed(operation, completion) => {
                self.complete(operation, completion, &mut effects)
            }
            StepInput::Received(attempt, frame) if Some(attempt) == self.attempt => {
                self.receive(frame, frame_bytes, arrival_us, &mut effects)
            }
            StepInput::Lost(attempt, code) if Some(attempt) == self.attempt => {
                self.lost(code, &mut effects, from_peer)
            }
            StepInput::Received(..) | StepInput::Lost(..) | StepInput::LeaseLost(_) => Ok(()),
        };
        if stepped.is_err() {
            // A step the contract refuses leaves nothing behind: the session ends from the
            // state the step found. Ending reads only what is put back here.
            (
                self.phase,
                self.attempt,
                self.next_operation,
                _,
                self.used,
                self.frame_limit,
                self.last_close_code,
            ) = prior;
            self.queued.truncate(prior.3);
            self.intents.truncate(self.undo.len());
            for (intent, marks) in self.intents.iter_mut().zip(&self.undo) {
                intent.marks = *marks;
            }
            effects.clear();
            answer = (None, None);
            self.end(EndReason::Malformed, &mut effects, Vec::new());
        }
        StepOutput {
            effects,
            pull: answer.0,
            refusal: answer.1,
        }
    }

    fn effect(&mut self, request: DriverRequest, effects: &mut Vec<StepEffect>) -> u64 {
        let owed = match &request {
            DriverRequest::Credential => Owed::Credential,
            DriverRequest::Connect => Owed::Connect,
            DriverRequest::Hangup => Owed::Hangup,
            DriverRequest::Clock => Owed::Clock,
            _ => Owed::Send,
        };
        let operation = self.next_operation;
        self.next_operation += 1;
        self.in_flight.push((operation, owed));
        effects.push(StepEffect { operation, request });
        operation
    }

    fn send(&mut self, frame: Frame, effects: &mut Vec<StepEffect>) {
        self.effect(DriverRequest::Send(frame), effects);
    }

    fn command(
        &mut self,
        command: HostCommand,
        effects: &mut Vec<StepEffect>,
    ) -> Step<(Option<PullResult>, Option<EndReason>)> {
        let refuse = |reason| Ok((None, Some(reason)));
        match command {
            HostCommand::Open(config) => {
                if self.phase != Phase::Idle {
                    return refuse(EndReason::Closed);
                }
                if config.required.contains(&Capability::CrashDurable) {
                    return refuse(EndReason::CapabilityUnavailable(Capability::CrashDurable));
                }
                let (hard, reserve) = (Size::of(&config.hard), Size::of(&config.reserve));
                if reserve.work == 0
                    || !reserve.fits(hard)
                    || i64::try_from(hard.bytes).is_err()
                    || i64::try_from(hard.work).is_err()
                    || hard.work <= reserve.work
                    || hard.bytes <= reserve.bytes
                {
                    return refuse(EndReason::Malformed);
                }
                // The session's tables take their room here, so a step allocates only for the
                // bytes a host or the peer hands it.
                let slots = usize::try_from(hard.work).map_or(PAGE_SLOTS, |n| n.min(PAGE_SLOTS));
                let calls = usize::try_from(reserve.work).map_or(slots, |n| n.min(slots));
                self.queued.reserve(slots);
                self.held.reserve(slots);
                self.intents.reserve(calls);
                self.undo.reserve(calls);
                self.lanes.reserve(calls);
                self.in_flight.reserve(calls + 8);
                self.entries.reserve(self.place.entries.len());
                self.open = Some(config);
                self.phase = Phase::Dialing;
                self.effect(DriverRequest::Credential, effects);
            }
            HostCommand::Pull(budget) => {
                let Some(head) = self.queued.front() else {
                    return Ok((Some(PullResult::Empty), None));
                };
                if !head.size.fits(Size::of(&budget)) {
                    return Ok((Some(PullResult::NeedBudget(head.size.budget())), None));
                }
                let head = self.queued.pop_front().unwrap();
                let settled = fates(&head.publication);
                if !settled.is_empty() {
                    self.intents
                        .retain(|intent| !settled.iter().any(|fate| fate.intent == intent.id));
                }
                let id = self.next_page;
                self.next_page += 1;
                self.held.push((id, head.size));
                let page = Page {
                    id,
                    unit: head.publication,
                };
                return Ok((Some(PullResult::Page(page)), None));
            }
            HostCommand::Release(id) => {
                if let Some(at) = self.held.iter().position(|(page, _)| *page == id) {
                    let (_, size) = self.held.remove(at);
                    self.used = self.used.minus(size);
                }
            }
            HostCommand::Close => self.end(EndReason::Closed, effects, Vec::new()),
            HostCommand::Reconnect => {
                if self.attempt.is_some() {
                    self.lost(1006, effects, false)?;
                    self.effect(DriverRequest::Hangup, effects);
                }
                if self.phase == Phase::Offline {
                    self.phase = Phase::Dialing;
                    self.effect(DriverRequest::Credential, effects);
                }
            }
            command => {
                let Some(open) = self.open.as_ref().filter(|_| self.phase != Phase::Ended) else {
                    return refuse(EndReason::Closed);
                };
                let (hard, reserve) = (Size::of(&open.hard), Size::of(&open.reserve));
                let over = |bytes, work| {
                    refuse(EndReason::Capacity(CapacityEnd {
                        required: Budget { bytes, work },
                        hard: hard.budget(),
                        owed: Vec::new(),
                    }))
                };
                match command {
                    // This kernel stores no intent: a call names no queue and carries its deadline.
                    HostCommand::Call(id, want, argument, deadline, queue) => {
                        let deadline =
                            deadline.filter(|deadline| *deadline > 0 && queue.is_empty());
                        let entry = self.entry_index(&want).filter(|entry| {
                            self.place.entries[*entry].role.accepts_call()
                                && !self.intents.iter().any(|intent| intent.id == id)
                        });
                        let (Some(entry), Some(deadline)) = (entry, deadline) else {
                            return refuse(EndReason::Malformed);
                        };
                        let bytes = self
                            .intents
                            .iter()
                            .map(|intent| (intent.argument.len() + intent.id.len()) as u64)
                            .sum::<u64>()
                            + (argument.len() + id.len()) as u64;
                        let count = self.intents.len() as u64;
                        if count >= reserve.work || bytes > hard.bytes - reserve.bytes {
                            return over(bytes, count + 1);
                        }
                        (self.place.entries[entry].arguments)(&argument)?;
                        self.intents.push(Intent {
                            id,
                            order: self.next_intent,
                            entry,
                            argument,
                            deadline,
                            marks: Marks::default(),
                        });
                        self.next_intent += 1;
                    }
                    HostCommand::Subscribe(handle, want, arguments) => {
                        let Some(entry) = self.entry_index(&want).filter(|entry| {
                            !self.place.entries[*entry].role.accepts_call()
                                && !self.subscriptions.iter().any(|sub| sub.handle == handle)
                        }) else {
                            return refuse(EndReason::Malformed);
                        };
                        let bytes = self
                            .subscriptions
                            .iter()
                            .map(|sub| sub.arguments.len() as u64)
                            .sum::<u64>()
                            + arguments.len() as u64;
                        let count = self.subscriptions.len() as u64;
                        if count >= hard.work || bytes > hard.bytes - reserve.bytes {
                            return over(bytes, count + 1);
                        }
                        (self.place.entries[entry].arguments)(&arguments)?;
                        self.subscriptions.push(Subscription {
                            handle,
                            entry,
                            arguments,
                            wire: None,
                            established: false,
                            denied: false,
                            roster: None,
                            playback: None,
                        });
                    }
                    HostCommand::Unsubscribe(handle) => {
                        if let Some(at) = self
                            .subscriptions
                            .iter()
                            .position(|sub| sub.handle == handle)
                            && let Some(wire) = self.subscriptions.remove(at).wire
                        {
                            self.send(Frame::Unsubscribe(wire), effects);
                        }
                    }
                    HostCommand::Detach(id) => {
                        let queued = self.intents.iter_mut().find(|intent| {
                            let marks = intent.marks;
                            intent.id == id
                                && !marks.sent
                                && marks.position.is_none()
                                && !marks.settling
                        });
                        if let Some(intent) = queued {
                            intent.marks.settling = true;
                            self.publish_local(vec![Fate {
                                intent: id,
                                outcome: FateOutcome::LocalRefusal("Cancelled".into()),
                            }])?;
                        }
                    }
                    HostCommand::Set(handle, state) => {
                        let Some((
                            wire,
                            EntryRole::Room {
                                state: validate, ..
                            },
                        )) = self.seated(handle)
                        else {
                            return refuse(EndReason::Malformed);
                        };
                        if let Some(state) = &state {
                            validate(state)?;
                        }
                        self.send(Frame::Set(wire, state), effects);
                    }
                    HostCommand::Send(handle, peer, message) => {
                        let Some((
                            wire,
                            EntryRole::Room {
                                message: validate, ..
                            },
                        )) = self.seated(handle)
                        else {
                            return refuse(EndReason::Malformed);
                        };
                        validate(&message)?;
                        if self.sends >= self.send_credit {
                            return over(message.len() as u64, 1);
                        }
                        self.sends += 1;
                        self.send(Frame::Send(wire, peer, message), effects);
                    }
                    // Nothing is retained here, so there is nothing to acknowledge.
                    HostCommand::Acknowledge(_) => return refuse(EndReason::Malformed),
                    HostCommand::Latest(stream) => {
                        if self.latest.is_some() {
                            return refuse(EndReason::Malformed);
                        }
                        self.latest = Some((stream, false));
                    }
                    _ => {}
                }
                if self.phase == Phase::Ready {
                    self.activate(effects, None)?;
                }
            }
        }
        Ok((None, None))
    }

    fn entry_index(&self, want: &Want) -> Option<usize> {
        self.place
            .entries
            .iter()
            .position(|entry| entry.want == *want)
    }

    /// Looks up a subscription while this session holds a seat.
    fn seated(&self, handle: u32) -> Option<(u32, EntryRole)> {
        let sub = self.subscriptions.iter().find(|sub| sub.handle == handle)?;
        sub.roster.as_ref()?.seat?;
        Some((sub.wire?, self.place.entries[sub.entry].role))
    }

    fn complete(&mut self, id: u64, completion: Completion, effects: &mut Vec<StepEffect>) -> Step {
        let Some(at) = self.in_flight.iter().position(|(op, _)| *op == id) else {
            return Ok(());
        };
        match (self.in_flight.swap_remove(at).1, completion) {
            // The transport driver sends the credential with the upgrade it opens next.
            (Owed::Credential, Completion::Credential(_)) => {
                self.attempt = Some(self.effect(DriverRequest::Connect, effects));
            }
            (Owed::Connect, Completion::Done) => {
                if self.attempt != Some(id) || self.phase != Phase::Dialing {
                    return Ok(());
                }
                self.phase = Phase::Welcome;
                let want = WindowWant {
                    calls: 1,
                    byte_count: self.frame_limit as u64,
                    head_bytes: 0,
                };
                self.window = Some(want.clone());
                let wants = self.place.entries.iter().map(|e| e.want.clone()).collect();
                self.send(Frame::Hello(wants, want, self.bookmark.clone()), effects);
            }
            (Owed::Send | Owed::Hangup, Completion::Done) => {}
            (Owed::Clock, Completion::Time(ms)) => {
                let anchor = *self.clock_sample.get_or_insert(ms);
                let now = self.sample.saturating_add(ms - ms.min(anchor));
                if self.phase == Phase::Ready {
                    self.activate(effects, Some(now))?;
                }
            }
            (Owed::Credential, Completion::Failed(_)) => {
                self.end(EndReason::Fenced, effects, Vec::new());
            }
            _ => return Err(CodecError::InvalidTag),
        }
        Ok(())
    }

    /// Settles the intents whose fate the session can no longer learn. After a loss only
    /// granted calls are among them: a call on a stream is asked again at its position.
    fn unknown_fates(&mut self, non_replayable_only: bool, include_queued: bool) -> Vec<Fate> {
        let mut fates = Vec::new();
        for intent in &mut self.intents {
            let marks = intent.marks;
            if marks.settling {
                continue;
            }
            if let Some(id) = marks.lane.filter(|_| non_replayable_only) {
                if !matches!(self.place.entries[intent.entry].role, EntryRole::Granted) {
                    continue;
                }
                if let Some(lane) = self.lanes.iter_mut().find(|lane| lane.id == id) {
                    lane.occupied = false;
                }
            }
            let unknown = marks.sent || marks.position.is_some();
            if !unknown && !include_queued {
                continue;
            }
            intent.marks.settling = true;
            fates.push(Fate {
                intent: intent.id.clone(),
                outcome: if unknown {
                    FateOutcome::LocallyUnknown
                } else {
                    FateOutcome::LocalRefusal("Closed".into())
                },
            });
        }
        fates
    }

    /// Queues fates the session decided itself. They draw on the reserve.
    fn publish_local(&mut self, fates: Vec<Fate>) -> Step {
        let size = Size {
            bytes: 0,
            work: fates.len() as u64,
        };
        let open = self.open.as_ref().ok_or(CodecError::CountOverflow)?;
        if !self.used.plus(size).fits(Size::of(&open.hard)) {
            return Err(CodecError::CountOverflow);
        }
        self.used = self.used.plus(size);
        let batch = PublishedBatch {
            version: None,
            groups: Vec::new(),
            fates,
        };
        self.queued.push_back(Unit {
            publication: Publication::Batch(batch),
            size,
        });
        Ok(())
    }

    /// Queues a unit the Runner sent. One that does not fit under the hard capacity less the
    /// reserve ends the session, and the fates it carried become unknown.
    fn enqueue(
        &mut self,
        publication: Publication,
        bytes: u64,
        work: u64,
        effects: &mut Vec<StepEffect>,
    ) -> Step {
        let open = self.open.as_ref().ok_or(CodecError::InvalidTag)?;
        let (hard, reserve) = (Size::of(&open.hard), Size::of(&open.reserve));
        let size = Size { bytes, work };
        if !self.used.plus(size).fits(hard.minus(reserve)) {
            let reason = EndReason::Capacity(CapacityEnd {
                required: size.budget(),
                hard: hard.budget(),
                owed: Vec::new(),
            });
            let abandoned = fates(&publication)
                .iter()
                .map(|fate| Fate {
                    intent: fate.intent.clone(),
                    outcome: FateOutcome::LocallyUnknown,
                })
                .collect();
            self.end(reason, effects, abandoned);
            return Ok(());
        }
        self.used = self.used.plus(size);
        self.queued.push_back(Unit { publication, size });
        Ok(())
    }

    fn end(&mut self, reason: EndReason, effects: &mut Vec<StepEffect>, settled: Vec<Fate>) {
        if self.phase == Phase::Ended {
            return;
        }
        self.phase = Phase::Ended;
        self.in_flight.clear();
        if self.attempt.take().is_some() {
            self.effect(DriverRequest::Hangup, effects);
        }
        self.subscriptions.clear();
        self.latest = None;
        let mut owed = settled;
        owed.extend(self.unknown_fates(false, true));
        let size = Size {
            bytes: 0,
            work: owed.len() as u64,
        };
        let end = PublishedEnd {
            reason,
            fates: owed,
        };
        self.queued.push_back(Unit {
            publication: Publication::Ended(end),
            size,
        });
        self.used = self.used.plus(size);
    }
}
