//! The session on its connection: what each received frame does, which calls and
//! subscriptions go out, and what a loss leaves behind.
use super::*;

impl ClientState {
    pub(super) fn receive(
        &mut self,
        frame: Frame,
        bytes: usize,
        arrival_us: u64,
        effects: &mut Vec<StepEffect>,
    ) -> Step {
        if bytes > self.frame_limit {
            return Err(CodecError::InvalidTag);
        }
        let bytes = bytes as u64;
        match (self.phase, frame) {
            (Phase::Welcome, Frame::RefusedOpen(Refusal::Behind(applied))) => {
                self.refused_open(HandshakeRefusal::Behind(applied), effects)?;
            }
            (Phase::Welcome, Frame::Reset(_, _, _, stored, local))
                if stored.is_empty() && local.is_empty() =>
            {
                self.refused_open(HandshakeRefusal::BookmarkReset, effects)?;
            }
            (Phase::Welcome, Frame::SubjectTooLong(limit, actual)) => {
                if actual <= limit {
                    return Err(CodecError::InvalidTag);
                }
                self.handshake_refusal = Some(HandshakeRefusal::SubjectTooLong { limit, actual });
                self.phase = Phase::Ended;
                self.attempt = None;
                self.in_flight.clear();
                self.intents.clear();
                self.subscriptions.clear();
                self.effect(DriverRequest::Hangup, effects);
            }
            (
                Phase::Welcome,
                Frame::Welcome(
                    principal,
                    epoch,
                    grant,
                    limit,
                    _,
                    digest,
                    target,
                    allowance,
                    time,
                    ttl,
                    store,
                    branch,
                ),
            ) => {
                // An empty digest is a launch whose identity is unavailable (launch.md
                // `identity_unavailable`), and there is nothing to compare.
                let place = &self.place;
                let other = !digest.is_empty()
                    && (digest != place.digest
                        || target != place.target
                        || allowance != place.allowance);
                if other {
                    self.handshake_refusal = Some(HandshakeRefusal::Launch {
                        digest,
                        target,
                        allowance,
                    });
                }
                if other || u64::from(limit) < FRAME_HEADER || principal.subject.len() > 64 {
                    self.end(EndReason::Fenced, effects, Vec::new());
                    return Ok(());
                }
                let open = self.open.as_ref().ok_or(CodecError::InvalidTag)?;
                let (hard, reserve) = (Size::of(&open.hard), Size::of(&open.reserve));
                let required = Size {
                    bytes: u64::from(limit),
                    work: 0,
                };
                if !required.fits(hard.minus(reserve)) {
                    let reason = EndReason::Capacity(CapacityEnd {
                        required: required.budget(),
                        hard: hard.budget(),
                        owed: Vec::new(),
                    });
                    self.end(reason, effects, Vec::new());
                    return Ok(());
                }
                if self
                    .caller
                    .as_ref()
                    .is_some_and(|known| *known != principal)
                {
                    // Another principal's streams hold nothing this one may read.
                    let unknown = self.unknown_fates(false, false);
                    self.publish_local(unknown)?;
                    self.lanes.clear();
                }
                self.caller = Some(principal);
                self.position_domain = Some((store, branch));
                self.handshake_refusal = None;
                self.sample = time;
                self.clock_sample = None;
                self.effect(DriverRequest::Clock, effects);
                self.retention = ttl;
                self.frame_limit = limit as usize;
                self.credit = Some(grant);
                self.credit_epoch = epoch;
                self.spent_calls = 0;
                self.spent_bytes = 0;
                self.phase = if self.place.entries.is_empty() {
                    Phase::Ready
                } else {
                    Phase::Placing
                };
            }
            (Phase::Placing, Frame::Placed(entry)) => {
                self.entries.push(entry);
                if self.entries.len() == self.place.entries.len() {
                    self.phase = Phase::Ready;
                }
            }
            (Phase::Ready, Frame::Credit(epoch, grant)) => {
                if epoch == self.credit_epoch
                    && self.credit.as_ref().is_some_and(|credit| {
                        grant.calls >= credit.calls && grant.byte_count >= credit.byte_count
                    })
                {
                    self.credit = Some(grant);
                }
            }
            (Phase::Ready, Frame::WindowRefused(epoch, head, _)) => {
                if epoch == self.credit_epoch
                    && self.window.as_ref().is_some_and(|w| w.head_bytes == head)
                {
                    self.window = None;
                    let waiting = self
                        .intents
                        .iter()
                        .position(|intent| !intent.marks.sent && !intent.marks.settling);
                    if let Some(index) = waiting {
                        let fate = self.refuse(index, "WindowRefused");
                        self.publish_local(vec![fate])?;
                    }
                }
            }
            (Phase::Ready, Frame::Batch(version, _, _, mut groups, stored, local)) => {
                self.advance(version)?;
                let fates = self.settle(stored, local, version)?;
                groups.sort_by_key(|group| match group {
                    Group::Complete(wire, ..) | Group::Delta(wire, ..) => *wire,
                });
                // Each Room subscription's last grant in the batch, and whether it denies.
                let mut grants: Vec<(usize, bool)> = Vec::new();
                let mut failed = None;
                groups.retain_mut(|group| {
                    if failed.is_some() {
                        return false;
                    }
                    self.apply_group(group, &mut grants)
                        .unwrap_or_else(|error| {
                            failed = Some(error);
                            false
                        })
                });
                if let Some(error) = failed {
                    return Err(error);
                }
                for (index, denied) in grants {
                    let sub = &mut self.subscriptions[index];
                    if denied && !sub.denied {
                        sub.roster = None;
                        if let Some(playback) = &mut sub.playback {
                            playback.clear();
                        }
                    }
                    sub.denied = denied;
                }
                let work = groups.iter().fold(fates.len(), |count, group| match group {
                    Group::Complete(_, _, rows) => count + 1 + rows.len(),
                    Group::Delta(_, _, rows, events) => count + 1 + rows.len() + events.len(),
                });
                let batch = PublishedBatch {
                    version: Some(version),
                    groups,
                    fates,
                };
                self.enqueue(Publication::Batch(batch), bytes, work as u64, effects)?;
                self.remember(version);
            }
            (Phase::Ready, Frame::Reset(version, _, _, stored, local)) => {
                let after = self.version;
                self.advance(version)?;
                let fates = self.settle(stored, local, version)?;
                let handles = self.invalidate(effects);
                let work = fates.len() as u64;
                let gap = PublishedGap {
                    after,
                    handles,
                    fates,
                };
                self.enqueue(Publication::Gap(gap), bytes, work, effects)?;
                self.remember(version);
            }
            (Phase::Ready, Frame::Ended(wire, outcome)) => {
                if let Some(index) = self.subscription(wire)? {
                    let sub = self.subscriptions.remove(index);
                    self.validate(&outcome, sub.entry, false)?;
                    let end = PublishedEnd {
                        reason: EndReason::Subscription(sub.handle, outcome),
                        fates: Vec::new(),
                    };
                    self.enqueue(Publication::Ended(end), bytes, 0, effects)?;
                }
            }
            (Phase::Ready, Frame::SendCredit(total)) => {
                self.send_credit = self.send_credit.max(total);
            }
            (Phase::Ready, Frame::Live(mut parts)) => {
                let mut failed = None;
                parts.retain_mut(|part| {
                    if failed.is_some() {
                        return false;
                    }
                    self.apply_part(part, arrival_us).unwrap_or_else(|error| {
                        failed = Some(error);
                        false
                    })
                });
                if let Some(error) = failed {
                    return Err(error);
                }
                if !parts.is_empty() {
                    self.enqueue(Publication::Room(parts), bytes, 0, effects)?;
                }
            }
            (Phase::Ready, Frame::LatestPosition(stream, answer)) => {
                // The answer to the one `Latest` this connection sent, and to no other.
                let asked = self.latest.take();
                let digest = answer.as_ref().is_none_or(|(_, digest)| digest.len() == 32);
                if asked != Some((stream.clone(), true)) || !digest {
                    return Err(CodecError::InvalidTag);
                }
                self.enqueue(Publication::Latest(stream, answer), bytes, 0, effects)?;
            }
            _ => return Err(CodecError::InvalidTag),
        }
        if self.phase == Phase::Ready {
            self.activate(effects, None)?;
        }
        Ok(())
    }

