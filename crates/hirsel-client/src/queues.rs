//! Owned queues (CLIENT-SPEC section 6): a host-named queue binds to a Store stream with
//! `QueueResume` and dispatches numbered and send-once starts under the owner epoch the
//! Runner placed. Each queue publishes Fates in submission order.
use super::*;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Blocked {
    No,
    /// `QueueFull` or `TooEarly`: the claim is asked again after the wait.
    Retry,
    /// `QueueCapacity`: the Runner cannot hold the head's request or reply.
    Capacity,
}

#[derive(Clone, Copy)]
pub(super) enum Retry {
    After(u64),
    /// The Runner time `TooEarly` named.
    At(u64),
}

pub(super) struct OwnedQueue {
    pub key: Vec<u8>,
    pub token: [u8; 16],
    pub stream: Option<StreamId>,
    pub history: Option<(StoreId, u32)>,
    pub epoch: u64,
    pub settled: Option<u64>,
    pub allocated: Option<u64>,
    pub genesis: bool,
    pub handle: Option<u64>,
    pub owned: bool,
    pub blocked: Blocked,
    /// The settled position this connection has not advertised yet, and the last it has.
    pub cursor: Option<u64>,
    pub reported: Option<u64>,
}

/// A start this connection wrote, under the owner it was written for.
pub(super) struct QueueSend {
    pub id: u64,
    pub order: u64,
    pub queue: usize,
    pub handle: u64,
    pub epoch: u64,
    pub position: u64,
    pub once: bool,
    pub cost: u64,
}

impl QueueSend {
    /// Whether the send's owner is the queue's current owner.
    fn current(&self, queue: &OwnedQueue) -> bool {
        queue.owned && queue.epoch == self.epoch && queue.handle == Some(self.handle)
    }
}

/// A prefix position as a signed number, with -1 for none.
const CALLS_MAX: usize = 256;

fn number(position: Option<u64>) -> i128 {
    position.map_or(-1, i128::from)
}

fn successor(position: Option<u64>) -> Option<u64> {
    match position {
        None => Some(0),
        Some(p) => p.checked_add(1),
    }
}

fn tuple(bytes: [u8; 16]) -> ProtocolTuple1 {
    let [
        item0,
        item1,
        item2,
        item3,
        item4,
        item5,
        item6,
        item7,
        item8,
        item9,
        item10,
        item11,
        item12,
        item13,
        item14,
        item15,
    ] = bytes;
    ProtocolTuple1 {
        item0,
        item1,
        item2,
        item3,
        item4,
        item5,
        item6,
        item7,
        item8,
        item9,
        item10,
        item11,
        item12,
        item13,
        item14,
        item15,
    }
}

/// The Runner's entry key: identity, both fingerprints and one recovery byte.
pub(super) fn entry_key(want: &Want) -> Vec<u8> {
    let mut key = Vec::with_capacity(want.identity.len() + 17);
    key.extend_from_slice(&want.identity);
    key.extend_from_slice(&want.args_fp.to_le_bytes());
    key.extend_from_slice(&want.result_fp.to_le_bytes());
    key.push(match want.recovery {
        None => 0,
        Some(Recovery::Recovered) => 1,
        Some(Recovery::Unrecovered) => 2,
        Some(Recovery::Participating) => 3,
    });
    key
}

/// The credit one start charges: its header and argument, and 20 bytes per continuation.
pub(super) fn start_cost(length: usize, header: usize, frame_limit: usize) -> Option<u64> {
    let first = frame_limit.checked_sub(FRAME_HEADER as usize + header)?;
    let pieces = length.saturating_sub(first).div_ceil(frame_limit - 20);
    Some((header + length + pieces * 20) as u64)
}

impl ClientState {
    pub(super) fn sends_once(&self, entry: usize) -> bool {
        matches!(
            self.place.entries[entry].want.recovery,
            Some(Recovery::Unrecovered | Recovery::Participating)
        )
    }

