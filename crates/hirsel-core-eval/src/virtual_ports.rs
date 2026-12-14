use super::*;

impl Machine<'_> {
    pub(super) fn cell(&self, handle: u64) -> Option<usize> {
        if let Some(&slot) = self.host.world.port_grants.get(&handle) {
            return Some(slot);
        }
        handle
            .checked_sub(CELL_BASE)
            .map(|i| i as usize)
            .filter(|&i| i < self.host.world.cells.len())
    }
    pub(super) fn until(&self, a: &[u64], i: usize) -> Option<Due> {
        (a[i] != 0).then(|| match self.cell(a[i + 1]) {
            Some(c) => Due::Cell(c, a[i + 2]),
            None => Due::Host(a[i + 2]),
        })
    }
    pub(super) fn passed(&self, due: Due) -> bool {
        match due {
            Due::Host(at) => at <= self.host.world.clock,
            Due::Cell(c, at) => match self.host.world.cells[c] {
                VirtualCell::Clock { mono, .. } => at <= mono,
                _ => unreachable!("an Until names a Clock"),
            },
        }
    }
    pub(super) fn cell_timer(&mut self, c: usize, at: u64, k: usize) {
        if let VirtualCell::Clock { timers, .. } = &mut self.host.world.cells[c]
            && !timers.iter().any(|&(_, j)| j == k)
        {
            timers.push((at, k));
        }
    }
    pub(super) fn remove_cell_timer(&mut self, c: usize, k: usize) {
        if let VirtualCell::Clock { timers, .. } = &mut self.host.world.cells[c] {
            timers.retain(|&(_, task)| task != k);
        }
    }
    pub(super) fn ready_provider(&mut self, k: usize) {
        match self.host.sched.tasks[k].state {
            State::Provider => {
                self.host.sched.tasks[k].state = State::Ready;
                self.host.sched.ready.push_back(k);
            }
            _ => {}
        }
    }
    pub(super) fn cell_wait(
        &mut self,
        t: &Task,
        c: usize,
        register: fn(&mut VirtualCell, usize),
        done: fn(&VirtualCell, usize) -> bool,
    ) -> X<()> {
        while !done(&self.host.world.cells[c], t.k) {
            register(&mut self.host.world.cells[c], t.k);
            self.host.sched.tasks[t.k].cancellable = t.shield == 0 && t.obligations.len() == 1;
            self.park(Some(Wait::Network(None)));
            if std::mem::take(&mut self.host.sched.tasks[t.k].cancelled) {
                self.check_cancel(t)?;
            }
        }
        Ok(())
    }
    pub(super) fn quiesce(&mut self) -> bool {
        let tasks = &self.host.sched.tasks;
        let parked = |k: usize| tasks[k].state == State::Provider;
        let mut woken = Vec::new();
        let mut advances = false;
        for cell in &mut self.host.world.cells {
            if let VirtualCell::Clock {
                timers,
                wall_timers,
                idle,
                ..
            } = cell
            {
                timers.retain(|&(_, k)| {
                    parked(k) || matches!(tasks[k].state, State::Waiting(c) if c.is_receive())
                });
                wall_timers.retain(|&(_, k)| parked(k));
                for (k, flag, armed) in idle.iter_mut() {
                    if !*flag && parked(*k) && !(*armed && timers.is_empty()) {
                        *flag = true;
                        woken.push(*k);
                        advances |= !timers.is_empty();
                    }
                }
            }
        }
        for cell in &mut self.host.world.cells {
            if let VirtualCell::Port { .. } = cell
                && !advances
                && cell.queued().is_none()
                && let VirtualCell::Port { servers, .. } = cell
            {
                for (k, flag) in servers.iter_mut() {
                    if !*flag && parked(*k) {
                        *flag = true;
                        woken.push(*k);
                    }
                }
            }
        }
        for &k in &woken {
            self.ready_provider(k);
        }
        !woken.is_empty()
    }

    pub(super) fn call_of(h: u64) -> (usize, u64) {
        let i = h - CALL_BASE;
        ((i >> 32) as usize, i & 0xffff_ffff)
    }

    pub(super) fn port_handle(&self, h: u64) -> Option<(usize, u64)> {
        if (PORT_HANDLE..CALL_BASE).contains(&h) {
            return self.host.world.port_handles.get(&h).copied();
        }
        let c = self.cell(h)?;
        matches!(
            self.host.world.cells[c],
            VirtualCell::Port {
                vocab: Vocab::Dir,
                ..
            }
        )
        .then_some((c, 0))
    }

    pub(super) fn port_release(&mut self, h: u64) {
        let Some((c, id)) = self.port_handle(h) else {
            return;
        };
        let VirtualCell::Port {
            next,
            handles,
            servers,
            ..
        } = &mut self.host.world.cells[c]
        else {
            unreachable!()
        };
        let Some(handle) = handles.get_mut(&id).filter(|h| h.state == PortState::Live) else {
            return;
        };
        handle.state = PortState::Released(*next);
        *next += 1;
        let servers: Vec<usize> = servers.iter().map(|&(k, _)| k).collect();
        for k in servers {
            self.ready_provider(k);
        }
    }

    fn port_answer(
        &self,
        c: usize,
        id: u64,
        tag: u64,
        w: &[u64],
    ) -> Option<([u64; 5], Option<u8>)> {
        let VirtualCell::Port {
            vocab,
            calls,
            handles,
            ..
        } = &self.host.world.cells[c]
        else {
            unreachable!()
        };
        let call = &calls[&id];
        let op = call.words[0];
        if *vocab == Vocab::Net
            && op == NET_VERIFY
            && tag == 11
            && !self
                .host
                .world
                .client_checks
                .get(&call.caller)
                .is_some_and(|check| {
                    check
                        .delivered_name(if call.words[6] != 0 {
                            call.staged
                                .get(hirsel_core_net::tls::negotiation::Negotiation::SIZE..)
                                .unwrap_or_default()
                        } else {
                            &call.staged
                        })
                        .is_some()
                })
        {
            return None;
        }
        if *vocab == Vocab::Net {
            return Self::net_answer(call, handles, tag, w);
        }
        if *vocab == Vocab::Exec {
            let [value, error, code, written] =
                exec::answer(&call.words, call.staged.len() as u64, tag, w, |id| {
                    handles.contains_key(&id)
                })?;
            return Some(([value, error, code, written, 0], None));
        }
        let dir = *vocab == Vocab::Dir;
        let answers = if !dir {
            matches!(tag, 0 | 2)
        } else {
            hirsel_core_ids::dir_port::answers(op, tag)
        };
        if !answers
            || (dir
                && op == DirOp::Mkstemp.word()
                && tag == reply::FILE
                && !hirsel_core_ids::host_op::valid_temp_suffix(&call.staged))
        {
            return None;
        }
        let io = |t: u64| (1..=5).contains(&t).then_some(t);
        let len = match (dir, DirOp::from_word(op)) {
            (false, _) => call.words[1],
            (true, Some(DirOp::Write)) => call.words[2],
            (true, Some(DirOp::WriteAt)) => call.words[3],
            _ => 0,
        };
        Some(match tag {
            0 => ([0, 0, 0, len, 0], None),
            1 => ([0, io(w[0])?, w[1] & 0xffff_ffff, 0, 0], None),
            2 => {
                if w[0] > len {
                    return None;
                }
                ([0, io(w[1])?, w[2] & 0xffff_ffff, w[0], 0], None)
            }
            3 => {
                if !(dir && op == DirOp::NextEntries.word()) && w[0] != call.staged.len() as u64 {
                    return None;
                }
                ([w[0], 0, 0, 0, 0], None)
            }
            reply::LOCKED | reply::ZERO_EXTENSION | reply::WINDOWS_BACKED => {
                ([u64::from(w[0] != 0), 0, 0, 0, 0], None)
            }
            5 => ([w[1], 0, 0, w[2], w[0].min(3)], None),
            _ => {
                if w[0] == 0 || handles.contains_key(&w[0]) {
                    return None;
                }
                (
                    [w[0], 0, 0, 0, 0],
                    Some(match tag {
                        6 => 1,
                        7 => 0,
                        _ => 2,
                    }),
                )
            }
        })
    }

    fn net_answer(
        call: &PortCall,
        handles: &BTreeMap<u64, PortHandle>,
        tag: u64,
        w: &[u64],
    ) -> Option<([u64; 5], Option<u8>)> {
        let op = call.words[0];
        let answers = (tag == 1 && op != NET_RELEASED)
            || match op {
                0 | NET_CONNECT_WITH | 3 => tag == 9,
                2 | NET_LISTEN_WITH => tag == 10,
                NET_LOCAL_ADDR | NET_PEER_ADDR => tag == 16,
                1 | 4 | 5 | NET_HELLO => tag == 3,
                6 | NET_PRESENT | NET_VERIFY => tag == 11,
                NET_SERVE => tag == 19,
                7 | NET_DATAGRAM_CONNECT | NET_DATAGRAM_SEND | NET_DATAGRAM_SEND_TO | NET_READY
                | NET_TCP_SET_OPTION | NET_TCP_QUICK_ACK => tag == 0,
                NET_UNIX_CONNECT | NET_UNIX_ACCEPT => tag == 12,
                NET_UNIX_LISTEN => tag == 13,
                NET_DATAGRAM_OPEN | NET_DATAGRAM_BIND => tag == 14,
                NET_DATAGRAM_RECV => tag == 15,
                NET_RECV_STAMPED => tag == 20,
                NET_SEND_STAMPED => tag == 21,
                NET_TCP_OPTIONS => tag == 22,
                NET_TCP_INFO => tag == 23,
                _ => false,
            };
        if !answers {
            return None;
        }
        Some(match tag {
            0 => ([0; 5], None),
            11 => {
                let mut wire = &call.fields[2][..];
                let mut offered = 0;
                while let Some((&len, rest)) = wire.split_first() {
                    wire = rest.get(usize::from(len)..).unwrap_or_default();
                    offered += 1;
                }
                if !matches!((w[0], w[1]), (0, 0)) && !(w[0] == 1 && w[1] < offered) {
                    return None;
                }
                if op == NET_VERIFY {
                    return Some(([0, 0, 0, if w[0] == 1 { w[1] + 1 } else { 0 }, 0], None));
                }
                ([0, 0, 0, w[0] + w[1], 0], None)
            }
            1 => {
                let ok = (1..=9).contains(&w[0])
                    || (op == NET_UNIX_LISTEN && w[0] == 10)
                    || (w[0] == 13
                        && w[1] == 0
                        && hirsel_core_ids::host_op::delivers_exhausted(
                            hirsel_core_ids::host_op::NetCall::Served(op),
                        ));
                ok.then_some(())?;
                ([0, w[0], w[1] & 0xffff_ffff, 0, 0], None)
            }
            3 => {
                let fits = if op == 5 {
                    w[0] <= call.words[2] + call.words[3]
                } else if op == NET_HELLO {
                    net::served_hello(&call.staged, w[0]).is_some()
                } else if op == 1 {
                    hirsel_core_net::ip_records(&call.staged)
                        .is_some_and(|records| w[0] == records.len() as u64)
                } else {
                    w[0] == call.staged.len() as u64
                };
                fits.then_some(())?;
                ([w[0], 0, 0, 0, 0], None)
            }
            19 => {
                let mut wire = &call.fields[2][..];
                let mut offered = 0;
                while let Some((&len, rest)) = wire.split_first() {
                    wire = rest.get(usize::from(len)..).unwrap_or_default();
                    offered += 1;
                }
                if !matches!((w[0], w[1]), (0, 0)) && !(w[0] == 1 && w[1] < offered) {
                    return None;
                }
                ([0, 0, 0, if w[0] == 1 { w[1] + 1 } else { 0 }, 0], None)
            }
            15 => {
                let room = call.words[2];
                if w[1] != u64::from(w[0] > room) || w[0].min(room) != call.staged.len() as u64 {
                    return None;
                }
                ([w[0], 0, 0, w[1], 0], None)
            }
            12..=14 => {
                if w[0] == 0 || handles.contains_key(&w[0]) {
                    return None;
                }
                let kind = match tag {
                    12 => PORT_UNIX_SOCKET,
                    13 => PORT_UNIX_LISTENER,
                    _ => PORT_DATAGRAM,
                };
                ([w[0], 0, 0, 0, 0], Some(kind))
            }
            20 => {
                if w[0] != call.staged.len() as u64 {
                    return None;
                }
                let stamp_ok = match w[1] {
                    0 => w[2] == 0 && w[3] == 0 && w[4] == 0,
                    1 => w[2] <= 1 && w[3] <= 2,
                    _ => false,
                };
                if !stamp_ok {
                    return None;
                }
                ([w[0], 0, 0, 0, 0], None)
            }
            21 => {
                if w[0] > call.words[2] + call.words[3] || w[1] > u64::from(u32::MAX) {
                    return None;
                }
                ([w[0], 0, 0, w[1], 0], None)
            }
            22 => {
                hirsel_core_net::tcp_options::TcpEffectiveOptionsAbi::from_wire(&call.staged)?;
                ([0; 5], None)
            }
            23 => {
                hirsel_core_net::tcp_options::TcpInfoAbi::from_wire(&call.staged)?;
                ([0; 5], None)
            }
            _ => {
                let v4 = w[1] == 0 && w[2] == 0 && w[3] <= u64::from(u32::MAX);
                if !(v4 || w[1] == 1) || w[4] > 0xffff {
                    return None;
                }
                if op == 2 && call.words[8] != 0 && w[1..5] != call.words[1..5] {
                    return None;
                }
                if tag == 16 {
                    ([0; 5], None)
                } else {
                    if w[0] == 0 || handles.contains_key(&w[0]) {
                        return None;
                    }
                    ([w[0], 0, 0, 0, 0], Some(if tag == 9 { 3 } else { 4 }))
                }
            }
        })
    }

    pub(super) fn port_reply(&mut self, a: &[u64]) -> X<Vec<u64>> {
        let ok = |value: u64| vec![value, 0, 0, 0];
        let (c, id) = Self::call_of(a[1]);
        if self
            .host
            .world
            .port_grants
            .get(&(a[0] - SERVED_BASE + PORT_GRANT))
            != Some(&c)
            || matches!(self.host.world.cells[c], VirtualCell::Port {first_call, ..} if id < first_call)
        {
            self.port_drop(a[1]);
            return Ok(ok(1));
        }
        let cell = &mut self.host.world.cells[c];
        let (calls, _, _, _, vocab) = cell.port();
        let call = calls.get_mut(&id).unwrap();
        call.held = false;
        let (op, caller, dialed, listener, option_flags) = (
            call.words[0],
            call.caller,
            call.words[4],
            call.words[1],
            call.words[6],
        );
        if is_notice(vocab, op) {
            cell.prune(id);
            return if a[2] == 0 {
                Ok(ok(0))
            } else {
                Err(Stop::Cause("Fail"))
            };
        }
        let live = !call.finished && call.answer.is_none();
        let detached = call.detached;
        let pending = detached.is_none() && {
            let task = &self.host.sched.tasks[caller];
            task.state == State::Provider && task.cancel && task.cancellable
        };
        if !live || pending {
            cell.free_staged(id);
            cell.prune(id);
            return Ok(ok(1));
        }
        if vocab == Vocab::Net && udp::operation(op) {
            return self.udp_reply(c, id, a[2], &a[3..9]);
        }
        let call = &self.host.world.cells[c].port().0[&id];
        let profiled = vocab == Vocab::Net
            && hirsel_core_net::tls::negotiation::served_profile(&call.words) != 0;
        let receipt = if profiled && matches!(a[2], 11 | 19) {
            let Some((receipt, _)) =
                hirsel_core_net::tls::negotiation::served_receipt(&call.words, &call.staged)
            else {
                let k =
                    self.host.world.cells[c].settle(id, port_outcome(vocab, op, [0, 9, 11, 0, 0]));
                k.into_iter().for_each(|k| self.ready_provider(k));
                return Ok(ok(0));
            };
            Some(receipt)
        } else {
            None
        };
        let Some((answer, kind)) = self.port_answer(c, id, a[2], &a[3..9]) else {
            let row = port_outcome(vocab, op, port_closed(vocab, op));
            let cell = &mut self.host.world.cells[c];
            let k = cell.settle(id, row.clone());
            if let Some(owner) = detached {
                if let Some(call) = cell.port().0.get_mut(&id) {
                    call.finished = true;
                    call.detached = None;
                }
                cell.prune(id);
                self.shared_complete_detached(owner, row, Vec::new(), None);
            } else {
                k.into_iter().for_each(|k| self.ready_provider(k));
            }
            return Err(Stop::Cause("Fail"));
        };
        let mut answer = answer;
        if let Some(kind) = kind {
            let VirtualCell::Port {
                room,
                used,
                handles,
                ..
            } = &mut self.host.world.cells[c]
            else {
                unreachable!()
            };
            let available = *room - *used;
            if available < HANDLE_ROOM {
                let cell = &mut self.host.world.cells[c];
                let k = cell.settle(id, port_outcome(vocab, op, port_closed(vocab, op)));
                k.into_iter().for_each(|k| self.ready_provider(k));
                return Ok(vec![HANDLE_ROOM, 1, 0, available]);
            }
            *used += HANDLE_ROOM;
            let mut handle = PortHandle::new(kind);
            handle.client_socket = vocab == Vocab::Net && matches!(op, 0 | NET_CONNECT_WITH);
            if vocab == Vocab::Net && matches!(op, NET_CONNECT_WITH | NET_LISTEN_WITH) {
                handle.stamp_flags = hirsel_core_net::tcp_options::served_stamp_flags(option_flags);
            }
            if vocab == Vocab::Net && op == 3 {
                handle.stamp_flags = handles.get(&listener).map_or(0, |l| l.stamp_flags);
                let local = self
                    .host
                    .world
                    .port_keys
                    .values()
                    .find_map(|&(cell, h, port)| (cell == c && h == listener).then_some(port));
                handle.accepted = Some(local.unwrap_or(0));
            }
            handles.insert(answer[0], handle);
            if vocab == Vocab::Net {
                let key = port_slots::next_socket_key(&mut self.host.world.next_port_key);
                let peer = if matches!(op, 0 | NET_CONNECT_WITH) {
                    dialed
                } else {
                    a[7]
                };
                self.host
                    .world
                    .port_keys
                    .insert(key, (c, answer[0], peer as u16));
                answer[0] = key;
            } else {
                let key = self.host.world.port_word(PORT_HANDLE);
                self.host.world.port_handles.insert(key, (c, answer[0]));
                answer[0] = key;
            }
        }
        let mut pipes = [0; 3];
        if (vocab, a[2]) == (Vocab::Exec, exec::STARTED) {
            let needed = HANDLE_ROOM * a[3..7].iter().filter(|&&id| id != 0).count() as u64;
            let VirtualCell::Port {
                room,
                used,
                handles,
                ..
            } = &mut self.host.world.cells[c]
            else {
                unreachable!()
            };
            let available = *room - *used;
            if available < needed {
                let k = self.host.world.cells[c]
                    .settle(id, port_outcome(vocab, op, port_closed(vocab, op)));
                k.into_iter().for_each(|k| self.ready_provider(k));
                return Ok(vec![needed, 1, 0, available]);
            }
            *used += needed;
            for (i, &id) in a[3..7].iter().enumerate().filter(|&(_, id)| *id != 0) {
                let (kind, part) = match i {
                    0 => (PORT_PROC, 0),
                    1 => (PORT_PIPE_WRITE, 2),
                    _ => (PORT_PIPE_READ, 1),
                };
                handles.insert(id, PortHandle::new(kind));
                let key = port_slots::next_socket_key(&mut self.host.world.next_port_key);
                self.host.world.port_keys.insert(key, (c, id, 0));
                if i == 0 {
                    answer[0] = key;
                } else {
                    pipes[i - 1] = key | part;
                }
            }
        }
        let (calls, ..) = self.host.world.cells[c].port();
        let call = &calls[&id];
        if (vocab, op) == (Vocab::Net, NET_HELLO) && answer[1] == 0 {
            let hello = net::served_hello(&call.staged, answer[0]).expect("checked hello");
            self.host.world.hello_names.insert(call.caller, hello);
        }
        if (vocab, op) == (Vocab::Net, NET_VERIFY) && answer[1] == 0 {
            let name = if profiled {
                &call.staged[hirsel_core_net::tls::negotiation::Negotiation::SIZE..]
            } else {
                &call.staged
            };
            let name = self.host.world.client_checks[&call.caller]
                .delivered_name(name)
                .expect("validated client name");
            self.host.world.verified_names.insert(call.caller, name);
        }
        let rx_stamp = if (vocab, a[2]) == (Vocab::Net, 20) && a[4] == 1 {
            Some(hirsel_core_net::tcp_options::RxStamp {
                domain: hirsel_core_net::tcp_options::TimestampDomain::from_tag(a[5] as u8)
                    .expect("checked domain"),
                quality: hirsel_core_net::tcp_options::StampQuality::from_tag(a[6] as u8)
                    .expect("checked quality"),
                ns: a[7],
            })
        } else {
            None
        };
        let (calls, ..) = self.host.world.cells[c].port();
        let call = &calls[&id];
        if let Some(out_raw) = call.out_raw
            && answer[1] == 0
        {
            if (vocab, a[2]) == (Vocab::Net, 20) {
                let abi = hirsel_core_net::tcp_options::RxStampAbi::encode(rx_stamp);
                self.store(out_raw, 8, abi.words[0]);
                self.store(out_raw + 8, 8, abi.words[1]);
            } else if (vocab, op) == (Vocab::Net, NET_TCP_OPTIONS)
                || (vocab, op) == (Vocab::Net, NET_TCP_INFO)
            {
                let staged = call.staged.clone();
                self.put(out_raw, &staged);
            }
        }
        let (calls, ..) = self.host.world.cells[c].port();
        let call = &calls[&id];
        if let (Some(out), false) = (call.out, call.staged.is_empty())
            && !((vocab == Vocab::Exec
                || (vocab, op) == (Vocab::Net, NET_DATAGRAM_RECV)
                || (vocab, op) == (Vocab::Dir, DirOp::Mkstemp.word()))
                && answer[1] != 0)
        {
            let (op, staged) = (call.words[0], call.staged.clone());
            let (_, data, len, _) = self.carrier(out);
            if (vocab, op) == (Vocab::Net, 1) {
                let addresses = hirsel_core_net::ip_records(&staged).expect("checked records");
                for (i, address) in addresses.iter().enumerate() {
                    let at = (len + i as u64) * hirsel_core_net::Ip::SIZE as u64;
                    self.put(
                        data + at,
                        &hirsel_core_net::Ip::from(*address).layout_bytes(),
                    );
                }
                self.store(out + 8, 8, len + addresses.len() as u64);
            } else {
                self.put(data + len, &staged);
                self.store(out + 8, 8, len + staged.len() as u64);
            }
        }
        let mut row = provide::port_reply_outcome(vocab, op, answer, a[6]);
        if (vocab, op) == (Vocab::Exec, exec::SPAWN) {
            row[4..7].copy_from_slice(&pipes);
        }
        if vocab == Vocab::Net
            && matches!(op, 2 | NET_LISTEN_WITH | 3 | NET_LOCAL_ADDR | NET_PEER_ADDR)
            && row[1] == 0
        {
            row[4..8].copy_from_slice(&a[4..8]);
        }
        if vocab == Vocab::Net && matches!(op, 6 | NET_PRESENT | NET_VERIFY) && row[1] == 0 {
            row[4..8].copy_from_slice(&a[5..9]);
        }
        if let Some(receipt) = receipt {
            row.push(receipt.word());
        }
        let staged = if detached.is_some() {
            self.host.world.cells[c]
                .port()
                .0
                .get(&id)
                .map(|c| c.staged.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let k = self.host.world.cells[c].settle(id, row.clone());
        if let Some(owner) = detached {
            let cell = &mut self.host.world.cells[c];
            if let Some(call) = cell.port().0.get_mut(&id) {
                call.finished = true;
                call.detached = None;
            }
            cell.prune(id);
            self.shared_complete_detached(owner, row, staged, rx_stamp);
        } else {
            k.into_iter().for_each(|k| self.ready_provider(k));
        }
        Ok(ok(0))
    }
}
