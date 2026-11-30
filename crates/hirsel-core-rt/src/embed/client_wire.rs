//! Inbound WebSocket framing, `Batch`/`Reset`/`Live`/`Ended` handling, and lane pumping.
use super::*;
use std::{
    collections::{BTreeSet, hash_map::RandomState},
    hash::{BuildHasher, Hasher},
    sync::atomic::AtomicU64,
};

fn next_unique_stream_n() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(seq);
    h.finish()
}

impl ClientEngine {
    /// Entry point invoked by [`super::dial::Transport`] for every in-process transport event.
    /// Returns `true` when inbound reading on `session` should be paused for backpressure.
    pub(crate) fn on_transport_event(&self, event: TransportEvent) -> bool {
        match event {
            TransportEvent::DialAccepted { session } => {
                let mut sessions = self.sessions.lock().unwrap();
                let Some(st) = sessions.get_mut(&session) else {
                    return false;
                };
                let epoch = st.phase.epoch();
                let ctx = StepContext {
                    wants: self.wants.len(),
                    has_credential_source: false,
                };
                let tr = kernel::step(st.phase.clone(), Event::SocketOpen { epoch }, ctx);
                st.phase = tr.phase;
                if tr.actions.contains(&Action::SendHello) {
                    st.demand = self.call_demand(st);
                    let hello = Frame::Hello(st.credential.clone(), self.wants.clone(), st.demand);
                    self.send_frames(st, vec![hello]);
                }
                false
            }
            TransportEvent::DialRefused { session, code } => {
                self.end_session_from_place(session, SessionEnd::DialRefused(code));
                false
            }
            TransportEvent::PeerClosed { session } => {
                self.end_session_from_place(session, SessionEnd::ClosedByPlace(1006));
                false
            }
            TransportEvent::InboundBytes { session, bytes } => {
                self.handle_inbound_bytes(session, &bytes)
            }
        }
    }

    fn handle_inbound_bytes(&self, session: u64, bytes: &[u8]) -> bool {
        let mut outbound_raw: Vec<Vec<u8>> = Vec::new();
        let mut outbound_frames: Vec<Frame> = Vec::new();
        let mut end = None;
        let mut pause_reads = false;

        {
            let mut sessions = self.sessions.lock().unwrap();
            let Some(st) = sessions.get_mut(&session) else {
                return false;
            };
            if st.closed {
                return false;
            }
            st.decoder.push(bytes);
            while let Some(ev) = st.decoder.pop() {
                match ev {
                    WsEvent::Ping(payload) => {
                        outbound_raw.push(ws::encode_pong(&payload));
                    }
                    WsEvent::Pong(_) => {}
                    WsEvent::Close(code) => {
                        end = Some(SessionEnd::ClosedByPlace(code));
                        break;
                    }
                    WsEvent::ProtocolError(code) => {
                        end = Some(SessionEnd::ClosedByPlace(code));
                        break;
                    }
                    WsEvent::Binary(payload) => match Frame::decode(&payload) {
                        Ok(Frame::SubjectTooLong { limit, actual }) => {
                            end = Some(if matches!(st.phase, Phase::AwaitWelcome { .. }) {
                                SessionEnd::SubjectTooLong { limit, actual }
                            } else {
                                SessionEnd::ClosedByPlace(1008)
                            });
                            break;
                        }
                        Ok(frame) => {
                            let (more, paused) = self.handle_frame_locked(st, frame);
                            outbound_frames.extend(more);
                            if paused {
                                pause_reads = true;
                            }
                        }
                        Err(_) => {
                            end = Some(SessionEnd::ClosedByPlace(1007));
                            break;
                        }
                    },
                }
            }
            if let Some(t) = self.transport.lock().unwrap().as_ref() {
                for bytes in outbound_raw {
                    t.send_cmd(TransportCmd::SendBytes { session, bytes });
                }
            }
            self.send_frames(st, outbound_frames);
        }
        if let Some(end) = end {
            self.end_session_from_place(session, end);
        }
        pause_reads
    }