    /// The queue the host names `key`, made with a fresh token at its first intent.
    pub(super) fn queue_named(&mut self, key: Vec<u8>) -> usize {
        if let Some(at) = self.queues.iter().position(|queue| queue.key == key) {
            return at;
        }
        let mut token = [0; 16];
        token[..8].copy_from_slice(&self.nonce.to_le_bytes());
        token[8..].copy_from_slice(&(self.queues.len() as u64 | 1 << 63).to_le_bytes());
        self.queues.push(OwnedQueue {
            key,
            token,
            stream: None,
            history: None,
            epoch: 0,
            settled: None,
            allocated: None,
            genesis: true,
            handle: None,
            owned: false,
            blocked: Blocked::No,
            cursor: None,
            reported: None,
        });
        self.queues.len() - 1
    }

    /// The intents that hold a place in a queue, in submission order. One whose Fate the host
    /// has not taken holds back the rest; a retained failure has left the queue.
    fn members(&self, queue: usize) -> impl Iterator<Item = usize> + '_ {
        (0..self.intents.len()).filter(move |&index| {
            let intent = &self.intents[index];
            intent.queue == Some(queue) && intent.retained.is_none()
        })
    }

    fn start_header(&self, entry: usize) -> usize {
        52 + self.place.entries[entry].want.identity.len() + 17
    }

    /// Turns a pending claim retry into a wait, now that the driver has said what time it is.
    pub(super) fn schedule_retry(&mut self, wall: u64, effects: &mut Vec<StepEffect>) {
        let Some(retry) = self.retry.take() else {
            return;
        };
        let anchor = self.clock_sample.unwrap_or(wall);
        let wait = match retry {
            Retry::After(ms) => ms,
            Retry::At(at) => {
                let now = self.sample.saturating_add(wall.saturating_sub(anchor));
                at.saturating_sub(now).max(1)
            }
        };
        self.effect(DriverRequest::WaitUntil(wall.saturating_add(wait)), effects);
    }

    /// Claims one queue that has work and no owner on this connection. Only one claim is
    /// outstanding at a time.
    pub(super) fn claim_queue(
        &mut self,
        effects: &mut Vec<StepEffect>,
        keyed_now: Option<u64>,
    ) -> Step {
        if self.claiming.is_some() {
            return Ok(());
        }
        let Some((history, branch)) = self.position_domain.clone() else {
            return Ok(());
        };
        for at in 0..self.queues.len() {
            let queue = &self.queues[at];
            if queue.owned || queue.blocked != Blocked::No {
                continue;
            }
            let head = self.members(at).next();
            if head.is_none_or(|index| self.intents[index].marks.settling) {
                continue;
            }
            if queue.stream.is_some() && queue.history != Some((history.clone(), branch)) {
                self.retire_queue(at, false)?;
            }
            if self.queues[at].stream.is_none() {
                let Some(now) = keyed_now else {
                    if !self.in_flight.iter().any(|(_, owed)| *owed == Owed::Clock) {
                        self.effect(DriverRequest::Clock, effects);
                    }
                    return Ok(());
                };
                let id = self.next_lane;
                self.next_lane += 1;
                let queue = &mut self.queues[at];
                queue.stream = Some(StreamId {
                    t: now,
                    n: self.nonce.wrapping_add(id),
                });
                queue.history = Some((history.clone(), branch));
            }
            let mut pending = Vec::new();
            for index in self.members(at) {
                let intent = &self.intents[index];
                if intent.marks.settling || intent.marks.position.is_none() {
                    continue;
                }
                let slot = match self.entries.get(intent.entry) {
                    Some(Entry::Ready(slot) | Entry::Resolve(slot, _)) => *slot,
                    _ => u32::MAX,
                };
                let header = self.start_header(intent.entry);
                pending.push(QueuePendingSize {
                    slot,
                    argument_bytes: intent.argument.len() as u32,
                    request_bytes: start_cost(intent.argument.len(), header, self.frame_limit)
                        .unwrap_or(u64::MAX),
                });
            }
            let queue = &mut self.queues[at];
            if queue.epoch == u64::MAX {
                return Err(CodecError::CountOverflow);
            }
            queue.epoch += 1;
            let mut generation = [0; 16];
            generation[..8].copy_from_slice(&self.nonce.to_le_bytes());
            let resume = ResumeQueue {
                history,
                branch,
                stream: queue.stream.clone().ok_or(CodecError::InvalidTag)?,
                binding: QueueBinding {
                    generation: tuple(generation),
                    token: tuple(queue.token),
                },
                epoch: queue.epoch,
                settled: queue.settled,
                allocated: queue.allocated,
                genesis: queue.genesis,
                pending,
            };
            self.claiming = Some(at);
            self.send(Frame::QueueResume(resume), effects);
            return Ok(());
        }
        Ok(())
    }

    /// Settles what the queue's retired stream may have run and starts it on a new stream.
    /// `genesis_refused` says the Store never held the stream, so the first waiting intent
    /// cannot run on it either.
    fn retire_queue(&mut self, at: usize, genesis_refused: bool) -> Step {
        let mut fates = Vec::new();
        let members: Vec<usize> = self.members(at).collect();
        for index in members {
            let intent = &mut self.intents[index];
            if intent.marks.settling {
                continue;
            }
            let ran = intent.marks.position.is_some() || intent.marks.marked;
            if !ran && !genesis_refused {
                break;
            }
            intent.marks.settling = true;
            fates.push(Fate {
                intent: intent.id.clone(),
                outcome: if ran {
                    FateOutcome::LocallyUnknown
                } else {
                    FateOutcome::LocalRefusal("HistoryUnavailable".into())
                },
            });
            if !ran {
                break;
            }
        }
        let queue = &mut self.queues[at];
        queue.stream = None;
        queue.history = None;
        queue.epoch = 0;
        queue.settled = None;
        queue.allocated = None;
        queue.genesis = true;
        queue.handle = None;
        queue.owned = false;
        queue.cursor = None;
        queue.reported = None;
        if !fates.is_empty() {
            self.publish_local(fates)?;
        }
        Ok(())
    }

    pub(super) fn queue_ready(
        &mut self,
        stream: StreamId,
        epoch: u64,
        status: QueuePlacementStatus,
        effects: &mut Vec<StepEffect>,
    ) -> Step {
        let at = self.claiming.ok_or(CodecError::InvalidTag)?;
        let queue = &self.queues[at];
        if queue.stream.as_ref() != Some(&stream) || queue.epoch != epoch {
            return Err(CodecError::InvalidTag);
        }
        match status {
            QueuePlacementStatus::Owned(handle, cursor, prefix) => {
                if cursor != queue.settled
                    || number(prefix) < number(cursor)
                    || number(prefix) > number(queue.allocated)
                {
                    return Err(CodecError::InvalidTag);
                }
                let queue = &mut self.queues[at];
                queue.handle = Some(handle);
                queue.owned = true;
                queue.genesis = false;
                queue.reported = cursor;
                self.claiming = None;
                let head = self.members(at).next();
                if let Some(index) = head {
                    let intent = &mut self.intents[index];
                    let marks = intent.marks;
                    if marks.marked && !marks.sent && !marks.settling {
                        intent.marks.settling = true;
                        let fate = Fate {
                            intent: intent.id.clone(),
                            outcome: FateOutcome::LocallyUnknown,
                        };
                        self.publish_local(vec![fate])?;
                    }
                }
            }
            QueuePlacementStatus::QueueFull | QueuePlacementStatus::TooEarly(_) => {
                self.claiming = None;
                self.queues[at].blocked = Blocked::Retry;
                if self.retry.is_none() {
                    self.retry = Some(match status {
                        QueuePlacementStatus::TooEarly(at) => Retry::At(at),
                        _ => Retry::After(25),
                    });
                }
                if !self.in_flight.iter().any(|(_, owed)| *owed == Owed::Clock) {
                    self.effect(DriverRequest::Clock, effects);
                }
            }
            QueuePlacementStatus::HistoryMissing => {
                self.claiming = None;
                let genesis = queue.genesis;
                self.retire_queue(at, genesis)?;
            }
            QueuePlacementStatus::QueueCapacity(position, _, _) => {
                if number(Some(position)) <= number(queue.settled)
                    || number(Some(position)) > number(queue.allocated)
                {
                    return Err(CodecError::InvalidTag);
                }
                self.claiming = None;
                self.queues[at].blocked = Blocked::Capacity;
            }
            QueuePlacementStatus::OwnershipLost | QueuePlacementStatus::InvalidCursor => {
                return Err(CodecError::InvalidTag);
            }
        }
        Ok(())
    }

    /// The intents of a queue that may go out now: a contiguous prefix of recovered intents
    /// within `min(64, positions)` unsettled positions, or a send-once head.
    fn eligible(&self, at: usize) -> Vec<usize> {
        let queue = &self.queues[at];
        let mut out = Vec::new();
        if !queue.owned || queue.handle.is_none() || queue.blocked != Blocked::No {
            return out;
        }
        let window = i128::from(self.queue_positions.min(64));
        let mut available = window - (number(queue.allocated) - number(queue.settled));
        let mut members = self.members(at).peekable();
        let Some(&first) = members.peek() else {
            return out;
        };
        for index in members {
            let intent = &self.intents[index];
            let marks = intent.marks;
            if marks.settling {
                break;
            }
            if self.sends_once(intent.entry) {
                if index == first && !marks.sent && !marks.marked {
                    out.push(index);
                }
                break;
            }
            if marks.sent {
                continue;
            }
            if marks.position.is_none() {
                if available <= 0 {
                    break;
                }
                available -= 1;
            }
            out.push(index);
        }
        out
    }

    /// Settled cursors for the queues this connection owns, up to `limit`. `defer` keeps a
    /// cursor back while the queue has a send in flight and positions to spare, because its
    /// next Call carries it.
    fn take_cursors(&mut self, limit: usize, defer: bool) -> Vec<SettledCursor> {
        let window = i128::from(self.queue_positions.min(64));
        let mut out = Vec::new();
        for at in 0..self.queues.len() {
            if out.len() >= limit {
                break;
            }
            let queue = &self.queues[at];
            let (Some(handle), Some(through)) = (queue.handle, queue.cursor) else {
                continue;
            };
            if !queue.owned {
                continue;
            }
            let in_flight = self
                .queue_sends
                .iter()
                .any(|send| send.queue == at && !send.once);
            if defer && in_flight && number(queue.allocated) - number(queue.reported) < window {
                continue;
            }
            out.push(SettledCursor {
                handle,
                epoch: queue.epoch,
                through,
            });
            let queue = &mut self.queues[at];
            queue.reported = Some(through);
            queue.cursor = None;
        }
        out
    }

    /// The credit the queues want: their sends in flight and every start that may go next,
    /// up to 256 calls, with `head` the cost of the first one the credit stopped.
    fn queue_demand(&self, head: u64) -> WindowWant {
        let mut calls = 0;
        let mut byte_count = 0;
        for send in self.queue_sends.iter().take(CALLS_MAX) {
            calls += 1;
            byte_count += send.cost;
        }
        'queues: for at in 0..self.queues.len() {
            for index in self.eligible(at) {
                if calls >= CALLS_MAX {
                    break 'queues;
                }
                let intent = &self.intents[index];
                let header = self.start_header(intent.entry);
                let length = intent.argument.len();
                let Some(cost) = start_cost(length, header, self.frame_limit).filter(|cost| {
                    length as u64 <= self.argument_limit && *cost <= u64::from(self.item_limit)
                }) else {
                    break;
                };
                calls += 1;
                byte_count += cost;
            }
        }
        WindowWant {
            calls: calls as u32,
            byte_count,
            head_bytes: head as u32,
        }
    }

    fn flush_starts(
        &mut self,
        starts: &mut Vec<CallStart>,
        physical: &mut usize,
        effects: &mut Vec<StepEffect>,
    ) {
        if starts.is_empty() {
            return;
        }
        let room = (self.frame_limit - *physical) / 24;
        let cursors = self.take_cursors(room.min(64), false);
        self.send(Frame::Call(std::mem::take(starts), cursors), effects);
        *physical = FRAME_HEADER as usize;
    }

    /// Claims and dispatches the owned queues within the credit, asking for a window when the
    /// credit stops them.
    pub(super) fn dispatch_queues(
        &mut self,
        credit: &CallCredit,
        effects: &mut Vec<StepEffect>,
        keyed_now: Option<u64>,
    ) -> Step {
        self.claim_queue(effects, keyed_now)?;
        let mut fates = Vec::new();
        let mut starts = Vec::new();
        let mut physical = FRAME_HEADER as usize;
        let mut sent_any = false;
        'queues: for at in 0..self.queues.len() {
            for index in self.eligible(at) {
                let intent = &self.intents[index];
                let marks = intent.marks;
                let once = self.sends_once(intent.entry);
                let slot = match &self.entries[intent.entry] {
                    Entry::Ready(slot) => *slot,
                    Entry::Resolve(slot, _) if marks.position.is_some() => *slot,
                    _ if marks.position.is_some() => u32::MAX,
                    _ => {
                        fates.push(self.refuse(index, "NoEntry"));
                        break;
                    }
                };
                let header = self.start_header(intent.entry);
                let length = intent.argument.len();
                let cost = start_cost(length, header, self.frame_limit);
                let Some(cost) = cost.filter(|cost| {
                    length as u64 <= self.argument_limit && *cost <= u64::from(self.item_limit)
                }) else {
                    if marks.position.is_none() {
                        fates.push(self.refuse(index, "WindowRefused"));
                    }
                    break;
                };
                if self.spent_calls >= credit.calls || cost > credit.byte_count - self.spent_bytes {
                    let demand = self.queue_demand(cost);
                    self.flush_starts(&mut starts, &mut physical, effects);
                    if self.window.as_ref() != Some(&demand) {
                        self.window = Some(demand.clone());
                        let cursors = self.take_cursors(64, false);
                        let window = Frame::Window(
                            self.credit_epoch,
                            demand,
                            self.spent_calls,
                            self.spent_bytes,
                            cursors,
                        );
                        self.send(window, effects);
                    }
                    sent_any = true;
                    break 'queues;
                }
                let id = self.spent_calls;
                let queue = &mut self.queues[at];
                let position = if once {
                    id
                } else if let Some(position) = marks.position {
                    position
                } else {
                    let next = successor(queue.allocated).ok_or(CodecError::CountOverflow)?;
                    queue.allocated = Some(next);
                    next
                };
                let item_header = (queue.handle.ok_or(CodecError::InvalidTag)?, queue.epoch);
                let intent = &mut self.intents[index];
                intent.marks.sent = true;
                intent.marks.send = Some(id);
                if once {
                    intent.marks.marked = true;
                } else {
                    intent.marks.position = Some(position);
                }
                self.queue_sends.push(QueueSend {
                    id,
                    order: intent.order,
                    queue: at,
                    handle: item_header.0,
                    epoch: item_header.1,
                    position,
                    once,
                    cost,
                });
                self.spent_calls += 1;
                self.spent_bytes += cost;
                sent_any = true;
                let size = header + length;
                if physical + size > self.frame_limit || starts.len() == CALLS_MAX {
                    self.flush_starts(&mut starts, &mut physical, effects);
                }
                let intent = &self.intents[index];
                let key = entry_key(&self.place.entries[intent.entry].want);
                let initial = length.min(self.frame_limit - FRAME_HEADER as usize - header);
                let item = QueueCallItem {
                    handle: item_header.0,
                    epoch: item_header.1,
                    key,
                    position,
                    slot,
                    deadline_ms: intent.deadline,
                    arg: intent.argument[..initial].to_vec(),
                    trace: None,
                };
                let start = if once {
                    CallStart::OnceStart(length as u32, item)
                } else {
                    CallStart::NumberedStart(length as u32, item)
                };
                if initial < length {
                    self.send(Frame::Call(vec![start], Vec::new()), effects);
                    let width = self.frame_limit - 20;
                    for offset in (initial..length).step_by(width) {
                        let end = offset + width.min(length - offset);
                        let bytes = self.intents[index].argument[offset..end].to_vec();
                        self.send(Frame::CallPiece(id, offset as u32, bytes), effects);
                    }
                    continue;
                }
                starts.push(start);
                physical += size;
            }
        }
        self.flush_starts(&mut starts, &mut physical, effects);
        if !sent_any {
            let cursors = self.take_cursors(64, true);
            if !cursors.is_empty() {
                let demand = self.window.clone().unwrap_or(WindowWant {
                    calls: 1,
                    byte_count: self.frame_limit as u64,
                    head_bytes: 0,
                });
                let window = Frame::Window(
                    self.credit_epoch,
                    demand,
                    self.spent_calls,
                    self.spent_bytes,
                    cursors,
                );
                self.send(window, effects);
            }
        }
        if !fates.is_empty() {
            self.publish_local(fates)?;
        }
        Ok(())
    }

    /// Applies one unit's queue replies. Returns the Fates in reply order and whether a
    /// request mismatch fences the session after the unit.
    pub(super) fn answer_queues(
        &mut self,
        rows: Vec<QueueReply>,
        version: u64,
    ) -> Step<(Vec<Fate>, bool)> {
        enum Plan {
            Retire,
            Retry,
            Mismatch(usize),
            Ambiguous,
            Terminal(usize, Outcome),
        }
        let mut plans: Vec<(usize, Plan)> = Vec::with_capacity(rows.len());
        let mut through: Vec<(usize, u64)> = Vec::new();
        let mut mismatch = false;
        for row in rows {
            let at = self
                .queue_sends
                .iter()
                .position(|send| send.id == row.send_id)
                .filter(|at| !plans.iter().any(|(seen, _)| seen == at))
                .ok_or(CodecError::InvalidTag)?;
            let send = &self.queue_sends[at];
            let (order, owner, once) = (send.order, send.queue, send.once);
            let queue = &self.queues[owner];
            if row.epoch != send.epoch || row.handle != send.handle || row.position != send.position
            {
                return Err(CodecError::InvalidTag);
            }
            if !send.current(queue) {
                plans.push((at, Plan::Retire));
                continue;
            }
            let intents = &self.intents;
            let intent = || {
                intents
                    .iter()
                    .position(|intent| intent.order == order && !intent.marks.settling)
                    .ok_or(CodecError::InvalidTag)
            };
            let outcome = match row.result {
                QueueResult::Settled(cursor) => {
                    if send.once
                        || number(Some(row.position)) > number(queue.settled)
                        || row.position > cursor
                    {
                        return Err(CodecError::InvalidTag);
                    }
                    plans.push((at, Plan::Retire));
                    continue;
                }
                QueueResult::RetryOnce(_) | QueueResult::OnceDecided(_) if !send.once => {
                    return Err(CodecError::InvalidTag);
                }
                QueueResult::Decided(_) | QueueResult::RetryNumbered(_) if send.once => {
                    return Err(CodecError::InvalidTag);
                }
                QueueResult::RetryNumbered(outcome) => {
                    if outcome == Outcome::Refused(Refusal::RequestMismatch) {
                        if mismatch {
                            return Err(CodecError::InvalidTag);
                        }
                        mismatch = true;
                        plans.push((at, Plan::Mismatch(intent()?)));
                    } else {
                        plans.push((at, Plan::Retry));
                    }
                    continue;
                }
                QueueResult::RetryOnce(_) => {
                    plans.push((at, Plan::Ambiguous));
                    continue;
                }
                QueueResult::Decided(outcome) | QueueResult::OnceDecided(outcome) => outcome,
            };
            if matches!(outcome, Outcome::InDoubt | Outcome::Abandoned) {
                if !send.once {
                    return Err(CodecError::InvalidTag);
                }
                plans.push((at, Plan::Ambiguous));
                continue;
            }
            if !once {
                let last = through
                    .iter()
                    .find(|(queue, _)| *queue == owner)
                    .map_or(queue.settled, |(_, position)| Some(*position));
                if number(Some(row.position)) <= number(last) {
                    plans.push((at, Plan::Retire));
                    continue;
                }
                if Some(row.position) != successor(last) {
                    return Err(CodecError::InvalidTag);
                }
                through.retain(|(queue, _)| *queue != owner);
                through.push((owner, row.position));
            }
            let index = intent()?;
            self.validate(&outcome, self.intents[index].entry, true)?;
            plans.push((at, Plan::Terminal(index, outcome)));
        }

        let mut fates = Vec::new();
        let mut retired = Vec::with_capacity(plans.len());
        for (at, plan) in plans {
            let send = &self.queue_sends[at];
            retired.push(send.id);
            let queue = send.queue;
            if let Some(intent) = self
                .intents
                .iter_mut()
                .find(|intent| intent.order == send.order && intent.marks.send == Some(send.id))
            {
                intent.marks.sent = false;
            }
            match plan {
                Plan::Retire | Plan::Retry => {}
                Plan::Ambiguous => self.queues[queue].owned = false,
                Plan::Mismatch(index) => {
                    let intent = &mut self.intents[index];
                    intent.marks.settling = true;
                    fates.push(Fate {
                        intent: intent.id.clone(),
                        outcome: FateOutcome::Runner(
                            Outcome::Refused(Refusal::RequestMismatch),
                            version,
                        ),
                    });
                }
                Plan::Terminal(index, outcome) => {
                    let intent = &mut self.intents[index];
                    intent.marks.settling = true;
                    fates.push(Fate {
                        intent: intent.id.clone(),
                        outcome: FateOutcome::Runner(outcome, version),
                    });
                }
            }
        }
        self.queue_sends.retain(|send| !retired.contains(&send.id));
        for (at, position) in through {
            let queue = &mut self.queues[at];
            queue.settled = Some(position);
            queue.cursor = Some(position);
        }
        Ok((fates, mismatch))
    }

    /// A send the Runner fenced: it retires without a Fate, and the queue is claimed again.
    pub(super) fn revoked(&mut self, id: u64) -> Step {
        let at = self
            .queue_sends
            .iter()
            .position(|send| send.id == id)
            .ok_or(CodecError::InvalidTag)?;
        let send = self.queue_sends.remove(at);
        if let Some(intent) = self
            .intents
            .iter_mut()
            .find(|intent| intent.order == send.order && intent.marks.send == Some(send.id))
        {
            intent.marks.sent = false;
        }
        let queue = &mut self.queues[send.queue];
        if send.current(queue) {
            queue.owned = false;
        }
        Ok(())
    }

    /// What a lost connection leaves of the queues: every owner and send is gone, and each
    /// intent keeps its position or its possibly-sent mark.
    pub(super) fn drop_owners(&mut self) {
        self.claiming = None;
        self.queue_sends.clear();
        for queue in &mut self.queues {
            queue.handle = None;
            queue.owned = false;
            queue.cursor = None;
            queue.blocked = Blocked::No;
        }
        self.retry = None;
        for intent in &mut self.intents {
            if intent.queue.is_some() {
                intent.marks.sent = false;
            }
        }
    }

    /// Releases the queues a `QueueFull` or `TooEarly` held back.
    pub(super) fn retry_claims(&mut self) {
        for queue in &mut self.queues {
            if queue.blocked == Blocked::Retry {
                queue.blocked = Blocked::No;
                queue.owned = false;
            }
        }
    }

    /// Forgets every queue's stream, for another principal.
    pub(super) fn forget_streams(&mut self) {
        self.drop_owners();
        for queue in &mut self.queues {
            queue.stream = None;
            queue.history = None;
            queue.epoch = 0;
            queue.settled = None;
            queue.allocated = None;
            queue.genesis = true;
            queue.reported = None;
            queue.blocked = Blocked::No;
        }
    }
}