    /// Subscribes what has no wire id yet and sends the calls the credit allows. A call on a
    /// stream needs `keyed_now`, the Runner's time, to lease its lane.
    pub(super) fn activate(
        &mut self,
        effects: &mut Vec<StepEffect>,
        keyed_now: Option<u64>,
    ) -> Step {
        for index in 0..self.subscriptions.len() {
            let sub = &self.subscriptions[index];
            if sub.wire.is_some() {
                continue;
            }
            let Entry::Ready(slot) = self.entries[sub.entry] else {
                return Err(CodecError::InvalidTag);
            };
            let Ok(wire) = u32::try_from(self.next_wire) else {
                self.end(EndReason::Fenced, effects, Vec::new());
                return Ok(());
            };
            self.next_wire += 1;
            let arguments = sub.arguments.clone();
            self.subscriptions[index].wire = Some(wire);
            self.send(
                Frame::Subscribe(wire, slot, arguments, None, None, None),
                effects,
            );
        }

        // A read of a stream's latest position costs no call credit.
        if let Some((stream, sent @ false)) = &mut self.latest {
            *sent = true;
            let frame = Frame::Latest(stream.clone());
            self.send(frame, effects);
        }

        let Some(credit) = self.credit.clone() else {
            return Ok(());
        };
        let mut fates = Vec::new();
        for index in 0..self.intents.len() {
            let intent = &self.intents[index];
            let marks = intent.marks;
            // A previously sent intent is retried only by the loss transition.
            if marks.settling || marks.sent {
                continue;
            }
            let recovery = &self.place.entries[intent.entry].want.recovery;
            let recovered = *recovery == Some(Recovery::Recovered);
            let uses_stream = recovery.is_none() || recovered;
            let slot = match &self.entries[intent.entry] {
                Entry::Ready(slot) => *slot,
                Entry::Resolve(slot, _) if recovered && marks.position.is_some() => *slot,
                _ => {
                    fates.push(self.refuse(index, "NoEntry"));
                    continue;
                }
            };
            let cost = (if uses_stream { 40 } else { 24 }) + intent.argument.len() as u64;
            if cost + FRAME_HEADER > self.frame_limit as u64 {
                fates.push(self.refuse(index, "FrameTooLarge"));
                continue;
            }
            if self.spent_calls >= credit.calls || cost > credit.byte_count - self.spent_bytes {
                let demand = WindowWant {
                    calls: 1,
                    byte_count: cost,
                    head_bytes: cost as u32,
                };
                if self.window.as_ref() != Some(&demand) {
                    self.window = Some(demand.clone());
                    let window = Frame::Window(
                        self.credit_epoch,
                        demand,
                        self.spent_calls,
                        self.spent_bytes,
                    );
                    self.send(window, effects);
                }
                break;
            }
            let frame = if uses_stream {
                let id = match (marks.lane, keyed_now) {
                    (Some(previous), _) => previous,
                    (None, Some(now)) => self.available_lane(now),
                    (None, None) => {
                        if !self.in_flight.iter().any(|(_, owed)| *owed == Owed::Clock) {
                            self.effect(DriverRequest::Clock, effects);
                        }
                        break;
                    }
                };
                let at = self.lane(id).ok_or(CodecError::InvalidTag)?;
                if !self.lanes[at].named
                    && self.sample >= self.retention
                    && self.lanes[at].stream.t <= self.sample - self.retention
                {
                    fates.push(self.refuse(index, "HistoryUnavailable"));
                    continue;
                }
                let lane = &mut self.lanes[at];
                let position = marks.position.unwrap_or(lane.position);
                lane.occupied = true;
                let stream = lane.stream.clone();
                let intent = &mut self.intents[index];
                intent.marks.lane = Some(id);
                intent.marks.position = Some(position);
                Frame::Call(
                    vec![CallItem {
                        stream,
                        p: position,
                        slot,
                        deadline_ms: intent.deadline,
                        arg: intent.argument.clone(),
                        trace: None,
                    }],
                    Vec::new(),
                )
            } else {
                let item = LocalItem {
                    id: intent.order,
                    slot,
                    deadline_ms: intent.deadline,
                    arg: intent.argument.clone(),
                    trace: None,
                };
                Frame::Call(Vec::new(), vec![item])
            };
            self.intents[index].marks.sent = true;
            self.spent_calls += 1;
            self.spent_bytes += cost;
            self.send(frame, effects);
        }
        if !fates.is_empty() {
            self.publish_local(fates)?;
        }
        Ok(())
    }