    fn handle_frame_locked(&self, st: &mut SessionState, frame: Frame) -> (Vec<Frame>, bool) {
        match frame {
            Frame::Credit(epoch, grant) => {
                if st.wire_epoch == Some(epoch)
                    && grant.calls >= st.grant.calls
                    && grant.byte_count >= st.grant.byte_count
                {
                    st.grant = grant;
                    return (self.pump_calls_locked(st), false);
                }
                return (Vec::new(), false);
            }
            Frame::WindowRefused(epoch, head, max) => {
                if st.wire_epoch != Some(epoch) || self.call_demand(st).head_bytes != head {
                    return (Vec::new(), false);
                }
                if let Some(call) = st.call_queue.pop_front() {
                    let mut bytes = crate::embed::codec::Writer::new();
                    Outcome::Refused(Refusal::Budget(crate::embed::codec::Room {
                        requested: u64::from(head),
                        available: u64::from(max),
                    }))
                    .encode(&mut bytes);
                    self.account.refund(call.charge);
                    let paused = self.deliver_call(st, call.host_call, bytes.out);
                    st.demand = WindowWant::default();
                    return (self.pump_calls_locked(st), paused);
                }
                return (Vec::new(), false);
            }
            _ => {}
        }
        let ctx = StepContext {
            wants: self.wants.len(),
            has_credential_source: false,
        };
        let epoch = st.phase.epoch();
        let tr = kernel::step(st.phase.clone(), Event::Frame { epoch, frame }, ctx);
        st.phase = tr.phase;
        let mut to_send = Vec::new();
        let mut pause_reads = false;

        for action in tr.actions {
            match action {
                Action::BindWelcome(Frame::Welcome {
                    epoch,
                    grant,
                    frame_max,
                    target,
                    now_ms,
                    ..
                }) => {
                    st.welcome_target = Some(target.clone());
                    *self.last_welcome_target.lock().unwrap() = Some(target);
                    st.stream_birth_ms = now_ms;
                    st.wire_epoch = Some(epoch);
                    st.grant = grant;
                    st.max_frame = st.max_frame.min(frame_max as usize);
                    let width = 256;
                    let tr2 = kernel::step(
                        st.phase.clone(),
                        Event::WelcomeBound {
                            epoch: st.phase.epoch(),
                            at: 0,
                            width,
                        },
                        ctx,
                    );
                    st.phase = tr2.phase;
                    if tr2
                        .actions
                        .iter()
                        .any(|a| matches!(a, Action::BecomeReady { .. }))
                    {
                        to_send.extend(self.on_ready_locked(st));
                    }
                }
                Action::BecomeReady { .. } => {
                    to_send.extend(self.on_ready_locked(st));
                }
                Action::Update(update_frame) => {
                    let (more, paused) = self.apply_update_locked(st, update_frame);
                    to_send.extend(more);
                    if paused {
                        pause_reads = true;
                    }
                }
                _ => {}
            }
        }
        (to_send, pause_reads)
    }

    fn on_ready_locked(&self, st: &mut SessionState) -> Vec<Frame> {
        let mut out = Vec::new();
        // Send any subscriptions/rooms that were opened before Welcome/Placed completed.
        for sub in st.wire_subs.values() {
            out.push(Frame::Subscribe(
                sub.wire_sub,
                sub.want,
                sub.args.clone(),
                None,
            ));
        }
        out.extend(self.pump_calls_locked(st));
        out
    }

