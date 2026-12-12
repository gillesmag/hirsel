use super::*;

impl WorldSimNet {
    /// Locate the unique simulated TCP stream endpoint with `local_addr == from` and `peer_addr == to`.
    pub fn find_connection_direction(
        &self,
        from: SocketAddr,
        to: SocketAddr,
    ) -> Option<SimSocketId> {
        let mut found: Option<SimSocketId> = None;
        for (&id, ep) in &self.sockets {
            if let SimTcpEndpoint::Stream(s) = ep
                && s.local_addr == from
                && s.peer_addr == to
            {
                if found.is_some() {
                    return None;
                }
                found = Some(id);
            }
        }
        found
    }

    /// Black-hole sends and graceful FIN in the direction `from -> to` on one unique TCP connection.
    pub fn black_hole(&mut self, from: SocketAddr, to: SocketAddr) -> bool {
        let Some(id) = self.find_connection_direction(from, to) else {
            return false;
        };
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id) {
            if !s.write_closed {
                s.black_holed = true;
            }
            true
        } else {
            false
        }
    }

    /// Reset both directions of the unique TCP connection `(from, to)` and wake all waiters on both ends.
    pub fn abort_connection(
        &mut self,
        from: SocketAddr,
        to: SocketAddr,
    ) -> Option<Vec<SimNetWake>> {
        let id = self.find_connection_direction(from, to)?;
        let peer_id = match self.sockets.get(&id) {
            Some(SimTcpEndpoint::Stream(s)) => s.peer,
            _ => return None,
        };
        let mut wakes = Vec::new();
        for target_id in [id, peer_id] {
            if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&target_id) {
                s.reset = true;
                match s.owner {
                    SimNetOwner::Escrowed(_) | SimNetOwner::InTransit | SimNetOwner::Detached => {
                        s.pending_edge =
                            s.pending_edge.union(Ready::READABLE).union(Ready::WRITABLE);
                    }
                    SimNetOwner::Unit(u) => {
                        for w in s.ready_waiters.drain(..) {
                            wakes.push(SimNetWake {
                                unit: w.unit.or(Some(u)),
                                token: w.token,
                                shared_tag: s.shared_tag,
                                edge: Ready::READABLE,
                            });
                        }
                        for w in s.recv_waiters.drain(..) {
                            wakes.push(SimNetWake {
                                unit: w.unit.or(Some(u)),
                                token: w.token,
                                shared_tag: s.shared_tag,
                                edge: Ready::READABLE,
                            });
                        }
                        for w in s.send_waiters.drain(..) {
                            wakes.push(SimNetWake {
                                unit: w.unit.or(Some(u)),
                                token: w.token,
                                shared_tag: s.shared_tag,
                                edge: Ready::WRITABLE,
                            });
                        }
                        if let Some(tag) = s.shared_tag {
                            wakes.push(SimNetWake {
                                unit: Some(u),
                                token: 0,
                                shared_tag: Some(tag),
                                edge: Ready::READABLE.union(Ready::WRITABLE),
                            });
                        }
                    }
                }
            }
        }
        Some(wakes)
    }

    /// Mark `id` as `InTransit` while it crosses a Unit boundary (`CrossedSocket::SimWorld`).
    pub fn detach_for_crossing(&mut self, id: SimSocketId) -> bool {
        let Some(ep) = self.sockets.get_mut(&id) else {
            return false;
        };
        if matches!(ep.owner(), SimNetOwner::Escrowed(_)) {
            return false;
        }
        ep.set_owner(SimNetOwner::InTransit);
        match ep {
            SimTcpEndpoint::Listener(l) => {
                l.local_key = None;
            }
            SimTcpEndpoint::Stream(s) => {
                s.local_key = None;
            }
        }
        true
    }

    /// Bind `id` to `new_owner` in the receiving Unit (`CrossedSocket::SimWorld::attach`)
    /// and return any buffered edge readiness (`Ready::READABLE` / `Ready::WRITABLE`)
    /// that accumulated while in transit or is currently active on the pipe!
    pub fn attach_after_crossing(
        &mut self,
        id: SimSocketId,
        new_owner: SimUnitId,
        local_key: u64,
    ) -> Ready {
        // First inspect peer state for streams before borrowing `id` mutably.
        let (is_stream, stream_ready) = match self.sockets.get(&id) {
            Some(SimTcpEndpoint::Stream(s)) => {
                let pipe_cap = self.pipe_capacity(id, s.peer);
                let mut r = Ready::EMPTY;
                if s.is_writable(pipe_cap) {
                    r = r.union(Ready::WRITABLE);
                }
                if let Some(SimTcpEndpoint::Stream(p)) = self.sockets.get(&s.peer) {
                    let stalled = self.disrupted(p.local_addr.ip(), s.local_addr.ip())
                        == Some(SimPartition::Stall);
                    if !stalled
                        && (p.landed > 0
                            || p.reset
                            || s.reset
                            || (p.write_closed && !p.black_holed && p.outgoing.len() == p.landed))
                    {
                        r = r.union(Ready::READABLE);
                    }
                }
                (true, r)
            }
            Some(SimTcpEndpoint::Listener(_)) => (false, Ready::EMPTY),
            None => return Ready::EMPTY,
        };

        let Some(ep) = self.sockets.get_mut(&id) else {
            return Ready::EMPTY;
        };
        if matches!(ep.owner(), SimNetOwner::Escrowed(_)) {
            return Ready::EMPTY;
        }
        ep.set_owner(SimNetOwner::Unit(new_owner));
        if is_stream {
            if let SimTcpEndpoint::Stream(s) = ep {
                s.local_key = Some(local_key);
                let replayed = s.pending_edge.union(stream_ready);
                s.pending_edge = Ready::EMPTY;
                replayed
            } else {
                Ready::EMPTY
            }
        } else if let SimTcpEndpoint::Listener(l) = ep {
            l.local_key = Some(local_key);
            let mut replayed = l.pending_edge;
            if !l.queued.is_empty() {
                replayed = replayed.union(Ready::READABLE);
            }
            l.pending_edge = Ready::EMPTY;
            replayed
        } else {
            Ready::EMPTY
        }
    }

    /// Register a `SharedReceive` arrival tag on `id` so byte landings and write-room
    /// openings push `Ready` into the owning Unit's `SocketArrivals`.
    pub fn register_shared(&mut self, id: SimSocketId, tag: u64) -> bool {
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id) {
            s.shared_tag = Some(tag);
            true
        } else {
            false
        }
    }

    pub fn unregister_shared(&mut self, id: SimSocketId) {
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id) {
            s.shared_tag = None;
        }
    }

    pub fn local_addr(&self, id: SimSocketId) -> Result<SocketAddr, IoError> {
        match self.sockets.get(&id) {
            Some(SimTcpEndpoint::Listener(l)) => Ok(l.addr),
            Some(SimTcpEndpoint::Stream(s)) => Ok(s.local_addr),
            None => Err(NET_ERR_RESET),
        }
    }

    pub fn peer_addr(&self, id: SimSocketId) -> Result<SocketAddr, IoError> {
        match self.sockets.get(&id) {
            Some(SimTcpEndpoint::Stream(s)) => Ok(s.peer_addr),
            _ => Err(NET_ERR_RESET),
        }
    }

    /// Resolve a scripted hostname using `resolve_as` / `resolve_sequence`.
    pub fn resolve(&mut self, hostname: &str, max_addrs: usize) -> Result<Vec<IpAddr>, IoError> {
        let key = hostname.to_ascii_lowercase();
        let Some(answers) = self.dns.get(&key) else {
            return Err(NET_ERR_DENIED);
        };
        let count = self.resolve_counts.entry(key).or_insert(0);
        let idx = (*count).min(answers.len() - 1);
        *count += 1;
        Ok(answers[idx].iter().copied().take(max_addrs).collect())
    }

    /// Cancel any waiter registered under `token` on `id`.
    pub fn abort(&mut self, id: SimSocketId, token: u64) {
        match self.sockets.get_mut(&id) {
            Some(SimTcpEndpoint::Listener(l)) => {
                l.accept_waiters.retain(|w| w.token != token);
            }
            Some(SimTcpEndpoint::Stream(s)) => {
                s.ready_waiters.retain(|w| w.token != token);
                s.recv_waiters.retain(|w| w.token != token);
                s.send_waiters.retain(|w| w.token != token);
            }
            None => {}
        }
    }

    /// Release a whole socket/listener (`part == 0`), read half (`1`), or write half (`2`).
    pub fn release(&mut self, id: SimSocketId, part: u8) -> Vec<SimNetWake> {
        self.release_with_allowances(id, part, None).0
    }

    /// Release a socket/listener, refunding its `TcpKernelCharge` once to `allowances` and
    /// returning any stall deadlines to cancel on `WorldSimClock`.
    pub fn release_with_allowances(
        &mut self,
        id: SimSocketId,
        part: u8,
        mut allowances: Option<&mut SimAllowances>,
    ) -> (Vec<SimNetWake>, Vec<SimDeadlineCancel>) {
        let mut wakes = Vec::new();
        let mut cancels = Vec::new();
        if let Some(SimTcpEndpoint::Listener(_)) = self.sockets.get(&id) {
            if let Some(SimTcpEndpoint::Listener(l)) = self.sockets.remove(&id) {
                if let Some(a) = allowances.as_deref_mut() {
                    a.release_tcp(l.kernel_charge);
                }
                for waiter in l.accept_waiters {
                    wakes.push(SimNetWake {
                        unit: waiter.unit,
                        token: waiter.token,
                        shared_tag: None,
                        edge: Ready::READABLE,
                    });
                }
                for queued_id in l.queued {
                    if let Some(SimTcpEndpoint::Stream(queued)) = self.sockets.remove(&queued_id) {
                        if let Some(a) = allowances.as_deref_mut() {
                            a.release_tcp(queued.kernel_charge);
                        }
                        let peer_id = queued.peer;
                        if let Some(SimTcpEndpoint::Stream(peer)) = self.sockets.get_mut(&peer_id) {
                            peer.reset = true;
                        }
                        wakes.extend(self.notify_peer_readable(peer_id, queued.local_addr.ip()));
                    }
                }
            }
            return (wakes, cancels);
        }

        let Some(SimTcpEndpoint::Stream(local)) = self.sockets.get_mut(&id) else {
            return (wakes, cancels);
        };
        let peer_id = local.peer;
        let local_ip = local.local_addr.ip();
        match part {
            1 => {
                local.read_closed = true;
                local.ready_waiters.clear();
                local.recv_waiters.clear();
            }
            2 => {
                local.write_closed = true;
                local.send_waiters.clear();
            }
            _ => {
                local.read_closed = true;
                local.write_closed = true;
                local.ready_waiters.clear();
                local.recv_waiters.clear();
                local.send_waiters.clear();
            }
        }
        let local_done = local.read_closed && local.write_closed;
        let wrote_fin = local.write_closed;
        let read_shut = local.read_closed;
        let refund = if local_done {
            std::mem::take(&mut local.kernel_charge)
        } else {
            0
        };
        if local_done {
            // FIN may keep this pipe alive long after the broker discarded it.
            if matches!(local.owner, SimNetOwner::Escrowed(_)) {
                local.owner = SimNetOwner::Detached;
            }
            if let Some(a) = allowances {
                a.release_tcp(refund);
            }
            cancels.extend(self.cancel_socket_deadlines(id));
        }

        if read_shut {
            wakes.extend(self.wake_stream_writers(peer_id));
            if let Some(u) = self.notify_shared_writable(peer_id) {
                wakes.push(SimNetWake {
                    unit: Some(u),
                    token: 0,
                    shared_tag: None,
                    edge: Ready::EMPTY,
                });
            }
        }
        if wrote_fin {
            wakes.extend(self.notify_peer_readable(peer_id, local_ip));
        }
        if local_done {
            let peer_done = match self.sockets.get(&peer_id) {
                None => true,
                Some(SimTcpEndpoint::Stream(p)) => p.read_closed && p.write_closed,
                Some(SimTcpEndpoint::Listener(_)) => false,
            };
            if peer_done {
                self.sockets.remove(&id);
                self.sockets.remove(&peer_id);
                self.audit.remove(&id);
                self.audit.remove(&peer_id);
            }
        }
        (wakes, cancels)
    }

    /// Stage a peer-to-peer mock TLS client hello (`std.sim.net.accept_tls` / `handshake_as`).
    pub fn tls_client_hello(
        &mut self,
        client_id: SimSocketId,
        server_name: &str,
        alpn: Vec<u8>,
    ) -> Result<Option<Result<SimTlsHandshake, SimTlsFailure>>, IoError> {
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get(&client_id)
            && s.options.stamps.is_some()
        {
            return Err(NET_ERR_OPTION_UNSUPPORTED);
        }
        let lower = server_name.to_ascii_lowercase();
        if let Some(scripted) = self.tls_outcomes.get(&lower).cloned() {
            return Ok(Some(scripted));
        }
        if !self.tls_server {
            return Ok(Some(Err(SimTlsFailure { case: 1, detail: 0 })));
        }
        let peer_id = match self.sockets.get(&client_id) {
            Some(SimTcpEndpoint::Stream(s)) => s.peer,
            _ => return Err(NET_ERR_RESET),
        };
        if let Some(SimTcpEndpoint::Stream(peer)) = self.sockets.get_mut(&peer_id) {
            peer.tls_hello = Some(SimTlsHello {
                server_name: lower,
                alpn,
            });
            Ok(None)
        } else {
            Err(NET_ERR_RESET)
        }
    }

    /// Inspect a staged mock TLS client hello on the server side.
    pub fn tls_server_hello(&self, server_id: SimSocketId) -> Option<&SimTlsHello> {
        match self.sockets.get(&server_id) {
            Some(SimTcpEndpoint::Stream(s)) => s.tls_hello.as_ref(),
            _ => None,
        }
    }

    /// Complete a peer-to-peer mock TLS handshake from the server side.
    pub fn tls_server_accept(
        &mut self,
        server_id: SimSocketId,
        chosen_alpn: Vec<u8>,
    ) -> Result<SimTlsHandshake, IoError> {
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get(&server_id)
            && s.options.stamps.is_some()
        {
            return Err(NET_ERR_OPTION_UNSUPPORTED);
        }
        let (peer_id, hello) = match self.sockets.get_mut(&server_id) {
            Some(SimTcpEndpoint::Stream(s)) => {
                let Some(hello) = s.tls_hello.take() else {
                    return Err(NET_ERR_RESET);
                };
                (s.peer, hello)
            }
            _ => return Err(NET_ERR_RESET),
        };
        let handshake = SimTlsHandshake {
            alpn: chosen_alpn,
            peer_name: hello.server_name,
        };
        if let Some(SimTcpEndpoint::Stream(client)) = self.sockets.get_mut(&peer_id) {
            client.tls_result = Some(Ok(handshake.clone()));
        }
        Ok(handshake)
    }

    /// Take a completed peer-to-peer mock TLS handshake result on the client side.
    pub fn tls_take_result(
        &mut self,
        client_id: SimSocketId,
    ) -> Option<Result<SimTlsHandshake, SimTlsFailure>> {
        match self.sockets.get_mut(&client_id) {
            Some(SimTcpEndpoint::Stream(s)) => s.tls_result.take(),
            _ => None,
        }
    }

    pub(super) fn push_ready_waiter(
        &mut self,
        id: SimSocketId,
        token: u64,
        unit: Option<SimUnitId>,
    ) {
        if token == 0 {
            return;
        }
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id)
            && !s.ready_waiters.iter().any(|w| w.token == token)
        {
            s.ready_waiters.push(SimNetWaiter { token, unit });
        }
    }

    pub(super) fn push_recv_waiter(
        &mut self,
        id: SimSocketId,
        token: u64,
        unit: Option<SimUnitId>,
    ) {
        if token == 0 {
            return;
        }
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id)
            && !s.recv_waiters.iter().any(|w| w.token == token)
        {
            s.recv_waiters.push(SimNetWaiter { token, unit });
        }
    }

    pub(super) fn push_send_waiter(
        &mut self,
        id: SimSocketId,
        token: u64,
        unit: Option<SimUnitId>,
    ) {
        if token == 0 {
            return;
        }
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id)
            && !s.send_waiters.iter().any(|w| w.token == token)
        {
            s.send_waiters.push(SimNetWaiter { token, unit });
        }
    }

    pub(super) fn notify_peer_readable(
        &mut self,
        peer_id: SimSocketId,
        sender_ip: IpAddr,
    ) -> Vec<SimNetWake> {
        let Some(SimTcpEndpoint::Stream(peer)) = self.sockets.get(&peer_id) else {
            return Vec::new();
        };
        let peer_ip = peer.local_addr.ip();
        if self.disrupted(sender_ip, peer_ip) == Some(SimPartition::Stall) {
            // Link is stalled: bytes stay buffered in `outgoing`/`landed`,
            // and waiters remain parked until `restore` (or timeout).
            return Vec::new();
        }
        let mut wakes = Vec::new();
        if let Some(SimTcpEndpoint::Stream(peer)) = self.sockets.get_mut(&peer_id) {
            match peer.owner {
                SimNetOwner::Escrowed(_) | SimNetOwner::InTransit => {
                    peer.pending_edge = peer.pending_edge.union(Ready::READABLE);
                }
                SimNetOwner::Unit(u) => {
                    for w in peer.ready_waiters.drain(..) {
                        wakes.push(SimNetWake {
                            unit: w.unit.or(Some(u)),
                            token: w.token,
                            shared_tag: peer.shared_tag,
                            edge: Ready::READABLE,
                        });
                    }
                    for w in peer.recv_waiters.drain(..) {
                        wakes.push(SimNetWake {
                            unit: w.unit.or(Some(u)),
                            token: w.token,
                            shared_tag: peer.shared_tag,
                            edge: Ready::READABLE,
                        });
                    }
                    if let Some(tag) = peer.shared_tag {
                        wakes.push(SimNetWake {
                            unit: Some(u),
                            token: 0,
                            shared_tag: Some(tag),
                            edge: Ready::READABLE,
                        });
                    }
                }
                SimNetOwner::Detached => {
                    peer.pending_edge = peer.pending_edge.union(Ready::READABLE);
                }
            }
        }
        if let Some(u) = self.notify_shared_readable(peer_id) {
            wakes.push(SimNetWake {
                unit: Some(u),
                token: 0,
                shared_tag: None,
                edge: Ready::EMPTY,
            });
        }
        wakes
    }

    pub(super) fn wake_stream_writers(&mut self, id: SimSocketId) -> Vec<SimNetWake> {
        let mut wakes = Vec::new();
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id) {
            match s.owner {
                SimNetOwner::Escrowed(_) | SimNetOwner::InTransit => {
                    s.pending_edge = s.pending_edge.union(Ready::WRITABLE);
                }
                SimNetOwner::Unit(u) => {
                    for w in s.send_waiters.drain(..) {
                        wakes.push(SimNetWake {
                            unit: w.unit.or(Some(u)),
                            token: w.token,
                            shared_tag: s.shared_tag,
                            edge: Ready::WRITABLE,
                        });
                    }
                }
                SimNetOwner::Detached => {}
            }
        }
        if let Some(u) = self.notify_shared_writable(id) {
            wakes.push(SimNetWake {
                unit: Some(u),
                token: 0,
                shared_tag: None,
                edge: Ready::EMPTY,
            });
        }
        wakes
    }

    pub(super) fn wake_broken_endpoints(&mut self, from: IpAddr, to: IpAddr) -> Vec<SimNetWake> {
        let mut wakes = Vec::new();
        let ids: Vec<SimSocketId> = self.sockets.keys().copied().collect();
        for id in ids {
            let mut wake_r = false;
            let mut wake_w = false;
            if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id) {
                let owner_unit = match s.owner {
                    SimNetOwner::Unit(u) => Some(u),
                    _ => None,
                };
                if s.local_addr.ip() == from && s.peer_addr.ip() == to {
                    wake_w = true;
                    for w in s.send_waiters.drain(..) {
                        wakes.push(SimNetWake {
                            unit: w.unit.or(owner_unit),
                            token: w.token,
                            shared_tag: s.shared_tag,
                            edge: Ready::WRITABLE,
                        });
                    }
                }
                if s.peer_addr.ip() == from && s.local_addr.ip() == to {
                    wake_r = true;
                    for w in s.ready_waiters.drain(..) {
                        wakes.push(SimNetWake {
                            unit: w.unit.or(owner_unit),
                            token: w.token,
                            shared_tag: s.shared_tag,
                            edge: Ready::READABLE,
                        });
                    }
                    for w in s.recv_waiters.drain(..) {
                        wakes.push(SimNetWake {
                            unit: w.unit.or(owner_unit),
                            token: w.token,
                            shared_tag: s.shared_tag,
                            edge: Ready::READABLE,
                        });
                    }
                }
            }
            if wake_r && let Some(u) = self.notify_shared_readable(id) {
                wakes.push(SimNetWake {
                    unit: Some(u),
                    token: 0,
                    shared_tag: None,
                    edge: Ready::EMPTY,
                });
            }
            if wake_w && let Some(u) = self.notify_shared_writable(id) {
                wakes.push(SimNetWake {
                    unit: Some(u),
                    token: 0,
                    shared_tag: None,
                    edge: Ready::EMPTY,
                });
            }
        }
        wakes
    }

    pub(super) fn wake_restored_endpoints(&mut self, from: IpAddr, to: IpAddr) -> Vec<SimNetWake> {
        let mut wakes = Vec::new();
        let ids: Vec<SimSocketId> = self.sockets.keys().copied().collect();
        for id in ids {
            let (is_sender, is_receiver, peer_id) = match self.sockets.get(&id) {
                Some(SimTcpEndpoint::Stream(s)) => (
                    s.local_addr.ip() == from && s.peer_addr.ip() == to,
                    s.peer_addr.ip() == from && s.local_addr.ip() == to,
                    s.peer,
                ),
                _ => continue,
            };
            if is_sender {
                wakes.extend(self.wake_stream_writers(id));
            }
            if is_receiver {
                let has_data_or_fin = match self.sockets.get(&peer_id) {
                    Some(SimTcpEndpoint::Stream(p)) => {
                        p.landed > 0
                            || p.reset
                            || (p.write_closed && !p.black_holed && p.outgoing.len() == p.landed)
                    }
                    _ => false,
                };
                if has_data_or_fin {
                    wakes.extend(self.notify_peer_readable(id, from));
                }
            }
        }
        wakes
    }
}

impl WorldSimNet {
    pub(crate) fn escrow(&mut self, id: SimSocketId, request: u64, unit: SimUnitId) {
        assert_eq!(self.sockets[&id].owner(), SimNetOwner::Unit(unit));
        if let SimTcpEndpoint::Stream(s) = &self.sockets[&id] {
            let peer = s.peer;
            for stream in [peer, id] {
                if let Some(SimTcpEndpoint::Stream(pipe)) = self.sockets.get(&stream) {
                    self.audit
                        .entry(stream)
                        .or_insert_with(|| audit::StreamAudit::from_pipe(pipe));
                }
            }
        }
        assert!(self.detach_for_crossing(id));
        self.sockets
            .get_mut(&id)
            .unwrap()
            .set_owner(SimNetOwner::Escrowed(request));
    }

    pub(crate) fn leave_escrow(
        &mut self,
        id: SimSocketId,
        request: u64,
        unit: SimUnitId,
        key: u64,
    ) -> Ready {
        let ep = self.sockets.get_mut(&id).unwrap();
        assert_eq!(ep.owner(), SimNetOwner::Escrowed(request));
        ep.set_owner(SimNetOwner::InTransit);
        self.attach_after_crossing(id, unit, key)
    }
}