    pub(super) fn lane(&self, id: u64) -> Option<usize> {
        self.lanes.iter().position(|lane| lane.id == id)
    }

    /// Settles an intent here. One the Runner may have seen has an unknown fate.
    pub(super) fn refuse(&mut self, index: usize, reason: &str) -> Fate {
        let intent = &mut self.intents[index];
        intent.marks.settling = true;
        let fate = Fate {
            intent: intent.id.clone(),
            outcome: match intent.marks.position {
                None => FateOutcome::LocalRefusal(reason.into()),
                Some(_) => FateOutcome::LocallyUnknown,
            },
        };
        if let Some(id) = intent.marks.lane {
            self.lanes.retain(|lane| lane.id != id);
        }
        fate
    }

    pub(super) fn available_lane(&mut self, now: u64) -> u64 {
        if now >= self.retention {
            let horizon = now - self.retention;
            self.lanes
                .retain(|lane| lane.occupied || lane.named || lane.stream.t > horizon);
        }
        let free = self.lanes.iter().filter(|lane| !lane.occupied);
        if let Some(id) = free.map(|lane| lane.id).min() {
            return id;
        }
        let id = self.next_lane;
        self.next_lane += 1;
        let stream = StreamId {
            t: now,
            n: self.nonce.wrapping_add(id),
        };
        self.lanes.push(Lane::new(id, stream));
        id
    }