    pub(super) fn pump_calls_locked(&self, st: &mut SessionState) -> Vec<Frame> {
        let mut out = Vec::new();
        if !matches!(st.phase, Phase::Ready { .. }) {
            return out;
        }
        let ctx = StepContext {
            wants: self.wants.len(),
            has_credential_source: false,
        };
        self.request_window(st, &mut out);
        let width = st.grant.calls.min(256) as usize;
        while st.lanes.len() < width {
            let lane_id = st.lanes.len() as u32;
            let stream = StreamId {
                t: st.stream_birth_ms,
                n: next_unique_stream_n(),
            };
            st.lanes.push(StreamLane::new(lane_id, stream));
        }
        // First replay any pending non-inflight lane calls (e.g. after reconnect).
        for lane_idx in 0..st.lanes.len() {
            if st.lanes[lane_idx].retired {
                continue;
            }
            if st.lanes[lane_idx]
                .pending
                .as_ref()
                .is_some_and(|p| !p.inflight)
            {
                let size = 36 + st.lanes[lane_idx].pending.as_ref().unwrap().args.len() as u64;
                if !self.can_send(st, size) {
                    break;
                }
                let lane_id = st.lanes[lane_idx].id;
                let epoch = st.phase.epoch();
                let tr = kernel::step(
                    st.phase.clone(),
                    Event::PrepareCall {
                        epoch,
                        lane: lane_id,
                    },
                    ctx,
                );
                st.phase = tr.phase;
                if tr
                    .actions
                    .iter()
                    .any(|a| matches!(a, Action::RunPrepare { .. }))
                {
                    let tr2 = kernel::step(
                        st.phase.clone(),
                        Event::SendCall {
                            epoch,
                            lane: lane_id,
                            delivery: Attempt::WebSocket,
                        },
                        ctx,
                    );
                    st.phase = tr2.phase;
                    let stream = st.lanes[lane_idx].stream;
                    if let Some(p) = st.lanes[lane_idx].pending.as_mut() {
                        p.inflight = true;
                        out.push(Frame::single_call(
                            stream,
                            p.p,
                            p.want,
                            p.deadline_ms,
                            p.args.clone(),
                        ));
                        st.spent_calls += 1;
                        st.spent_bytes += size;
                    }
                }
            }
        }
        while let Some(call) = st.call_queue.front() {
            let local = self.wants[call.want as usize]
                .recovery
                .is_some_and(Recovery::local);
            let size = (if local { 20 } else { 36 }) + call.args.len() as u64;
            if !self.can_send(st, size) {
                break;
            }
            if local {
                let item = st.call_queue.pop_front().unwrap();
                st.next_local += 1;
                let id = st.next_local;
                out.push(Frame::Call(
                    Vec::new(),
                    vec![LocalItem {
                        id,
                        slot: item.want,
                        deadline_ms: item.deadline_ms,
                        arg: item.args.clone(),
                    }],
                ));
                st.local.insert(id, item);
                st.spent_calls += 1;
                st.spent_bytes += size;
                continue;
            }
            let free_idx = st
                .lanes
                .iter()
                .position(|l| !l.retired && l.pending.is_none() && !st.phase.lane_owed(l.id));
            let Some(idx) = free_idx else {
                break;
            };
            let lane_id = st.lanes[idx].id;
            let epoch = st.phase.epoch();
            let tr = kernel::step(
                st.phase.clone(),
                Event::PrepareCall {
                    epoch,
                    lane: lane_id,
                },
                ctx,
            );
            st.phase = tr.phase;
            if !tr
                .actions
                .iter()
                .any(|a| matches!(a, Action::RunPrepare { .. }))
            {
                break;
            }
            let queued = st.call_queue.pop_front().unwrap();
            let tr2 = kernel::step(
                st.phase.clone(),
                Event::SendCall {
                    epoch,
                    lane: lane_id,
                    delivery: Attempt::WebSocket,
                },
                ctx,
            );
            st.phase = tr2.phase;
            let p_num = st.lanes[idx].next;
            let stream = st.lanes[idx].stream;
            out.push(Frame::single_call(
                stream,
                p_num,
                queued.want,
                queued.deadline_ms,
                queued.args.clone(),
            ));
            st.spent_calls += 1;
            st.spent_bytes += size;
            st.lanes[idx].pending = Some(PendingLaneCall {
                p: p_num,
                want: queued.want,
                deadline_ms: queued.deadline_ms,
                args: queued.args,
                inflight: true,
                host_call: Some(queued.host_call),
                charge: queued.charge,
            });
        }
        out
    }

    fn can_send(&self, st: &SessionState, bytes: u64) -> bool {
        st.spent_calls < st.grant.calls
            && bytes <= st.grant.byte_count - st.spent_bytes
            && bytes + 12 <= st.max_frame as u64
    }

