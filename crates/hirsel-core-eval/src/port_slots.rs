use super::*;

pub(super) fn next_socket_key(sequence: &mut u64) -> u64 {
    if *sequence >= PORT_KEYS >> 2 {
        std::panic::resume_unwind(Box::new(RunStop("HostHandles")));
    }
    let key = PORT_KEYS | (*sequence << 2);
    *sequence += 1;
    key
}

impl World {
    pub(super) fn port_word(&mut self, base: u64) -> u64 {
        let sequence = self.next_port_word;
        if sequence >= PORT_GRANT {
            std::panic::resume_unwind(Box::new(RunStop("HostHandles")));
        }
        self.next_port_word += 1;
        base + sequence
    }

    pub(super) fn new_port_grant(&mut self, slot: usize) -> u64 {
        let key = self.port_word(PORT_GRANT);
        self.port_grants.insert(key, slot);
        key
    }

    pub(super) fn retire_port(&mut self, slot: usize) {
        let vocab = self.cells[slot].port().4;
        self.free_ports[vocab as usize].push(slot);
        self.port_grants.retain(|key, owner| {
            if *owner != slot {
                return true;
            }
            self.network.grants.remove(key);
            self.exec_grants.remove(key);
            false
        });
        self.port_handles.retain(|_, (c, _)| *c != slot);
        self.port_keys.retain(|key, (c, _, _)| {
            if *c != slot {
                return true;
            }
            self.datagrams.remove(key);
            false
        });
        self.not_public.remove(&Some(slot));
        self.missing_rule.remove(&Some(slot));
        self.own_address.remove(&Some(slot));
    }
}

impl Machine<'_> {
    pub(super) fn cached_wait(&mut self, port: usize, id: u64, waiting: bool) -> Option<u64> {
        if waiting && !self.host.world.withdrawn.contains(&port) {
            self.host.world.cells[port].port().1.get(&id)?.termination
        } else {
            None
        }
    }

    pub(super) fn make_port(&mut self, t: &Task, op: HostOp, a: &[u64]) -> Vec<u64> {
        let payer = t.limits.last().unwrap();
        let charge = hirsel_core_layout::charge::PROVIDE_CELL.saturating_add(a[0]);
        if let Err(available) = self.admit(payer, charge) {
            return vec![0, 0, 0, available];
        }
        let vocab = match op {
            HostOp::ProvideDir => Vocab::Dir,
            HostOp::ProvideNet => Vocab::Net,
            HostOp::ProvideExec => Vocab::Exec,
            _ => Vocab::Stream,
        };
        let w = &mut self.host.world;
        let slot = w.free_ports[vocab as usize].pop().unwrap_or(w.cells.len());
        let (calls, next) = if let Some(cell) = w.cells.get_mut(slot) {
            let (calls, _, _, next, _) = cell.port();
            (std::mem::take(calls), *next)
        } else {
            (Default::default(), 0)
        };
        let port = VirtualCell::Port {
            vocab,
            calls,
            next,
            first_call: next,
            size: if vocab == Vocab::Stream { a[1] } else { 0 },
            sealed: false,
            servers: Vec::new(),
            handles: if vocab == Vocab::Dir {
                BTreeMap::from([(0, PortHandle::new(0))])
            } else {
                BTreeMap::new()
            },
            room: a[0],
            used: 0,
        };
        if slot == w.cells.len() {
            w.cells.push(port);
        } else {
            w.cells[slot] = port;
        }
        w.withdrawn.remove(&slot);
        w.cell_charges.insert(slot, (payer.clone(), charge));
        let root = w.new_port_grant(slot);
        match vocab {
            Vocab::Exec => {
                w.exec_grants
                    .insert(root, (slot, hirsel_core_net::exec::ExecRules::universal()));
            }
            Vocab::Net => {
                let rows = hirsel_core_net::GrantRule::served_root().collect();
                w.network.grants.insert(root, rows);
            }
            _ => {}
        }
        vec![root, 0, 0, root - PORT_GRANT + SERVED_BASE]
    }
}