    pub(super) fn settle(
        &mut self,
        stored: Vec<crate::protocol::Done>,
        local: Vec<crate::protocol::LocalDone>,
        version: u64,
    ) -> Step<Vec<Fate>> {
        let mut fates = Vec::with_capacity(stored.len() + local.len());
        for done in stored {
            let at = self
                .lanes
                .iter()
                .position(|lane| lane.stream == done.stream)
                .ok_or(CodecError::InvalidTag)?;
            let id = self.lanes[at].id;
            let index = self
                .intents
                .iter()
                .position(|intent| {
                    let marks = intent.marks;
                    marks.lane == Some(id)
                        && marks.position == Some(done.p)
                        && marks.sent
                        && !marks.settling
                })
                .ok_or(CodecError::InvalidTag)?;
            let entry = self.intents[index].entry;
            let recorded = self.place.entries[entry].want.recovery == Some(Recovery::Recovered);
            self.validate(&done.outcome, entry, true)?;
            if !self.lanes[at].settle(done.p, recorded, &done.outcome) {
                self.lanes.remove(at);
            }
            let intent = &mut self.intents[index];
            intent.marks.settling = true;
            let lapsed = intent.marks.retrying
                && done.outcome == Outcome::Refused(Refusal::HistoryUnavailable);
            fates.push(Fate {
                intent: intent.id.clone(),
                outcome: if lapsed {
                    FateOutcome::LocallyUnknown
                } else {
                    FateOutcome::Runner(done.outcome, version)
                },
            });
        }
        for done in local {
            let index = self
                .intents
                .iter()
                .position(|intent| {
                    let marks = intent.marks;
                    intent.order == done.id && marks.lane.is_none() && marks.sent && !marks.settling
                })
                .ok_or(CodecError::InvalidTag)?;
            self.validate(&done.outcome, self.intents[index].entry, false)?;
            let intent = &mut self.intents[index];
            intent.marks.settling = true;
            fates.push(Fate {
                intent: intent.id.clone(),
                outcome: FateOutcome::Runner(done.outcome, version),
            });
        }
        Ok(fates)
    }

    pub(super) fn validate(&self, outcome: &Outcome, entry: usize, stored: bool) -> Step {
        if let Outcome::Returned(bytes) = outcome {
            (self.place.entries[entry].result)(bytes)?;
        }
        if stored && *outcome == Outcome::InDoubt {
            return Err(CodecError::InvalidTag);
        }
        Ok(())
    }