    fn call_demand(&self, st: &SessionState) -> WindowWant {
        let mut want = WindowWant::default();
        let mut add = |bytes: u64, queued: bool| {
            if want.calls >= 256 {
                return;
            }
            want.calls += 1;
            want.byte_count += bytes;
            if queued && want.head_bytes == 0 {
                want.head_bytes = u32::try_from(bytes).unwrap_or(u32::MAX);
            }
        };
        for pending in st.lanes.iter().filter_map(|lane| lane.pending.as_ref()) {
            add(36 + pending.args.len() as u64, !pending.inflight);
        }
        for inflight in st.local.values() {
            add(20 + inflight.args.len() as u64, false);
        }
        for queued in &st.call_queue {
            let overhead = if self.wants[queued.want as usize]
                .recovery
                .is_some_and(Recovery::local)
            {
                20
            } else {
                36
            };
            add(overhead + queued.args.len() as u64, true);
        }
        want
    }

    fn request_window(&self, st: &mut SessionState, out: &mut Vec<Frame>) {
        let Some(epoch) = st.wire_epoch else {
            return;
        };
        let demand = self.call_demand(st);
        if st.demand != demand {
            st.demand = demand;
            out.push(Frame::Window(epoch, demand, st.spent_calls, st.spent_bytes));
        }
    }

