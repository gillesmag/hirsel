use super::units::{carrier, put_carrier};
use super::*;
use std::collections::BTreeMap;

impl Frame {
    fn continued_payload(&mut self) -> &mut Vec<u8> {
        match self {
            Self::Done { out, .. } | Self::Op { out, .. } => &mut out.payload,
            Self::Grant {
                body:
                    GrantBody::Exec(payload)
                    | GrantBody::Slot {
                        binding: payload, ..
                    },
                ..
            } => payload,
            _ => unreachable!(),
        }
    }
}

#[derive(Default)]
pub struct Encoder {
    task: Option<u64>,
    issued: BTreeMap<u64, u8>,
    positions: BTreeMap<u64, u64>,
    position: u64,
}
impl Encoder {
    /// A block's first frame that carries a task writes it (T set), so each
    /// block's frames read without the blocks before it.
    pub fn new_block(&mut self) {
        self.task = None;
    }
    pub fn position(&self) -> u64 {
        self.position
    }
    pub fn count(&mut self) {
        self.position += 1;
    }
    fn task(&mut self, out: &mut Vec<u8>, head_at: usize, task: u64) {
        if self.task != Some(task) {
            out[head_at] |= T;
            put_varint(out, task);
            self.task = Some(task);
        }
    }
    /// The frame's bytes and the DATA frames that continue its payload. A
    /// writer may close its block between them, never inside one.
    pub fn frame(&mut self, f: &Frame) -> Result<(Vec<u8>, Vec<Vec<u8>>), Corrupt> {
        let mut out = Vec::new();
        let mut rest = Vec::new();
        self.frame_into(f, &mut out, &mut rest)?;
        let data = rest
            .into_iter()
            .map(|chunk| {
                let mut d = Vec::new();
                put_data(&mut d, chunk);
                d
            })
            .collect();
        Ok((out, data))
    }
    pub fn frame_into<'f>(
        &mut self,
        f: &'f Frame,
        out: &mut Vec<u8>,
        rest: &mut Vec<&'f [u8]>,
    ) -> Result<(), Corrupt> {
        let done_op = match f {
            Frame::Issue {
                op, send_target, ..
            } => {
                let is_send = *op == op::CONN_SEND;
                if send_target.is_some() != is_send
                    || send_target.is_some_and(|t| t.conn_ordinal == 0)
                {
                    return Err(Corrupt);
                }
                0
            }
            Frame::Done { task, out: o, .. } => {
                let op = *self.issued.get(task).ok_or(Corrupt)?;
                o.encodable(op)?;
                op
            }
            Frame::Op { op, out: o, .. } => {
                o.encodable(*op)?;
                0
            }
            Frame::Take { body, .. }
                if body
                    .settlement()
                    .is_some_and(|at| !self.positions.contains_key(&at)) =>
            {
                return Err(Corrupt);
            }
            _ => 0,
        };
        let start = out.len();
        self.position += if let Frame::Repeat { count } = f {
            *count
        } else {
            1
        };
        match f {
            Frame::Wait { gap, task } => {
                out.push(F_WAIT);
                put_varint(out, *gap);
                self.task(out, start, *task);
            }
            Frame::Issue {
                task,
                op,
                object,
                args,
                send_target,
            } => {
                out.push(F_ISSUE);
                self.task(out, start, *task);
                out.push(*op);
                put_varint(out, *object);
                args.encode(out);
                if let Some(target) = send_target {
                    out.extend_from_slice(&target.inbox_stream.to_le_bytes());
                    put_varint(out, target.conn_ordinal);
                }
                self.issued.insert(*task, *op);
                if *op == op::CONN_SEND {
                    self.positions.insert(self.position, *task);
                }
            }
            Frame::Done { gap, task, out: o } => {
                out.push(F_DONE | PUMP);
                put_varint(out, *gap);
                self.task(out, start, *task);
                self.issued.remove(task);
                o.encode(done_op, out, rest);
            }
            Frame::Op {
                task,
                op,
                object,
                args,
                out: o,
            } => {
                out.push(F_OP);
                self.task(out, start, *task);
                out.push(*op);
                put_varint(out, *object);
                args.encode(out);
                o.encode(*op, out, rest);
            }
            Frame::Wake { gap, task, reason } => {
                out.push(F_WAKE | PUMP);
                put_varint(out, *gap);
                self.task(out, start, *task);
                out.push(*reason as u8);
            }
            Frame::Cancel { gap, task } => {
                out.push(F_CANCEL | PUMP);
                put_varint(out, *gap);
                self.task(out, start, *task);
            }
            Frame::Turn { gap, task, slice } => {
                out.push(if *slice { F_TURN | SLICE } else { F_TURN });
                put_varint(out, *gap);
                self.task(out, start, *task);
            }
            Frame::Retired {
                gap,
                task,
                stream,
                pool,
                point,
                count,
            } => {
                out.push(F_RETIRED | point.bit());
                put_varint(out, *gap);
                self.task(out, start, *task);
                out.extend_from_slice(&stream.to_le_bytes());
                put_varint(out, *pool);
                put_varint(out, *count);
            }
            Frame::Observe {
                gap,
                task,
                point,
                phase,
                observation,
            } => {
                out.push(F_OBSERVE | point.bit());
                put_varint(out, *gap);
                self.task(out, start, *task);
                out.push(*phase as u8);
                observation.encode(out);
            }
            Frame::Choose { gap, index } => put_choose(out, *gap, *index),
            Frame::Grant { gap, body } => {
                out.push(F_GRANT);
                put_varint(out, *gap);
                body.encode(out, rest);
            }
            Frame::Repeat { count } => put_repeat(out, *count),
            Frame::Take {
                gap,
                point,
                count,
                body,
            } => {
                out.push(F_TAKE | point.bit());
                put_varint(out, *gap);
                put_varint(out, *count);
                put_carrier(out, body.bytes(), rest);
                if let Some(task) = body.settlement().and_then(|at| self.positions.remove(&at)) {
                    self.issued.remove(&task);
                }
            }
            Frame::HelperEnd { gap, ending } => {
                out.push(F_END);
                put_varint(out, *gap);
                out.push(END_COMPLETE);
                out.push(ending.kind().tag());
                put_carrier(out, ending.body(), rest);
            }
            Frame::End { gap, ending: e } => {
                out.push(F_END);
                put_varint(out, *gap);
                out.push(END_COMPLETE);
                e.put(out);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Decoder {
    task: Option<u64>,
    issued: BTreeMap<u64, u8>,
    positions: BTreeMap<u64, u64>,
    position: u64,
    helper: bool,
    entry: Option<Entry>,
    carrier: Option<OpenCarrier>,
    open: Option<(Frame, usize, u8)>,
    pub physical: bool,
}

enum CarrierKind {
    Entry {
        parent: u32,
        spawn: u64,
    },
    Take {
        gap: u64,
        point: TakePoint,
        count: u64,
    },
    End {
        gap: u64,
        kind: EndKind,
    },
}

struct OpenCarrier {
    kind: CarrierKind,
    total: usize,
    bytes: Vec<u8>,
}

impl OpenCarrier {
    fn start(kind: CarrierKind, c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        let (total, first) = carrier(c)?;
        Ok(Self {
            kind,
            total,
            bytes: first.to_vec(),
        })
    }

    fn add(&mut self, chunk: &[u8]) -> Result<(), Corrupt> {
        if chunk.len() > self.total - self.bytes.len() {
            return Err(Corrupt);
        }
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }
}

impl Decoder {
    pub(super) fn helper(payload: &[u8]) -> Result<Self, Corrupt> {
        let mut decoder = Self {
            helper: true,
            ..Self::default()
        };
        let mut c = Cursor::new(payload);
        let kind = CarrierKind::Entry {
            parent: c.u32()?,
            spawn: c.u64()?,
        };
        let pending = OpenCarrier::start(kind, &mut c)?;
        if !c.done() {
            return Err(Corrupt);
        }
        decoder.complete_carrier(pending)?;
        Ok(decoder)
    }

    pub fn take_entry(&mut self) -> Option<Entry> {
        self.entry.take()
    }

    fn complete_carrier(&mut self, pending: OpenCarrier) -> Result<Option<Frame>, Corrupt> {
        if pending.bytes.len() != pending.total {
            self.carrier = Some(pending);
            return Ok(None);
        }
        let OpenCarrier { kind, bytes, .. } = pending;
        match kind {
            CarrierKind::Entry { parent, spawn } => {
                self.entry = Some(Entry::decode(parent, spawn, bytes)?);
                Ok(None)
            }
            CarrierKind::Take { gap, point, count } => {
                let body = TakeBody::decode(bytes)?;
                if let Some(position) = body.settlement() {
                    let task = self.positions.remove(&position).ok_or(Corrupt)?;
                    self.issued.remove(&task).ok_or(Corrupt)?;
                }
                Ok(Some(Frame::Take {
                    gap,
                    point,
                    count,
                    body,
                }))
            }
            CarrierKind::End { gap, kind } => {
                let ending = HelperEnding::decode(kind, bytes)?;
                Ok(Some(Frame::HelperEnd { gap, ending }))
            }
        }
    }

    fn task(&mut self, head: u8, c: &mut Cursor) -> Result<u64, Corrupt> {
        if head & T != 0 {
            let t = c.varint()?;
            self.task = Some(t);
            Ok(t)
        } else {
            self.task.ok_or(Corrupt)
        }
    }
    pub fn block(&mut self, payload: &[u8], end: bool) -> Result<Vec<Frame>, Corrupt> {
        let (frames, status) = self.block_prefix(payload, end);
        status.map(|()| frames)
    }

    pub fn block_prefix(&mut self, payload: &[u8], end: bool) -> (Vec<Frame>, Result<(), Corrupt>) {
        let mut frames = Vec::new();
        let status = self.decode_block(payload, end, &mut frames);
        (frames, status)
    }

    fn decode_block(
        &mut self,
        payload: &[u8],
        end: bool,
        frames: &mut Vec<Frame>,
    ) -> Result<(), Corrupt> {
        let mut c = Cursor::new(payload);
        self.task = None;
        let mut chooses = [None, None];
        let mut count = 0;
        while !c.done() {
            let head = c.u8()?;
            let kind = head & 0x0f;
            let pump = head & PUMP != 0;
            let allows_pump = matches!(
                kind,
                F_DONE | F_WAKE | F_CANCEL | F_OBSERVE | F_RETIRED | F_TAKE
            );
            if head & !(0x0f | T | PUMP | SLICE) != 0
                || head & SLICE != 0 && kind != F_TURN
                || pump && !allows_pump
                || !pump && matches!(kind, F_DONE | F_WAKE | F_CANCEL)
            {
                return Err(Corrupt);
            }
            let has_task = matches!(
                kind,
                F_ISSUE
                    | F_DONE
                    | F_OP
                    | F_WAKE
                    | F_CANCEL
                    | F_WAIT
                    | F_RETIRED
                    | F_TURN
                    | F_OBSERVE
            );
            if head & T != 0 && !has_task {
                return Err(Corrupt);
            }
            if self.unfinished() && kind != F_DATA {
                return Err(Corrupt);
            }
            if kind == F_REPEAT {
                let n = c.varint()?;
                let [Some(two_back), Some(one_back)] = chooses else {
                    return Err(Corrupt);
                };
                if n == 0 || n > (MAX_FRAMES - count) as u64 {
                    return Err(Corrupt);
                }
                count += n as usize;
                self.position = self.position.checked_add(n).ok_or(Corrupt)?;
                if self.physical {
                    frames.push(Frame::Repeat { count: n });
                } else {
                    let pair = [two_back, one_back];
                    for i in 0..n {
                        let (gap, index) = pair[(i % 2) as usize];
                        frames.push(Frame::Choose { gap, index });
                    }
                }
                chooses = [None, None];
                continue;
            }
            count += 1;
            if count > MAX_FRAMES {
                return Err(Corrupt);
            }
            if kind != F_CHOOSE {
                chooses = [None, None];
            }
            let frame = match kind {
                F_WAIT => Frame::Wait {
                    gap: c.varint()?,
                    task: self.task(head, &mut c)?,
                },
                F_TURN => Frame::Turn {
                    gap: c.varint()?,
                    task: self.task(head, &mut c)?,
                    slice: head & SLICE != 0,
                },
                F_ISSUE => {
                    let task = self.task(head, &mut c)?;
                    let op = c.u8()?;
                    let object = c.varint()?;
                    let args = Args::decode(&mut c)?;
                    if op == op::MEDIA_CAPTURE {
                        crate::media::validate_args(&args)?;
                    }
                    if matches!(
                        op,
                        op::UNIT_SPAWN
                            | op::CONN_TRY_SEND
                            | op::UNIT_CANCEL
                            | op::POST_PUBLISH
                            | op::PORT_REPLY
                            | op::PORT_FILL
                            | op::CLOCK_IDLE
                    ) || call_part(op)
                        || (op == op::PORT_NEXT
                            && !matches!(&args, Args::Literal(bytes) if bytes.is_empty() || bytes == &[1]))
                        || (op == op::CONN_SEND && args.recorded_spare().is_some())
                    {
                        return Err(Corrupt);
                    }
                    let send_target = if op == op::CONN_SEND {
                        let inbox_stream = c.u32()?;
                        let conn_ordinal = c.varint()?;
                        if conn_ordinal == 0 {
                            return Err(Corrupt);
                        }
                        self.positions
                            .insert(self.position.checked_add(1).ok_or(Corrupt)?, task);
                        Some(SendTarget {
                            inbox_stream,
                            conn_ordinal,
                        })
                    } else {
                        None
                    };
                    if self.issued.insert(task, op).is_some() {
                        return Err(Corrupt);
                    }
                    Frame::Issue {
                        task,
                        op,
                        object,
                        args,
                        send_target,
                    }
                }
                F_DONE => {
                    let gap = c.varint()?;
                    let task = self.task(head, &mut c)?;
                    let op = self.issued.remove(&task).ok_or(Corrupt)?;
                    if op == op::CONN_SEND {
                        return Err(Corrupt);
                    }
                    let (out, needs) = Out::decode(op, &mut c)?;
                    let f = Frame::Done { gap, task, out };
                    let Some(frame) = self.complete(f, needs, op)? else {
                        continue;
                    };
                    frame
                }
                F_OP => {
                    let task = self.task(head, &mut c)?;
                    let op = c.u8()?;
                    let object = c.varint()?;
                    let args = Args::decode(&mut c)?;
                    if op == op::MEDIA_CAPTURE {
                        crate::media::validate_args(&args)?;
                    }
                    if (matches!(
                        op,
                        op::UNIT_SPAWN
                            | op::CONN_SEND
                            | op::CONN_TRY_SEND
                            | op::UNIT_CANCEL
                            | op::POST_PUBLISH
                    ) && args.recorded_spare().is_some())
                        || op == op::PORT_NEXT
                        || call_part(op)
                        || (op == op::UNIT_SPAWN && object != 0)
                        || (op == op::UNIT_CANCEL && args != Args::Literal(Vec::new()))
                        || (op == op::POST_PUBLISH
                            && (object == 0 || args != Args::Literal(Vec::new())))
                    {
                        return Err(Corrupt);
                    }
                    let (out, needs) = Out::decode(op, &mut c)?;
                    let f = Frame::Op {
                        task,
                        op,
                        object,
                        args,
                        out,
                    };
                    let Some(frame) = self.complete(f, needs, op)? else {
                        continue;
                    };
                    frame
                }
                F_WAKE => {
                    let gap = c.varint()?;
                    Frame::Wake {
                        gap,
                        task: self.task(head, &mut c)?,
                        reason: WakeReason::read(&mut c)?,
                    }
                }
                F_CANCEL => {
                    let gap = c.varint()?;
                    Frame::Cancel {
                        gap,
                        task: self.task(head, &mut c)?,
                    }
                }
                F_RETIRED => {
                    let gap = c.varint()?;
                    let task = self.task(head, &mut c)?;
                    let stream = c.u32()?;
                    let pool = c.varint()?;
                    if pool < 2 {
                        return Err(Corrupt);
                    }
                    Frame::Retired {
                        gap,
                        task,
                        stream,
                        pool,
                        point: TakePoint::from_head(head),
                        count: c.varint()?,
                    }
                }
                F_OBSERVE => {
                    let gap = c.varint()?;
                    let task = self.task(head, &mut c)?;
                    let phase = Phase::read(&mut c)?;
                    let observation = Observation::decode(phase, &mut c)?;
                    Frame::Observe {
                        gap,
                        task,
                        point: TakePoint::from_head(head),
                        phase,
                        observation,
                    }
                }
                F_CHOOSE => {
                    let (gap, index) = (c.varint()?, c.varint()?);
                    chooses = [chooses[1], Some((gap, index))];
                    Frame::Choose { gap, index }
                }
                F_GRANT => {
                    let gap = c.varint()?;
                    let (body, needs) = GrantBody::decode(&mut c)?;
                    let frame = Frame::Grant { gap, body };
                    if needs == 0 {
                        frame
                    } else {
                        let Some(frame) = self.complete(frame, needs, 0)? else {
                            continue;
                        };
                        frame
                    }
                }
                F_DATA => {
                    let chunk = c.bytes()?;
                    if chunk.is_empty() || chunk.len() > PAYLOAD_CHUNK {
                        return Err(Corrupt);
                    }
                    if let Some(mut pending) = self.carrier.take() {
                        pending.add(chunk)?;
                        let Some(frame) = self.complete_carrier(pending)? else {
                            continue;
                        };
                        frame
                    } else {
                        let (mut f, needs, op) = self.open.take().ok_or(Corrupt)?;
                        f.continued_payload().extend_from_slice(chunk);
                        let Some(frame) = self.complete(f, needs, op)? else {
                            continue;
                        };
                        frame
                    }
                }
                F_TAKE => {
                    let kind = CarrierKind::Take {
                        gap: c.varint()?,
                        point: TakePoint::from_head(head),
                        count: c.varint()?,
                    };
                    let pending = OpenCarrier::start(kind, &mut c)?;
                    let Some(frame) = self.complete_carrier(pending)? else {
                        continue;
                    };
                    frame
                }
                F_END => {
                    let gap = c.varint()?;
                    if c.u8()? != END_COMPLETE {
                        return Err(Corrupt);
                    }
                    let kind = EndKind::read(c.u8()?)?;
                    if self.helper {
                        let pending = OpenCarrier::start(CarrierKind::End { gap, kind }, &mut c)?;
                        let Some(frame) = self.complete_carrier(pending)? else {
                            continue;
                        };
                        if !end || !c.done() {
                            return Err(Corrupt);
                        }
                        self.position = self.position.checked_add(1).ok_or(Corrupt)?;
                        frames.push(frame);
                        continue;
                    }
                    if !end {
                        return Err(Corrupt);
                    }
                    let ending = Ending::read(kind, &mut c)?;
                    if !c.done() {
                        return Err(Corrupt);
                    }
                    Frame::End { gap, ending }
                }
                _ => return Err(Corrupt),
            };
            if matches!(frame, Frame::HelperEnd { .. }) && (!end || !c.done()) {
                return Err(Corrupt);
            }
            self.position = self.position.checked_add(1).ok_or(Corrupt)?;
            frames.push(frame);
        }
        if end
            && !matches!(
                frames.last(),
                Some(Frame::End { .. } | Frame::HelperEnd { .. })
            )
        {
            return Err(Corrupt);
        }
        Ok(())
    }
    fn complete(&mut self, mut f: Frame, needs: usize, op: u8) -> Result<Option<Frame>, Corrupt> {
        match f.continued_payload().len().cmp(&needs) {
            std::cmp::Ordering::Less => {
                self.open = Some((f, needs, op));
                Ok(None)
            }
            std::cmp::Ordering::Equal => {
                if let Frame::Done { out, .. } | Frame::Op { out, .. } = &f
                    && super::payload::slot_op(op)
                {
                    super::payload::slot_payload(op, out.status == Status::Ok, &out.payload)?;
                }
                if let Frame::Grant {
                    body: GrantBody::Slot { kind, binding },
                    ..
                } = &f
                {
                    super::grant::slot_binding(*kind, binding)?;
                }
                Ok(Some(f))
            }
            std::cmp::Ordering::Greater => Err(Corrupt),
        }
    }
    pub fn unfinished(&self) -> bool {
        self.open.is_some() || self.carrier.is_some()
    }
}

fn call_part(op: u8) -> bool {
    matches!(
        op,
        op::CALL_WORD | op::CALL_PAYLOAD | op::CALL_PAYLOAD_PREFIX
    )
}