    fn refused_open(&mut self, refusal: HandshakeRefusal, effects: &mut Vec<StepEffect>) -> Step {
        self.lost(1006, effects, false)?;
        self.handshake_refusal = Some(refusal);
        self.effect(DriverRequest::Hangup, effects);
        Ok(())
    }

    fn remember(&mut self, version: u64) {
        if self.phase == Phase::Ready
            && let Some((store, branch)) = &self.position_domain
        {
            self.bookmark = Some(StorePosition {
                store: store.clone(),
                branch: *branch,
                version,
            });
        }
    }

    pub(super) fn advance(&mut self, current: u64) -> Step {
        if self.version.is_some_and(|version| current < version) {
            return Err(CodecError::InvalidTag);
        }
        self.version = Some(current);
        Ok(())
    }

    /// The subscription a wire id names, or none once the host has dropped it.
    pub(super) fn subscription(&self, wire: u32) -> Step<Option<usize>> {
        if wire == 0 || u64::from(wire) >= self.next_wire {
            return Err(CodecError::InvalidTag);
        }
        Ok(self
            .subscriptions
            .iter()
            .position(|sub| sub.wire == Some(wire)))
    }

    /// Checks a group and renames it from its wire id to the host's handle. False drops it.
    pub(super) fn apply_group(
        &mut self,
        group: &mut Group,
        grants: &mut Vec<(usize, bool)>,
    ) -> Step<bool> {
        let wire = match group {
            Group::Complete(wire, ..) | Group::Delta(wire, ..) => wire,
        };
        let Some(index) = self.subscription(*wire)? else {
            return Ok(false);
        };
        let sub = &mut self.subscriptions[index];
        let entry = &self.place.entries[sub.entry];
        *wire = sub.handle;
        // runner.Grant's Denied variant has the little-endian u32 tag 0.
        let mut grant = |value: &[u8]| {
            if matches!(entry.role, EntryRole::Room { .. }) {
                grants.retain(|(granted, _)| *granted != index);
                grants.push((index, value == [0; 4]));
            }
        };
        match group {
            Group::Complete(_, value, rows) => {
                (entry.result)(value)?;
                for row in rows.iter() {
                    if row.value.is_none() {
                        return Err(CodecError::InvalidTag);
                    }
                    entry.validate(row)?;
                }
                sub.established = true;
                grant(value);
            }
            Group::Delta(_, value, rows, events) => {
                if !sub.established {
                    return Err(CodecError::InvalidTag);
                }
                if let Some(value) = value {
                    (entry.result)(value)?;
                    grant(value);
                }
                for row in rows.iter() {
                    entry.validate(row)?;
                }
                let mut previous = None;
                for event in events.iter() {
                    let EntryRole::Event(validate) = entry.role else {
                        return Err(CodecError::InvalidTag);
                    };
                    if previous.is_some_and(|order| order >= event.order) {
                        return Err(CodecError::InvalidTag);
                    }
                    validate(&event.payload)?;
                    previous = Some(event.order);
                }
            }
        }
        Ok(true)
    }