    fn apply_update_locked(&self, st: &mut SessionState, frame: Frame) -> (Vec<Frame>, bool) {
        let mut out = Vec::new();
        let mut pause_reads = false;
        let ctx = StepContext {
            wants: self.wants.len(),
            has_credential_source: false,
        };
        match frame {
            Frame::Batch {
                version,
                groups,
                outcomes,
                local,
            } => {
                let epoch = st.phase.epoch();
                let tr = kernel::step(
                    st.phase.clone(),
                    Event::AdvanceVersion { epoch, version },
                    ctx,
                );
                st.phase = tr.phase;

                // 1. Apply subscription groups.
                // Groups apply in wire order: a Complete replaces the image from empty.
                // runner.Grant encodes Denied as the little-endian u32 tag 0.
                const DENIED: &[u8] = &[0; 4];
                let revocations: BTreeSet<_> = groups
                    .iter()
                    .filter_map(|group| {
                        let wire = group.sub();
                        let sub = st.wire_subs.get(&wire)?;
                        (sub.is_room
                            && group.value() == Some(DENIED)
                            && sub.image.value() != Some(DENIED))
                        .then_some(wire)
                    })
                    .collect();
                let mut deliveries = Vec::new();
                for group in &groups {
                    let (more, paused) = self.apply_group_locked(st, group, &mut deliveries);
                    out.extend(more);
                    if paused {
                        pause_reads = true;
                    }
                }
                let mut seat_losses = Vec::new();
                for wire in revocations {
                    if let Some(sub) = st.wire_subs.get_mut(&wire)
                        && sub.image.value() == Some(DENIED)
                        && let Some(event) = sub.room.as_mut().and_then(RoomState::clear_membership)
                    {
                        let bytes = event.encode_bytes();
                        let charge =
                            self.account
                                .try_reserve(bytes.len() as u64)
                                .unwrap_or_else(|_| {
                                    pause_reads = true;
                                    0
                                });
                        seat_losses.push(DeliveryItem::RoomEvent {
                            session: st.session_id,
                            room: sub.host_id,
                            bytes,
                            charge,
                            is_ended: false,
                            on_start: None,
                        });
                    }
                }
                for item in seat_losses.into_iter().chain(deliveries) {
                    let _ = self.delivery.enqueue(item);
                }
                // 2. Apply call outcomes.
                pause_reads |= self.apply_local_locked(st, local);
                let (more, paused) = self.apply_outcomes_locked(st, outcomes);
                out.extend(more);
                if paused {
                    pause_reads = true;
                }
            }
            Frame::Reset(version, outcomes, local) => {
                let epoch = st.phase.epoch();
                let tr = kernel::step(
                    st.phase.clone(),
                    Event::AdvanceVersion { epoch, version },
                    ctx,
                );
                st.phase = tr.phase;
                // Invalidate all live subscriptions and resubscribe with resume: None.
                let old_subs: Vec<u32> = st.wire_subs.keys().copied().collect();
                for old_wire in old_subs {
                    if let Some(mut sub) = st.wire_subs.remove(&old_wire) {
                        let change = sub.image.clear_for_reset(&self.account);
                        let bytes = change.encode_bytes();
                        if sub.is_room {
                            let ev = RoomEvent::Admission(change).encode_bytes();
                            let _ = self.delivery.enqueue(DeliveryItem::RoomEvent {
                                session: st.session_id,
                                room: sub.host_id,
                                bytes: ev,
                                charge: 0,
                                is_ended: false,
                                on_start: None,
                            });
                            if let Some(r) = sub.room.as_mut() {
                                r.self_peer = None;
                                r.full = false;
                                r.owed_state = r.stored_state.is_some();
                            }
                        } else {
                            let _ = self.delivery.enqueue(DeliveryItem::Change {
                                session: st.session_id,
                                sub: sub.host_id,
                                bytes,
                                charge: 0,
                            });
                        }
                        let new_wire = st.next_wire_sub;
                        st.next_wire_sub = st.next_wire_sub.wrapping_add(1).max(1);
                        sub.wire_sub = new_wire;
                        if sub.is_room {
                            st.host_rooms.insert(sub.host_id, new_wire);
                        } else {
                            st.host_subs.insert(sub.host_id, new_wire);
                        }
                        out.push(Frame::Subscribe(new_wire, sub.want, sub.args.clone(), None));
                        st.wire_subs.insert(new_wire, sub);
                    }
                }
                pause_reads |= self.apply_local_locked(st, local);
                let (more, paused) = self.apply_outcomes_locked(st, outcomes);
                out.extend(more);
                if paused {
                    pause_reads = true;
                }
            }
            Frame::Ended(wire_sub, _outcome, raw_outcome) => {
                if let Some(mut sub) = st.wire_subs.remove(&wire_sub) {
                    sub.image.release(&self.account);
                    self.account.refund(sub.base_charge);
                    let host_id = sub.host_id;
                    let is_room = sub.is_room;
                    let started = sub.terminal_started.clone();
                    let sub_end = SubEnd::Server(raw_outcome);
                    if is_room {
                        st.host_rooms.remove(&host_id);
                        let ev = RoomEvent::Ended(sub_end).encode_bytes();
                        let _ = self.delivery.enqueue(DeliveryItem::RoomEvent {
                            session: st.session_id,
                            room: host_id,
                            bytes: ev,
                            charge: 0,
                            is_ended: true,
                            on_start: Some(Box::new(move || {
                                started.store(true, Ordering::Release);
                            })),
                        });
                    } else {
                        st.host_subs.remove(&host_id);
                        let ev = sub_end.encode_bytes();
                        let _ = self.delivery.enqueue(DeliveryItem::SubEnded {
                            session: st.session_id,
                            sub: host_id,
                            bytes: ev,
                            charge: 0,
                            on_start: Some(Box::new(move || {
                                started.store(true, Ordering::Release);
                            })),
                        });
                    }
                }
            }
            Frame::Live(parts) => {
                for part in &parts {
                    let Some(sub) = st.wire_subs.get_mut(&part.sub) else {
                        continue;
                    };
                    let host_room = sub.host_id;
                    let Some(room) = sub.room.as_mut() else {
                        continue;
                    };
                    let events = room.apply_part(part);
                    let flush_set = if room.owed_state && room.self_peer.is_some() {
                        room.owed_state = false;
                        room.stored_state
                            .clone()
                            .map(|state| Frame::Set(sub.wire_sub, state))
                    } else {
                        None
                    };
                    if let Some(f) = flush_set {
                        out.push(f);
                    }
                    for ev in events {
                        let bytes = ev.encode_bytes();
                        let charge = match self.account.try_reserve(bytes.len() as u64) {
                            Ok(c) => c,
                            Err(_) => {
                                pause_reads = true;
                                0
                            }
                        };
                        let _ = self.delivery.enqueue(DeliveryItem::RoomEvent {
                            session: st.session_id,
                            room: host_room,
                            bytes,
                            charge,
                            is_ended: false,
                            on_start: None,
                        });
                    }
                }
            }
            _ => {}
        }
        (out, pause_reads)
    }