impl World {
    /// Test only operands that designate a port. Constructor sizes, scalar
    /// options, and words of unrelated capabilities may have any bit pattern.
    pub(super) fn stale_port_operand(&self, op: HostOp, a: &[u64]) -> bool {
        let Some(&word) = a.first() else { return false };
        let stale_key = |key: u64| {
            (PORT_KEYS..2 * PORT_KEYS).contains(&key) && !self.port_keys.contains_key(&(key & !3))
        };
        if matches!(
            op,
            HostOp::NetJoin
                | HostOp::TlsConnect
                | HostOp::TlsConnectPresenting
                | HostOp::TlsAcceptVerified
        ) && stale_key(a[1])
        {
            return true;
        }
        if DirOp::from_host(op.code()).is_some() {
            let key = word & !DIR_READ_ONLY;
            return ((PORT_GRANT..SERVED_BASE).contains(&key)
                && !self.port_grants.contains_key(&key))
                || ((PORT_HANDLE..CALL_BASE).contains(&key)
                    && !self.port_handles.contains_key(&key));
        }
        match op {
            HostOp::Stdout
            | HostOp::Stderr
            | HostOp::StdoutTerminal
            | HostOp::StderrTerminal
            | HostOp::StdoutSize
            | HostOp::StderrSize
            | HostOp::Connect
            | HostOp::NetPermitsConnect
            | HostOp::Listen
            | HostOp::Resolve
            | HostOp::NetNarrowBegin
            | HostOp::NetDenials
            | HostOp::ExecNarrow
            | HostOp::ExecSpawn
            | HostOp::UnixConnect
            | HostOp::UnixListen
            | HostOp::DatagramOpen
            | HostOp::DatagramBind
            | HostOp::UdpOpen
            | HostOp::UdpBind
            | HostOp::UdpBindGroup
            | HostOp::TlsConnect
            | HostOp::TlsConnectPresenting
            | HostOp::TlsAcceptVerified => {
                (PORT_GRANT..SERVED_BASE).contains(&word) && !self.port_grants.contains_key(&word)
            }
            HostOp::Accept
            | HostOp::LocalAddr
            | HostOp::PeerAddr
            | HostOp::RecvBounded
            | HostOp::RecvReady
            | HostOp::SendPair
            | HostOp::NetSplit
            | HostOp::NetJoin
            | HostOp::TlsHello
            | HostOp::TlsAccept
            | HostOp::TlsAcceptWithTickets
            | HostOp::TlsServerName
            | HostOp::TlsAlpnOffers
            | HostOp::TlsVerifiedName
            | HostOp::SendSecret
            | HostOp::UnixAccept
            | HostOp::DatagramConnect
            | HostOp::DatagramSend
            | HostOp::DatagramSendTo
            | HostOp::DatagramRecv
            | HostOp::UdpRecv
            | HostOp::UdpTryRecv
            | HostOp::UdpSend
            | HostOp::UdpLocalAddr
            | HostOp::ExecWait
            | HostOp::ExecSignal
            | HostOp::ExecResize => stale_key(word),
            _ => false,
        }
    }
}