    /// Checks a Room part against the roster, applies it and renames it to the host's handle.
    pub(super) fn apply_part(&mut self, part: &mut Part, arrival_us: u64) -> Step<bool> {
        let Some(index) = self.subscription(part.sub)? else {
            return Ok(false);
        };
        let sub = &mut self.subscriptions[index];
        let entry = &self.place.entries[sub.entry];
        let EntryRole::Room {
            state: validate_state,
            message: validate_message,
        } = entry.role
        else {
            return Err(CodecError::InvalidTag);
        };
        let mut roster = match &part.kind {
            PartKind::Complete(seat) => Some(Roster {
                incarnation: part.incarnation,
                revision: part.revision,
                snapshot_revision: None,
                seat: *seat,
                members: Vec::new(),
            }),
            PartKind::Waiting(_) => {
                if part.incarnation != (0, 0)
                    || part.revision != 0
                    || part.snapshot
                    || !part.joined.is_empty()
                    || !part.states.is_empty()
                    || !part.msgs.is_empty()
                    || !part.left.is_empty()
                {
                    return Err(CodecError::InvalidTag);
                }
                None
            }
            PartKind::Delta => Some(
                sub.roster
                    .clone()
                    .filter(|current| {
                        current.incarnation == part.incarnation && part.revision >= current.revision
                    })
                    .ok_or(CodecError::InvalidTag)?,
            ),
        };
        let mut playback = sub.playback.as_mut();
        let replaced = sub
            .roster
            .as_ref()
            .is_some_and(|old| old.incarnation != part.incarnation);
        if replaced || roster.is_none() {
            playback.iter_mut().for_each(|p| p.clear());
        }
        if let Some(current) = &mut roster {
            for (peer, caller) in &part.joined {
                playback.iter_mut().for_each(|p| p.remove(*peer));
                if caller.subject.len() > 64 || current.members.contains(peer) {
                    return Err(CodecError::InvalidTag);
                }
                current.members.push(*peer);
            }
            for (peer, state) in &part.states {
                if !current.members.contains(peer) {
                    return Err(CodecError::InvalidTag);
                }
                match state {
                    Some(state) => {
                        validate_state(state)?;
                        if let Some(playback) = &mut playback {
                            let tick = (playback.tick)(state).ok_or(CodecError::InvalidScalar)?;
                            playback.observe(*peer, tick, state, arrival_us);
                        }
                    }
                    None => playback.iter_mut().for_each(|p| p.remove(*peer)),
                }
            }
            for (_, _, message) in &part.msgs {
                validate_message(message)?;
            }
            for peer in &part.left {
                playback.iter_mut().for_each(|p| p.remove(*peer));
                current.members.retain(|member| member != peer);
                if current.seat == Some(*peer) {
                    current.seat = None;
                }
            }
            current.revision = part.revision;
            if part.snapshot {
                current.snapshot_revision = Some(part.revision);
                if let Some(playback) = &mut playback {
                    playback.retain(|peer| current.members.contains(&peer));
                }
            }
        }
        sub.roster = roster;
        part.sub = sub.handle;
        Ok(true)
    }

    /// Forgets every subscription's wire state. Returns the event handles that lost history.
    pub(super) fn invalidate(&mut self, effects: &mut Vec<StepEffect>) -> Vec<u32> {
        let mut affected = Vec::new();
        for index in 0..self.subscriptions.len() {
            let sub = &mut self.subscriptions[index];
            if sub.established && matches!(self.place.entries[sub.entry].role, EntryRole::Event(_))
            {
                affected.push(sub.handle);
            }
            let wire = sub.wire.take();
            sub.established = false;
            sub.denied = false;
            sub.roster = None;
            if let Some(playback) = &mut sub.playback {
                playback.clear();
            }
            if let Some(wire) = wire.filter(|_| self.attempt.is_some()) {
                self.send(Frame::Unsubscribe(wire), effects);
            }
        }
        affected
    }

    pub(super) fn lost(
        &mut self,
        code: u32,
        effects: &mut Vec<StepEffect>,
        from_peer: bool,
    ) -> Step {
        self.last_close_code =
            Some(code).filter(|code| from_peer && ![0, 1005, 1006, 1015].contains(code));
        self.attempt = None;
        self.position_domain = None;
        self.in_flight.clear();
        (self.send_credit, self.sends) = (0, 0);
        // The read changes nothing at the Place, so the next connection asks again.
        if let Some((_, sent)) = &mut self.latest {
            *sent = false;
        }
        if [1002, 1003, 1007, 1009, 4404, 4405].contains(&code) {
            self.end(EndReason::Malformed, effects, Vec::new());
            return Ok(());
        }
        if [4401, 4402, 4403, 1008].contains(&code) {
            self.end(EndReason::Fenced, effects, Vec::new());
            return Ok(());
        }
        self.phase = Phase::Offline;
        self.entries.clear();
        let handles = self.invalidate(effects);
        let fates = self.unknown_fates(true, false);
        for intent in &mut self.intents {
            if !intent.marks.settling {
                intent.marks.retrying = intent.marks.position.is_some();
                intent.marks.sent = false;
            }
        }
        let work = fates.len() as u64;
        let gap = PublishedGap {
            after: self.version.take(),
            handles,
            fates,
        };
        self.enqueue(Publication::Gap(gap), 0, work, effects)
    }
}