    fn apply_group_locked(
        &self,
        st: &mut SessionState,
        group: &Group,
        deliveries: &mut Vec<DeliveryItem>,
    ) -> (Vec<Frame>, bool) {
        let mut out = Vec::new();
        let mut pause_reads = false;
        let Some(sub) = st.wire_subs.get_mut(&group.sub()) else {
            return (out, false);
        };
        let host_id = sub.host_id;
        let is_room = sub.is_room;
        match sub.image.apply_group(group, &self.account) {
            Ok(Some(change)) => {
                let bytes = if is_room {
                    RoomEvent::Admission(change).encode_bytes()
                } else {
                    change.encode_bytes()
                };
                let charge = match self.account.try_reserve(bytes.len() as u64) {
                    Ok(c) => c,
                    Err(_) => {
                        pause_reads = true;
                        0
                    }
                };
                if is_room {
                    deliveries.push(DeliveryItem::RoomEvent {
                        session: st.session_id,
                        room: host_id,
                        bytes,
                        charge,
                        is_ended: false,
                        on_start: None,
                    });
                } else {
                    deliveries.push(DeliveryItem::Change {
                        session: st.session_id,
                        sub: host_id,
                        bytes,
                        charge,
                    });
                }
            }
            Ok(None) => {}
            Err(_) => {
                // EMB-4: image growth exceeded client_bytes -> end sub with SubEnd::ClientCapacity,
                // free image, send Unsubscribe.
                if let Some(mut removed) = st.wire_subs.remove(&group.sub()) {
                    removed.image.release(&self.account);
                    self.account.refund(removed.base_charge);
                    let started = removed.terminal_started.clone();
                    if is_room {
                        st.host_rooms.remove(&host_id);
                        let ev = RoomEvent::Ended(SubEnd::ClientCapacity).encode_bytes();
                        deliveries.push(DeliveryItem::RoomEvent {
                            session: st.session_id,
                            room: host_id,
                            bytes: ev,
                            charge: 0,
                            is_ended: true,
                            on_start: Some(Box::new(move || {
                                started.store(true, Ordering::Release);
                            })),
                        });
                    } else {
                        st.host_subs.remove(&host_id);
                        let ev = SubEnd::ClientCapacity.encode_bytes();
                        deliveries.push(DeliveryItem::SubEnded {
                            session: st.session_id,
                            sub: host_id,
                            bytes: ev,
                            charge: 0,
                            on_start: Some(Box::new(move || {
                                started.store(true, Ordering::Release);
                            })),
                        });
                    }
                    out.push(Frame::Unsubscribe(group.sub()));
                }
            }
        }
        (out, pause_reads)
    }