impl Machine<'_> {
    /// A caller's operation on a served port: queue it, ready the servers and
    /// wait for its answer. A cancellation that takes effect before the
    /// answer settles the call and fails Cancelled. `live` is whether the
    /// call names one of the port's live objects of its operation's kind.
    pub(super) fn port_call(
        &mut self,
        t: &Task,
        c: usize,
        words: [u64; 9],
        fields: Vec<Vec<u8>>,
        out: Option<u64>,
        live: bool,
    ) -> X<Vec<u64>> {
        self.port_call_with(t, c, words, fields, out, live, &mut None, None)
    }

    /// `port_call` for a Net call, with its `until` (NOTES 35) and, for a
    /// SendSecret, its narrowed Secret. A deadline already reached times out
    /// before queueing; one reached while the call waits settles it TimedOut,
    /// and a later reply is Withdrawn.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn port_call_with(
        &mut self,
        t: &Task,
        c: usize,
        words: [u64; 9],
        fields: Vec<Vec<u8>>,
        out: Option<u64>,
        live: bool,
        secret: &mut Option<Vec<EvalSecret>>,
        deadline: Option<Due>,
    ) -> X<Vec<u64>> {
        let mut call = PortCall::new(t.k, words);
        call.fields = fields;
        call.out = out;
        self.port_request(t, c, call, live, secret, deadline)
    }

    pub(super) fn port_request(
        &mut self,
        t: &Task,
        c: usize,
        mut call: PortCall,
        live: bool,
        secret: &mut Option<Vec<EvalSecret>>,
        deadline: Option<Due>,
    ) -> X<Vec<u64>> {
        let words = call.words;
        let VirtualCell::Port { vocab, sealed, .. } = &self.host.world.cells[c] else {
            unreachable!()
        };
        let vocab = *vocab;
        if self.host.world.withdrawn.contains(&c) {
            return provide::withdrawn_call(vocab, words[0]);
        }
        if *sealed {
            return Ok(port_outcome(vocab, words[0], port_closed(vocab, words[0])));
        }
        if !live {
            // Not this port's live object of the operation's kind: Denied
            // (IoError tag 2, NetError tag 1).
            let denied = if matches!(vocab, Vocab::Net | Vocab::Exec) {
                1
            } else {
                DENIED
            };
            return Ok(port_outcome(vocab, words[0], [0, denied, 0, 0, 0]));
        }
        let exec_error = vocab == Vocab::Exec && exec::exec_error_op(words[0]);
        let deadline_error = if exec_error { 2 } else { 6 };
        if deadline.is_some_and(|due| self.passed(due)) {
            return Ok(port_outcome(vocab, words[0], [0, deadline_error, 0, 0, 0]));
        }
        let VirtualCell::Port {
            next,
            calls,
            servers,
            handles,
            ..
        } = &mut self.host.world.cells[c]
        else {
            unreachable!()
        };
        if vocab == Vocab::Dir && words[0] == DirOp::Close.word() {
            if let Some(h) = handles.get_mut(&words[1]) {
                h.state = PortState::Closing;
            }
        }
        let id = *next;
        *next += 1;
        call.secret = secret.take();
        calls.insert(id, call);
        let servers: Vec<usize> = servers.iter().map(|&(k, _)| k).collect();
        for k in servers {
            self.ready_provider(k);
        }
        loop {
            let (calls, ..) = self.host.world.cells[c].port();
            let call = calls.get_mut(&id).unwrap();
            if let Some(answer) = call.answer.clone() {
                call.finished = true;
                self.host.world.cells[c].prune(id);
                return provide::answered(answer);
            }
            if deadline.is_some_and(|due| self.passed(due)) {
                let cell = &mut self.host.world.cells[c];
                let call = cell.port().0.get_mut(&id).unwrap();
                call.finished = true;
                cell.free_staged(id);
                cell.closed_call(id);
                cell.prune(id);
                return Ok(port_outcome(vocab, words[0], [0, deadline_error, 0, 0, 0]));
            }
            self.host.sched.tasks[t.k].cancellable = t.shield == 0 && t.obligations.len() == 1;
            let host = match deadline {
                Some(Due::Host(at)) => Some(at),
                Some(Due::Cell(clock, at)) => {
                    self.cell_timer(clock, at, t.k);
                    None
                }
                None => None,
            };
            self.park(Some(Wait::Network(host)));
            if host.is_some() {
                self.host.sched.timers.retain(|&(_, j)| j != t.k);
            }
            if let Some(Due::Cell(clock, _)) = deadline {
                self.remove_cell_timer(clock, t.k);
            }
            if std::mem::take(&mut self.host.sched.tasks[t.k].cancelled) {
                let cell = &mut self.host.world.cells[c];
                let call = cell.port().0.get_mut(&id).unwrap();
                if call.answer.is_none() {
                    call.finished = true;
                    cell.free_staged(id);
                    cell.closed_call(id);
                    cell.prune(id);
                    if matches!(vocab, Vocab::Net | Vocab::Exec) {
                        let aborted = if exec_error { 3 } else { 7 };
                        return Ok(port_outcome(vocab, words[0], [0, aborted, 0, 0, 0]));
                    }
                    self.check_cancel(t)?;
                }
            }
        }
    }

    /// `provide.next`: the oldest queued call, or None once quiescence answers.
    pub(super) fn port_next(&mut self, t: &Task, root: u64) -> X<Vec<u64>> {
        self.check_cancel(t)?;
        loop {
            let Some(&c) = self.host.world.port_grants.get(&root) else {
                return Err(Stop::Cause("Bounds"));
            };
            let queued = self.host.world.cells[c].queued();
            let VirtualCell::Port {
                vocab,
                calls,
                servers,
                handles,
                used,
                next,
                ..
            } = &mut self.host.world.cells[c]
            else {
                unreachable!()
            };
            let quiesced = servers.iter().any(|&(k, q)| k == t.k && q);
            if queued.is_some() || quiesced {
                servers.retain(|&(k, _)| k != t.k);
                let mut retired = None;
                let id = match queued {
                    None => return Ok(vec![0, 0, 0, 0]),
                    Some(Queued::Call(id)) => {
                        let call = calls.get_mut(&id).unwrap();
                        call.taken = true;
                        call.held = true;
                        id
                    }
                    Some(Queued::Released(h, write)) => {
                        // The notice's record leaves the room with the last
                        // part's notice, and becomes a Call that needs no reply.
                        let handle = handles.get_mut(&h).unwrap();
                        let part = match (handle.kind, handle.write, write) {
                            (PORT_PIPE_READ, _, _) | (_, Some(_), false) => 1,
                            (PORT_PIPE_WRITE, _, _) | (_, Some(_), true) => 2,
                            _ => 0,
                        };
                        if write {
                            handle.write = Some(PortState::Gone);
                        } else {
                            handle.state = PortState::Gone;
                        }
                        if handle.done() {
                            handles.remove(&h);
                            *used -= HANDLE_ROOM;
                            retired = Some(h);
                        }
                        let id = *next;
                        *next += 1;
                        let mut words = [0; 9];
                        match *vocab {
                            Vocab::Net => words[..3].copy_from_slice(&[NET_RELEASED, h, part]),
                            Vocab::Exec => words[..3].copy_from_slice(&[exec::RELEASED, h, part]),
                            _ => words[..2].copy_from_slice(&[DirOp::Released.word(), h]),
                        }
                        calls.insert(
                            id,
                            PortCall {
                                taken: true,
                                held: true,
                                finished: true,
                                ..PortCall::new(t.k, words)
                            },
                        );
                        id
                    }
                };
                if let Some(handle) = retired {
                    self.finish_udp_retirement(c, handle);
                }
                if id > u64::from(u32::MAX) || c as u64 >= CALL_BASE >> 32 {
                    std::panic::resume_unwind(Box::new(RunStop("HostHandles")));
                }
                return Ok(vec![CALL_BASE + ((c as u64) << 32) + id, 0, 0, 1]);
            }
            if !servers.iter().any(|&(k, _)| k == t.k) {
                servers.push((t.k, false));
            }
            self.host.sched.tasks[t.k].cancellable = t.shield == 0 && t.obligations.len() == 1;
            self.park(Some(Wait::Network(None)));
            if std::mem::take(&mut self.host.sched.tasks[t.k].cancelled) {
                if let VirtualCell::Port { servers, .. } = &mut self.host.world.cells[c] {
                    servers.retain(|&(k, _)| k != t.k);
                }
                self.check_cancel(t)?;
            }
        }
    }

    /// A `Call` dropped without a reply, or the `Served` end cleaned (sealing
    /// the port): settle as sealed.
    pub(super) fn port_drop(&mut self, h: u64) {
        let mut callers = Vec::new();
        let mut detached_settled = Vec::new();
        if h >= CALL_BASE {
            let (c, id) = Self::call_of(h);
            let cell = &mut self.host.world.cells[c];
            if let Some(call) = cell.port().0.get_mut(&id) {
                call.held = false;
            }
            let op = cell.port().0.get(&id).map_or(0, |call| call.words[0]);
            let owner = cell.port().0.get(&id).and_then(|call| call.detached);
            let vocab = cell.port().4;
            let row = port_outcome(vocab, op, port_closed(vocab, op));
            if let Some(k) = cell.settle(id, row.clone()) {
                if let Some(owner) = owner {
                    if let Some(call) = cell.port().0.get_mut(&id) {
                        call.finished = true;
                        call.detached = None;
                    }
                    detached_settled.push((owner, row));
                } else {
                    callers.push(k);
                }
            }
            cell.prune(id);
        } else {
            let Some(&c) = self
                .host
                .world
                .port_grants
                .get(&(h - SERVED_BASE + PORT_GRANT))
            else {
                return;
            };
            let cell = &mut self.host.world.cells[c];
            let VirtualCell::Port {
                sealed,
                calls,
                vocab,
                ..
            } = cell
            else {
                unreachable!()
            };
            *sealed = true;
            let vocab = *vocab;
            let ids: Vec<(u64, u64, Option<shared::DetachedOwner>)> = calls
                .iter()
                .map(|(&id, c)| (id, c.words[0], c.detached))
                .collect();
            for (id, op, owner) in ids {
                let row = port_outcome(vocab, op, port_closed(vocab, op));
                if let Some(k) = cell.settle(id, row.clone()) {
                    if let Some(owner) = owner {
                        if let Some(call) = cell.port().0.get_mut(&id) {
                            call.finished = true;
                            call.detached = None;
                        }
                        cell.prune(id);
                        detached_settled.push((owner, row));
                    } else {
                        callers.push(k);
                    }
                }
            }
            self.finish_udp_retirements(c);
        }
        for k in callers {
            self.ready_provider(k);
        }
        for (owner, row) in detached_settled {
            self.shared_complete_detached(owner, row, Vec::new());
        }
    }
}
