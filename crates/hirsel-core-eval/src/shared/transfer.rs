use super::*;
use hirsel_core_net::tcp_options::{OPTION_UNSUPPORTED, RxStamp, RxStampAbi, TCP_INFO_WIRE_BYTES};

impl Machine<'_> {
    /// The live carrier `name` names in the set: read members before lent writers.
    fn shared_member_carrier(&self, set_id: u64, name: u64) -> Option<u64> {
        let set = self.host.world.shared.live.get(&set_id)?;
        set.members
            .get(&name)
            .map(|m| m.carrier)
            .or_else(|| set.writers.get(&name).map(|w| w.carrier))
    }

    pub(crate) fn shared_task_host(&mut self, t: &Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        let set_id = Self::shared_id(a[0]);
        match op {
            HostOp::SharedInfo => {
                let Some(carrier) = self.shared_member_carrier(set_id, a[1]) else {
                    return Ok(err_errno(ENOENT));
                };
                if self.served_unix(carrier) {
                    return Ok(err_errno(u64::from(OPTION_UNSUPPORTED)));
                }
                let Some((c, id, live)) = self.port_socket(carrier, PORT_SOCKET) else {
                    return Ok(err_errno(u64::from(OPTION_UNSUPPORTED)));
                };
                let mut call = PortCall::new(t.k, [NET_TCP_INFO, id, TCP_INFO_WIRE_BYTES as u64]);
                call.out_raw = Some(a[2]);
                self.port_request(t, c, call, live, &mut None, None)
            }
            HostOp::SharedDetachReader => self.shared_detach_reader(t, set_id, a[1], a[2]),
            _ => unreachable!("a waiting shared receive operation"),
        }
    }

    pub(super) fn store_rx_stamp(&mut self, out: u64, stamp: Option<RxStamp>) {
        let abi = RxStampAbi::encode(stamp);
        self.store(out, 8, abi.words[0]);
        self.store(out + 8, 8, abi.words[1]);
    }

    /// Detach the served read half `name`, appending its untaken bytes to `residual`.
    fn shared_detach_reader(
        &mut self,
        t: &Task,
        set_id: u64,
        name: u64,
        residual: u64,
    ) -> X<Vec<u64>> {
        let Some(carrier) = self
            .host
            .world
            .shared
            .live
            .get(&set_id)
            .and_then(|set| set.members.get(&name))
            .map(|m| m.carrier)
        else {
            return Ok(err_errno(ENOENT));
        };
        if self.served_unix(carrier) {
            return Ok(err_errno(u64::from(OPTION_UNSUPPORTED)));
        }
        let set = self.host.world.shared.live.get_mut(&set_id).unwrap();
        let member = set.members.remove(&name).unwrap();
        set.readable.retain(|&k| k != name);
        let (drained, term) = match member.state {
            Read::Waiting(id) | Read::Receiving { call_id: id, .. } => {
                self.withdraw_detached(member.port, id);
                (Vec::new(), None)
            }
            Read::Readable => (Vec::new(), None),
            Read::Holding(bytes, at, _) => (bytes[at..].to_vec(), None),
            Read::Ended | Read::Done => (Vec::new(), Some((ERR_RESET, 0))),
            Read::Failed(tag, code) => (Vec::new(), Some((tag, code))),
        };
        if let Err(row) = self.append_residual(t, residual, &drained) {
            self.socket_drop(carrier);
            return Ok(row);
        }
        let end = match member.done {
            Some((0, _)) => Some((ERR_RESET, 0)),
            Some(done) => Some(done),
            None => term,
        };
        if let Some((tag, code)) = end {
            self.socket_drop(carrier);
            return Ok(vec![0, tag, code, 0]);
        }
        Ok(vec![carrier, 0, 0, 0])
    }

    /// Append `bytes` to the `mut Bytes` carrier `dst`, growing it on the task's limit.
    fn append_residual(&mut self, t: &Task, dst: u64, bytes: &[u8]) -> Result<(), Vec<u64>> {
        if bytes.is_empty() {
            return Ok(());
        }
        let (old, data, len, cap) = self.carrier(dst);
        let need = len + bytes.len() as u64;
        if need <= cap {
            self.put(data + len, bytes);
            self.store(dst + 8, 8, need);
            return Ok(());
        }
        let limit = t.limits.last().unwrap().clone();
        let charge = hirsel_core_layout::charge::seq(need, 1).unwrap();
        if let Err(available) = self.admit(&limit, charge) {
            return Err(vec![charge, 1, 0, available]);
        }
        let grown = self.block(need, Some(limit), charge, None);
        self.put(grown, &old);
        self.put(grown + len, bytes);
        if cap != 0 {
            self.free(data);
        }
        self.store(dst, 8, grown);
        self.store(dst + 8, 8, need);
        self.store(dst + 16, 8, need);
        Ok(())
    }

    /// Detach the served lent write half `name` without closing it.
    pub(super) fn shared_detach_writer(&mut self, set_id: u64, name: u64) -> Vec<u64> {
        let Some(set) = self.host.world.shared.live.get(&set_id) else {
            return err_errno(ENOENT);
        };
        let Some(carrier) = set.writers.get(&name).map(|w| w.carrier) else {
            return err_errno(ENOENT);
        };
        if self.served_unix(carrier) {
            return err_errno(u64::from(OPTION_UNSUPPORTED));
        }
        let set = self.host.world.shared.live.get_mut(&set_id).unwrap();
        if set.woken.iter().any(|&(queued, _)| queued == name) {
            return err_signal(ERR_WOULD_BLOCK);
        }
        let writer = set.writers.remove(&name).unwrap();
        set.tx_stamps.retain(|stamp| stamp.key != name);
        if let Some(call_id) = writer.pending {
            self.withdraw_detached(writer.port, call_id);
        }
        vec![carrier, 0, 0, 0]
    }

    pub(super) fn shared_take(&mut self, set_id: u64, buf: u64) -> (Vec<u64>, Option<RxStamp>) {
        let (_, data, len, cap) = self.carrier(buf);
        let room = cap.saturating_sub(len);
        if room == 0 {
            return (err_errno(ENOBUFS), None);
        }
        loop {
            let next_name = {
                let Some(set) = self.host.world.shared.live.get_mut(&set_id) else {
                    return (err_signal(ERR_WOULD_BLOCK), None);
                };
                set.readable.pop_front()
            };
            let Some(name) = next_name else {
                if let Some(set) = self.host.world.shared.live.get_mut(&set_id) {
                    set.armed = true;
                }
                return (err_signal(ERR_WOULD_BLOCK), None);
            };
            enum Action {
                IssueRecv {
                    port: usize,
                    server_id: u64,
                    carrier: u64,
                    take_room: u64,
                    rx_stamped: bool,
                },
                TakeBytes {
                    bytes: Vec<u8>,
                    stamp: Option<RxStamp>,
                    need_ready: Option<(usize, u64, u64)>,
                },
                End(u64, u64),
                Skip,
            }
            let action = {
                let set = self.host.world.shared.live.get_mut(&set_id).unwrap();
                let Some(member) = set.members.get_mut(&name) else {
                    continue;
                };
                let take_room = room.min(member.credit.unwrap_or(u64::MAX));
                if take_room == 0 {
                    continue;
                }
                match std::mem::replace(&mut member.state, Read::Done) {
                    Read::Readable => Action::IssueRecv {
                        port: member.port,
                        server_id: member.server_id,
                        carrier: member.carrier,
                        take_room: take_room.min(ROOM as u64),
                        rx_stamped: member.rx_stamped,
                    },
                    Read::Holding(bytes, at, stamp) => {
                        let n = (bytes.len() - at).min(take_room as usize);
                        let chunk = bytes[at..at + n].to_vec();
                        if let Some(credit) = &mut member.credit {
                            *credit -= n as u64;
                        }
                        let need_ready = if at + n < bytes.len() {
                            member.state = Read::Holding(bytes, at + n, stamp);
                            if member.credit != Some(0) {
                                set.readable.push_front(name);
                            }
                            None
                        } else {
                            Some((member.port, member.server_id, member.carrier))
                        };
                        Action::TakeBytes {
                            bytes: chunk,
                            stamp,
                            need_ready,
                        }
                    }
                    Read::Ended => {
                        member.done = Some((0, 0));
                        Action::End(0, 0)
                    }
                    Read::Failed(tag, code) => {
                        member.done = Some((tag, code));
                        Action::End(tag, code)
                    }
                    other => {
                        member.state = other;
                        Action::Skip
                    }
                }
            };
            match action {
                Action::IssueRecv {
                    port,
                    server_id,
                    carrier,
                    take_room,
                    rx_stamped,
                } => {
                    let live = self
                        .served_stream_half(carrier, 1)
                        .is_some_and(|(_, _, l)| l);
                    let mut words = [0; 9];
                    words[0] = if rx_stamped { NET_RECV_STAMPED } else { 4 };
                    words[1] = server_id;
                    words[2] = take_room;
                    words[3] = take_room;
                    match self.issue_detached(port, live, words, Vec::new(), set_id, false, name) {
                        Ok(call_id) => {
                            if let Some(member) = self
                                .host
                                .world
                                .shared
                                .live
                                .get_mut(&set_id)
                                .and_then(|s| s.members.get_mut(&name))
                            {
                                member.state = Read::Receiving {
                                    call_id,
                                    room: take_room,
                                };
                            }
                        }
                        Err((tag, code)) => {
                            if let Some(member) = self
                                .host
                                .world
                                .shared
                                .live
                                .get_mut(&set_id)
                                .and_then(|s| s.members.get_mut(&name))
                            {
                                member.done = Some((tag, code));
                            }
                            return (vec![name, 0, 0, 0], None);
                        }
                    }
                }
                Action::TakeBytes {
                    bytes,
                    stamp,
                    need_ready,
                } => {
                    let n = bytes.len() as u64;
                    self.put(data + len, &bytes);
                    self.store(buf + 8, 8, len + n);
                    if let Some((port, server_id, carrier)) = need_ready {
                        let live = self
                            .served_stream_half(carrier, 1)
                            .is_some_and(|(_, _, l)| l);
                        let mut words = [0; 9];
                        words[0] = NET_READY;
                        words[1] = server_id;
                        match self.issue_detached(
                            port,
                            live,
                            words,
                            Vec::new(),
                            set_id,
                            false,
                            name,
                        ) {
                            Ok(call_id) => {
                                if let Some(member) = self
                                    .host
                                    .world
                                    .shared
                                    .live
                                    .get_mut(&set_id)
                                    .and_then(|s| s.members.get_mut(&name))
                                {
                                    member.state = Read::Waiting(call_id);
                                }
                            }
                            Err((tag, code)) => {
                                if let Some(set) = self.host.world.shared.live.get_mut(&set_id)
                                    && let Some(member) = set.members.get_mut(&name)
                                {
                                    member.state = Read::Failed(tag, code);
                                    if member.credit != Some(0) {
                                        set.readable.push_back(name);
                                    }
                                }
                            }
                        }
                    }
                    return (vec![name, 0, 0, n], stamp);
                }
                Action::End(_, _) => return (vec![name, 0, 0, 0], None),
                Action::Skip => {}
            }
        }
    }

    pub(super) fn shared_send(
        &mut self,
        set_id: u64,
        name: u64,
        whole: bool,
        send_op: u64,
        prefix_carrier: u64,
        tail_carrier: u64,
    ) -> Vec<u64> {
        let (port, server_id, carrier) = {
            let Some(set) = self.host.world.shared.live.get(&set_id) else {
                return err_errno(ENOENT);
            };
            let Some(writer) = set.writers.get(&name) else {
                return err_errno(ENOENT);
            };
            if whole {
                return err_errno(EINVAL);
            }
            if let Some((tag, code)) = writer.failed {
                return vec![0, tag, code, 0];
            }
            if writer.blocked && writer.pending.is_none() {
                return err_signal(ERR_WOULD_BLOCK);
            }
            (writer.port, writer.server_id, writer.carrier)
        };
        let withdrawn = {
            let set = self.host.world.shared.live.get_mut(&set_id).unwrap();
            let writer = set.writers.get_mut(&name).unwrap();
            writer.blocked = false;
            writer.stamped = false;
            writer.pending.take()
        };
        if let Some(call_id) = withdrawn {
            self.withdraw_detached(port, call_id);
        }
        let prefix = self.carrier_bytes(prefix_carrier);
        let tail = self.carrier_bytes(tail_carrier);
        if prefix.is_empty() && tail.is_empty() {
            return vec![0, 0, 0, 0];
        }
        let mut bytes = Vec::with_capacity((prefix.len() + tail.len()).min(ROOM));
        bytes.extend_from_slice(&prefix[..prefix.len().min(ROOM)]);
        let tail_take = tail.len().min(ROOM - bytes.len());
        bytes.extend_from_slice(&tail[..tail_take]);
        let live = self
            .served_stream_half(carrier, 2)
            .is_some_and(|(_, _, l)| l);
        let mut words = [0; 9];
        words[0] = send_op;
        words[1] = server_id;
        words[2] = bytes.len() as u64;
        words[3] = 0;
        match self.issue_detached(
            port,
            live,
            words,
            vec![Vec::new(), bytes, Vec::new()],
            set_id,
            true,
            name,
        ) {
            Ok(call_id) => {
                let writer = self
                    .host
                    .world
                    .shared
                    .live
                    .get_mut(&set_id)
                    .unwrap()
                    .writers
                    .get_mut(&name)
                    .unwrap();
                writer.pending = Some(call_id);
                writer.stamped = send_op == NET_SEND_STAMPED;
                writer.blocked = true;
                err_signal(ERR_WOULD_BLOCK)
            }
            Err((tag, code)) => vec![0, tag, code, 0],
        }
    }
}