    fn apply_outcomes_locked(
        &self,
        st: &mut SessionState,
        outcomes: Vec<KeyedDone>,
    ) -> (Vec<Frame>, bool) {
        let mut pause_reads = false;
        let ctx = StepContext {
            wants: self.wants.len(),
            has_credential_source: false,
        };
        for done in outcomes {
            let Some(idx) = st.lanes.iter().position(|l| l.matches_done(&done)) else {
                continue;
            };
            let lane_id = st.lanes[idx].id;
            let lane = &mut st.lanes[idx];
            let Some(call) = lane.pending.as_ref() else {
                continue;
            };
            let kind = self.manifest.entries[call.want as usize].kind;
            let Some(pending) = lane.settle(kind, &done.outcome) else {
                continue;
            };
            // Refund the call's request charge now that its lane settled.
            self.account.refund(pending.charge);

            let epoch = st.phase.epoch();
            let tr = kernel::step(
                st.phase.clone(),
                Event::CallFinished {
                    epoch,
                    lane: lane_id,
                },
                ctx,
            );
            st.phase = tr.phase;

            // Replace the retired stream before reusing the lane.
            if st.lanes[idx].retired {
                let fresh = StreamId {
                    t: st.stream_birth_ms,
                    n: next_unique_stream_n(),
                };
                st.lanes[idx] = StreamLane::new(lane_id, fresh);
            }

            if let Some(host_call) = pending.host_call {
                if let Some(started) = st.live_calls.remove(&host_call) {
                    let charge = match self.account.try_reserve(done.raw_outcome.len() as u64) {
                        Ok(c) => c,
                        Err(_) => {
                            pause_reads = true;
                            0
                        }
                    };
                    let _ = self.delivery.enqueue(DeliveryItem::Outcome {
                        session: st.session_id,
                        call: host_call,
                        bytes: done.raw_outcome,
                        charge,
                        on_start: Some(Box::new(move || {
                            started.store(true, Ordering::Release);
                        })),
                    });
                }
            }
        }
        let more = self.pump_calls_locked(st);
        (more, pause_reads)
    }

    fn apply_local_locked(&self, st: &mut SessionState, local: Vec<LocalDone>) -> bool {
        let mut pause = false;
        for outcome in local {
            if let Some(call) = st.local.remove(&outcome.id) {
                self.account.refund(call.charge);
                pause |= self.deliver_call(st, call.host_call, outcome.raw_outcome);
            }
        }
        pause
    }

    fn deliver_call(&self, st: &mut SessionState, call: u64, bytes: Vec<u8>) -> bool {
        let Some(started) = st.live_calls.remove(&call) else {
            return false;
        };
        let reserved = self.account.try_reserve(bytes.len() as u64);
        let pause = reserved.is_err();
        let _ = self.delivery.enqueue(DeliveryItem::Outcome {
            session: st.session_id,
            call,
            bytes,
            charge: reserved.unwrap_or_default(),
            on_start: Some(Box::new(move || {
                started.store(true, Ordering::Release);
            })),
        });
        pause
    }

    // Enqueue under the same session lock that assigned the frames their order.
    // An outcome callback can submit the next Call while its Window is being sent.
    pub(super) fn send_frames(&self, st: &SessionState, frames: Vec<Frame>) {
        if frames.is_empty() {
            return;
        }
        let Some(t) = self.transport.lock().unwrap().as_ref().cloned() else {
            return;
        };
        for frame in frames {
            let payload = frame.encode();
            let ws_bytes = ws::encode_client_frame(ws::OP_BINARY, &payload);
            t.send_cmd(TransportCmd::SendBytes {
                session: st.session_id,
                bytes: ws_bytes,
            });
        }
    }

    fn end_session_from_place(&self, session: u64, end: SessionEnd) {
        let removed = {
            let mut sessions = self.sessions.lock().unwrap();
            let Some(mut st) = sessions.remove(&session) else {
                return;
            };
            st.closed = true;
            self.refund_session(&mut st);
            true
        };
        if removed {
            let _ = self.delivery.enqueue(DeliveryItem::SessionEnded {
                session,
                bytes: end.encode_bytes(),
                on_done: None,
            });
        }
    }

    /// Resume reading paused sessions after callbacks release admissible bytes.
    pub(crate) fn resume_paused_reads(&self) {
        let ids: Vec<u64> = self.sessions.lock().unwrap().keys().copied().collect();
        if let Some(t) = self.transport.lock().unwrap().as_ref() {
            for session in ids {
                t.send_cmd(TransportCmd::ResumeRead { session });
            }
        }
    }

    /// Close all sessions without sending frames (used during `stop` / spontaneous end).
    pub(crate) fn release_all_sessions(&self) {
        let mut sessions = self.sessions.lock().unwrap();
        for (_, mut st) in sessions.drain() {
            st.closed = true;
            self.refund_session(&mut st);
        }
    }

    /// Expose the manifest for entry checks.
    pub(crate) fn manifest(&self) -> &ParsedManifest {
        &self.manifest
    }
}
