//! World-level simulated TCP network provider (`WorldSimNet`, P1 §2.2).
//!
//! Promotes `std.sim.net` to a host-level provider owned by `SimWorld` so whole
//! plain TCP sockets and listeners cross Units cleanly (`CrossedSocket::SimWorld`)
//! with zero `UnitSocket` stops and zero host socket syscalls.

use crate::{
    allowances::SimAllowances,
    clock::WorldEventKey,
    profile::{DOMAIN_NET, derive_stream},
};
use hirsel_core_net::{SplitMix64, tcp_options::TcpOptions};
use hirsel_rt_kernel::{
    provider::IoError,
    sim_hooks::{SimClockId, SimEventSeq, SimObjectId, SimUnitId},
    units::Ready,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

/// NetError IoError tags matching `crates/hirsel-rt-host/src/os_net.rs`.
pub const NET_ERR_DENIED: IoError = IoError { tag: 1, code: 0 };
pub const NET_ERR_REFUSED: IoError = IoError { tag: 2, code: 0 };
pub const NET_ERR_IN_USE: IoError = IoError { tag: 4, code: 0 };
pub const NET_ERR_RESET: IoError = IoError { tag: 5, code: 0 };
pub const NET_ERR_TIMED_OUT: IoError = IoError { tag: 6, code: 0 };
pub const NET_ERR_EINVAL: IoError = IoError { tag: 8, code: 22 };
pub const NET_ERR_OPTION_UNSUPPORTED: IoError = IoError {
    tag: 8,
    code: hirsel_core_net::tcp_options::OPTION_UNSUPPORTED,
};
pub const NET_ERR_EXHAUSTED: IoError = IoError { tag: 13, code: 0 };

/// World-unique identifier for a simulated TCP socket or listener.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimSocketId(pub SimObjectId);

/// Link buffer, fragmentation, and propagation settings for `WorldSimNet`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimNetConfig {
    /// Maximum unconsumed outgoing bytes buffered per pipe direction.
    pub queue_bytes: u64,
    /// Maximum bytes committed per send or receive fragment.
    pub fragment_bytes: u64,
    /// One-way propagation latency on `T_world` (nanoseconds).
    pub latency_ns: u64,
    /// When `true`, draw seeded random fragment sizes in `1..=limit` from `DOMAIN_NET`.
    pub random_fragments: bool,
}

impl Default for SimNetConfig {
    fn default() -> Self {
        Self {
            queue_bytes: 65_536,
            fragment_bytes: 65_536,
            latency_ns: 0,
            random_fragments: false,
        }
    }
}

impl SimNetConfig {
    /// Compact 8-byte buffer / fragment preset mirroring `std.sim.net.defaults()`.
    pub const fn compact() -> Self {
        Self {
            queue_bytes: 8,
            fragment_bytes: 8,
            latency_ns: 0,
            random_fragments: true,
        }
    }
}

/// Directional link partition action (`std.sim.net.Partition`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimPartition {
    /// Silently stall traffic in this direction until restored (deadlines still expire).
    Stall,
    /// Immediately report connection reset (`NET_ERR_RESET`).
    Break,
}

/// Current Unit ownership state of a simulated TCP endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimNetOwner {
    /// Owned by a specific Unit.
    Unit(SimUnitId),
    /// Detached from sender's `Files` and travelling across a cross-Unit `conn`.
    /// Bytes arriving while `InTransit` buffer cleanly in the pipe and accumulate
    /// `pending_edge` for immediate replay upon `attach` in the receiving Unit.
    InTransit,
    /// Fenced by the broker until activation or rollback. The peer pipe remains live.
    Escrowed(u64),
    /// No Unit currently bound (e.g. listener backlog entry prior to `accept`).
    Detached,
}

/// Mock peer-to-peer TLS handshake result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimTlsHandshake {
    pub alpn: Vec<u8>,
    pub peer_name: String,
}

/// Mock TLS handshake failure detail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimTlsFailure {
    pub case: u8,
    pub detail: u8,
}

/// Client hello payload staged during a peer-to-peer mock TLS handshake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimTlsHello {
    pub server_name: String,
    pub alpn: Vec<u8>,
}

/// P3 TCP socket options mirrored on each simulated TCP stream and listener.
pub type SimTcpOptions = TcpOptions;

/// A waiter parked on a simulated TCP endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimNetWaiter {
    pub token: u64,
    pub unit: Option<SimUnitId>,
}

/// Wake action produced by a `WorldSimNet` state transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimNetWake {
    pub unit: Option<SimUnitId>,
    pub token: u64,
    pub shared_tag: Option<u64>,
    pub edge: Ready,
}

/// Simulated TCP listener state.
#[derive(Clone, Debug)]
pub struct SimTcpListener {
    pub id: SimSocketId,
    pub owner: SimNetOwner,
    pub addr: SocketAddr,
    pub backlog: usize,
    pub queued: VecDeque<SimSocketId>,
    pub accept_waiters: Vec<SimNetWaiter>,
    pub local_key: Option<u64>,
    pub pending_edge: Ready,
    pub options: TcpOptions,
    pub stamp_clock: Option<SimClockId>,
    pub kernel_charge: u64,
}

/// Simulated TCP stream endpoint state (one half of a connected pipe pair).
#[derive(Clone, Debug)]
pub struct SimTcpStream {
    pub id: SimSocketId,
    pub peer: SimSocketId,
    pub owner: SimNetOwner,
    pub local_addr: SocketAddr,
    pub peer_addr: SocketAddr,
    /// Bytes sent by THIS endpoint and not yet read by `peer`.
    /// The first `landed` bytes have arrived; the tail is still in flight on `T_world`.
    pub outgoing: VecDeque<u8>,
    pub landed: usize,
    /// Landed segment chunks `(remaining_bytes, land_world_ns)` for coalesced RX timestamps.
    pub landed_stamps: VecDeque<(usize, u64)>,
    pub read_closed: bool,
    pub write_closed: bool,
    pub black_holed: bool,
    pub reset: bool,
    pub ready_waiters: Vec<SimNetWaiter>,
    pub recv_waiters: Vec<SimNetWaiter>,
    pub send_waiters: Vec<SimNetWaiter>,
    pub local_key: Option<u64>,
    pub shared_tag: Option<u64>,
    pub shared_read: Option<(SimObjectId, u64)>,
    pub shared_write: Option<(SimObjectId, u64)>,
    pub pending_edge: Ready,
    pub tls_hello: Option<SimTlsHello>,
    pub tls_result: Option<Result<SimTlsHandshake, SimTlsFailure>>,
    pub options: TcpOptions,
    pub stamp_clock: Option<SimClockId>,
    pub kernel_charge: u64,
    pub tx_byte_cursor: u32,
    pub bytes_sent: u64,
    pub black_holed_bytes: u64,
    pub bytes_acked: u64,
    pub bytes_received: u64,
    pub retransmits: u64,
    pub stall_gen: u64,
    pub stall_timeout: Option<(u64, WorldEventKey, u64)>,
    pub keepalive_timeout: Option<(u64, WorldEventKey, u64)>,
}

impl SimTcpStream {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: SimSocketId,
        peer: SimSocketId,
        owner: SimNetOwner,
        local_addr: SocketAddr,
        peer_addr: SocketAddr,
        options: TcpOptions,
        stamp_clock: Option<SimClockId>,
        kernel_charge: u64,
    ) -> Self {
        Self {
            id,
            peer,
            owner,
            local_addr,
            peer_addr,
            outgoing: VecDeque::new(),
            landed: 0,
            landed_stamps: VecDeque::new(),
            read_closed: false,
            write_closed: false,
            black_holed: false,
            reset: false,
            ready_waiters: Vec::new(),
            recv_waiters: Vec::new(),
            send_waiters: Vec::new(),
            local_key: None,
            shared_tag: None,
            shared_read: None,
            shared_write: None,
            pending_edge: Ready::EMPTY,
            tls_hello: None,
            tls_result: None,
            options,
            stamp_clock,
            kernel_charge,
            tx_byte_cursor: 0,
            bytes_sent: 0,
            black_holed_bytes: 0,
            bytes_acked: 0,
            bytes_received: 0,
            retransmits: 0,
            stall_gen: 0,
            stall_timeout: None,
            keepalive_timeout: None,
        }
    }
}

/// An endpoint stored in `WorldSimNet::sockets`.
#[derive(Clone, Debug)]
pub enum SimTcpEndpoint {
    Listener(SimTcpListener),
    Stream(SimTcpStream),
}

impl SimTcpEndpoint {
    pub fn owner(&self) -> SimNetOwner {
        match self {
            Self::Listener(l) => l.owner,
            Self::Stream(s) => s.owner,
        }
    }

    pub fn set_owner(&mut self, owner: SimNetOwner) {
        match self {
            Self::Listener(l) => l.owner = owner,
            Self::Stream(s) => s.owner = owner,
        }
    }
}

/// Bytes in flight from `sender` to its peer, scheduled to land at `arrive_at_ns`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimFlight {
    pub arrive_at_ns: u64,
    pub seq: SimEventSeq,
    pub sender: SimSocketId,
    pub count: usize,
}

/// World-level simulated TCP/DNS/TLS network owned per `SimWorld` (zero globals).
pub struct WorldSimNet {
    root_seed: u64,
    config: SimNetConfig,
    rng: SplitMix64,
    ephemeral_cursor: u16,
    source_ip: Option<IpAddr>,
    partitions: BTreeMap<(IpAddr, IpAddr), SimPartition>,
    dns: BTreeMap<String, Vec<Vec<IpAddr>>>,
    resolve_counts: BTreeMap<String, usize>,
    local_addrs: BTreeSet<IpAddr>,
    tls_server: bool,
    tls_outcomes: BTreeMap<String, Result<SimTlsHandshake, SimTlsFailure>>,
    sockets: BTreeMap<SimSocketId, SimTcpEndpoint>,
    flights: BTreeMap<(u64, SimEventSeq), SimFlight>,
    // Independent FIFO oracle for handover streams. Only armed on escrow.
    audit: BTreeMap<SimSocketId, audit::StreamAudit>,
    shared_sets: BTreeMap<SimObjectId, shared::SimSharedSet>,
    pending_shared_readies: Vec<hirsel_rt_kernel::readiness::Readies>,
    secret_sends: u64,
}

impl WorldSimNet {
    /// Construct a fresh `WorldSimNet` seeded from `DOMAIN_NET` (`"hirsel.sim-net.v1"`).
    pub fn new(root_seed: u64) -> Self {
        Self {
            root_seed,
            config: SimNetConfig::default(),
            rng: derive_stream(DOMAIN_NET, &[&root_seed.to_le_bytes()]),
            ephemeral_cursor: 0,
            source_ip: None,
            partitions: BTreeMap::new(),
            dns: BTreeMap::new(),
            resolve_counts: BTreeMap::new(),
            local_addrs: BTreeSet::new(),
            tls_server: false,
            tls_outcomes: BTreeMap::new(),
            sockets: BTreeMap::new(),
            flights: BTreeMap::new(),
            audit: BTreeMap::new(),
            shared_sets: BTreeMap::new(),
            pending_shared_readies: Vec::new(),
            secret_sends: 0,
        }
    }

    pub fn config(&self) -> SimNetConfig {
        self.config
    }

    pub fn set_config(&mut self, config: SimNetConfig) {
        assert!(config.queue_bytes != 0, "queue_bytes must be non-zero");
        assert!(
            config.fragment_bytes != 0,
            "fragment_bytes must be non-zero"
        );
        self.config = config;
    }

    pub fn set_source_ip(&mut self, ip: Option<IpAddr>) {
        self.source_ip = ip;
    }

    pub fn source_ip(&self) -> Option<IpAddr> {
        self.source_ip
    }

    pub fn accept_tls(&mut self, enabled: bool) {
        self.tls_server = enabled;
    }

    pub fn handshake_as(
        &mut self,
        hostname: impl Into<String>,
        outcome: Result<SimTlsHandshake, SimTlsFailure>,
    ) {
        self.tls_outcomes
            .insert(hostname.into().to_ascii_lowercase(), outcome);
    }

    /// Script a single DNS answer list for `hostname`.
    pub fn resolve_as(&mut self, hostname: impl Into<String>, addrs: Vec<IpAddr>) {
        self.resolve_sequence(hostname, vec![addrs]);
    }

    /// Script an ordered sequence of DNS answers (replaying the last entry once exhausted).
    pub fn resolve_sequence(&mut self, hostname: impl Into<String>, answers: Vec<Vec<IpAddr>>) {
        assert!(!answers.is_empty(), "resolve_sequence requires >= 1 answer");
        let key = hostname.into().to_ascii_lowercase();
        self.dns.insert(key.clone(), answers);
        self.resolve_counts.remove(&key);
    }

    /// Mark addresses as belonging to this simulated host (NET-18 public-only refusal).
    pub fn local_as(&mut self, addrs: impl IntoIterator<Item = IpAddr>) {
        self.local_addrs.extend(addrs);
    }

    /// Install a directional partition from `from` to `to`.
    /// Returns wakes for any parked waiters that immediately observe `Break` (Reset).
    pub fn cut(&mut self, from: IpAddr, to: IpAddr, action: SimPartition) -> Vec<SimNetWake> {
        self.partitions.insert((from, to), action);
        if action == SimPartition::Break {
            self.wake_broken_endpoints(from, to)
        } else {
            Vec::new()
        }
    }

    /// Remove a directional partition from `from` to `to` and wake all endpoints
    /// whose stalled reads/writes/readiness can now progress.
    pub fn restore(&mut self, from: IpAddr, to: IpAddr) -> Vec<SimNetWake> {
        self.partitions.remove(&(from, to));
        self.wake_restored_endpoints(from, to)
    }

    /// Remove all active directional partitions and wake all waiting endpoints.
    pub fn restore_all(&mut self) -> Vec<SimNetWake> {
        let links: Vec<_> = self.partitions.keys().copied().collect();
        self.partitions.clear();
        let mut wakes = Vec::new();
        for (from, to) in links {
            wakes.extend(self.wake_restored_endpoints(from, to));
        }
        wakes
    }

    pub fn disrupted(&self, from: IpAddr, to: IpAddr) -> Option<SimPartition> {
        self.partitions.get(&(from, to)).copied()
    }

    pub fn split(&self, a: IpAddr, b: IpAddr) -> Option<SimPartition> {
        self.disrupted(a, b).or_else(|| self.disrupted(b, a))
    }

    pub fn endpoint(&self, id: SimSocketId) -> Option<&SimTcpEndpoint> {
        self.sockets.get(&id)
    }

    pub fn sockets(&self) -> &BTreeMap<SimSocketId, SimTcpEndpoint> {
        &self.sockets
    }

    pub fn flights(&self) -> &BTreeMap<(u64, SimEventSeq), SimFlight> {
        &self.flights
    }

    pub fn secret_sends(&self) -> u64 {
        self.secret_sends
    }

    pub fn record_secret_send(&mut self) {
        self.secret_sends += 1;
    }

    fn find_listener(&self, addr: SocketAddr) -> Option<SimSocketId> {
        for (&id, ep) in &self.sockets {
            if let SimTcpEndpoint::Listener(l) = ep
                && l.addr.port() == addr.port()
                && (ip_covers(l.addr.ip(), addr.ip()) || ip_covers(addr.ip(), l.addr.ip()))
            {
                return Some(id);
            }
        }
        None
    }

    fn alloc_ephemeral_port(&mut self, ip: IpAddr) -> Option<u16> {
        let origin = self.ephemeral_cursor;
        let mut cursor = origin;
        loop {
            let port = 1024u16.wrapping_add(cursor);
            cursor = ((u32::from(cursor) + 1) % 64_512) as u16;
            let candidate = SocketAddr::new(ip, port);
            if self.find_listener(candidate).is_none() {
                self.ephemeral_cursor = cursor;
                return Some(port);
            }
            if cursor == origin {
                return None;
            }
        }
    }

    /// Bind a simulated TCP listener at `wanted` with canonical default options.
    pub fn listen(
        &mut self,
        id: SimSocketId,
        owner: SimNetOwner,
        wanted: SocketAddr,
        backlog: u16,
    ) -> Result<SocketAddr, IoError> {
        self.listen_with(
            id,
            owner,
            wanted,
            backlog,
            TcpOptions::defaults(),
            None,
            None,
        )
    }

    /// Connect to a simulated TCP listener at `remote_addr` with canonical default options,
    /// creating a matched `(client_id, server_id)` pipe pair and waking any parked `accept` waiter.
    pub fn connect(
        &mut self,
        client_id: SimSocketId,
        server_id: SimSocketId,
        client_owner: SimNetOwner,
        remote_addr: SocketAddr,
        public: bool,
    ) -> Result<(SocketAddr, Vec<SimNetWake>), IoError> {
        self.connect_with(
            client_id,
            server_id,
            client_owner,
            remote_addr,
            public,
            TcpOptions::defaults(),
            None,
            None,
        )
    }

    /// Accept the next queued peer from `listener_id`, assigning `caller_owner`.
    /// Returns `Ok(None)` when the queue is empty and registers `token` as waiter.
    pub fn accept(
        &mut self,
        listener_id: SimSocketId,
        caller_owner: SimNetOwner,
        token: u64,
        caller_unit: Option<SimUnitId>,
    ) -> Result<Option<(SimSocketId, SocketAddr)>, IoError> {
        self.accept_with(listener_id, caller_owner, token, caller_unit, None)
    }

    /// Check NET-1 receive readiness on `id`: returns `Ok(true)` if the next receive
    /// would not block, `Ok(false)` if parked, or `Err(NET_ERR_RESET)` on reset/break.
    pub fn recv_ready(
        &mut self,
        id: SimSocketId,
        token: u64,
        caller_unit: Option<SimUnitId>,
    ) -> Result<bool, IoError> {
        let (peer_id, local_addr, local_reset) = match self.sockets.get(&id) {
            Some(SimTcpEndpoint::Stream(s)) if !matches!(s.owner, SimNetOwner::Escrowed(_)) => {
                (s.peer, s.local_addr, s.reset)
            }
            _ => return Err(NET_ERR_RESET),
        };
        let (peer_addr, peer_reset, landed, flying, fin_visible) = match self.sockets.get(&peer_id)
        {
            Some(SimTcpEndpoint::Stream(p)) => (
                p.local_addr,
                p.reset,
                p.landed,
                p.outgoing.len() != p.landed,
                p.write_closed && !p.black_holed,
            ),
            _ => return Err(NET_ERR_RESET),
        };
        if local_reset || peer_reset {
            return Err(NET_ERR_RESET);
        }
        match self.disrupted(peer_addr.ip(), local_addr.ip()) {
            Some(SimPartition::Break) => return Err(NET_ERR_RESET),
            Some(SimPartition::Stall) => {
                self.push_ready_waiter(id, token, caller_unit);
                return Ok(false);
            }
            None => {}
        }
        if landed == 0 && (!fin_visible || flying) {
            self.push_ready_waiter(id, token, caller_unit);
            return Ok(false);
        }
        Ok(true)
    }

    /// Receive up to `buf.len()` landed bytes from `id`'s peer pipe.
    /// Returns `Ok((Some(n), wakes))` (with `n == 0` on EOF/empty buffer),
    /// `Ok((None, []))` when waiting (registering `token`), or `Err(IoError)` on reset/break.
    pub fn recv(
        &mut self,
        id: SimSocketId,
        buf: &mut [u8],
        token: u64,
        caller_unit: Option<SimUnitId>,
    ) -> Result<(Option<usize>, Vec<SimNetWake>), IoError> {
        let (got, wakes) = self.recv_inner(id, buf, token, caller_unit)?;
        Ok((got.map(|(n, _)| n), wakes))
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn recv_inner(
        &mut self,
        id: SimSocketId,
        buf: &mut [u8],
        token: u64,
        caller_unit: Option<SimUnitId>,
    ) -> Result<(Option<(usize, u64)>, Vec<SimNetWake>), IoError> {
        let (peer_id, local_addr, local_reset) = match self.sockets.get(&id) {
            Some(SimTcpEndpoint::Stream(s)) if !matches!(s.owner, SimNetOwner::Escrowed(_)) => {
                (s.peer, s.local_addr, s.reset)
            }
            _ => return Err(NET_ERR_RESET),
        };
        let (peer_addr, peer_reset, landed, flying, fin_visible) = match self.sockets.get(&peer_id)
        {
            Some(SimTcpEndpoint::Stream(p)) => (
                p.local_addr,
                p.reset,
                p.landed,
                p.outgoing.len() != p.landed,
                p.write_closed && !p.black_holed,
            ),
            _ => return Err(NET_ERR_RESET),
        };
        if local_reset || peer_reset {
            return Err(NET_ERR_RESET);
        }
        match self.disrupted(peer_addr.ip(), local_addr.ip()) {
            Some(SimPartition::Break) => return Err(NET_ERR_RESET),
            Some(SimPartition::Stall) => {
                self.push_recv_waiter(id, token, caller_unit);
                return Ok((None, Vec::new()));
            }
            None => {}
        }
        let room = buf.len();
        if room == 0 {
            return Ok((Some((0, 0)), Vec::new()));
        }
        let limit = (self.config.fragment_bytes as usize).min(room).min(landed);
        if limit == 0 {
            if !fin_visible || flying {
                self.push_recv_waiter(id, token, caller_unit);
                return Ok((None, Vec::new()));
            }
            return Ok((Some((0, 0)), Vec::new()));
        }
        let take_n = if self.config.random_fragments && limit > 1 {
            1 + self.rng.choose(limit)
        } else {
            limit
        };
        let pipe_cap = self.pipe_capacity(peer_id, id);
        let mut wakes = Vec::new();
        let mut newest_land_ns = 0u64;
        let mut notify_peer_shared_writable = false;
        if let Some(SimTcpEndpoint::Stream(peer)) = self.sockets.get_mut(&peer_id) {
            for slot in buf.iter_mut().take(take_n) {
                if let Some(byte) = peer.outgoing.pop_front() {
                    *slot = byte;
                }
            }
            peer.landed = peer.landed.saturating_sub(take_n);
            let mut rem = take_n;
            while rem > 0 {
                if let Some((chunk_bytes, land_ns)) = peer.landed_stamps.front_mut() {
                    newest_land_ns = *land_ns;
                    if *chunk_bytes <= rem {
                        rem -= *chunk_bytes;
                        peer.landed_stamps.pop_front();
                    } else {
                        *chunk_bytes -= rem;
                        rem = 0;
                    }
                } else {
                    break;
                }
            }
            if let Some(audit) = self.audit.get_mut(&peer_id) {
                audit.read(&buf[..take_n], newest_land_ns);
            }
            // Opening queue room (and satisfying `notsent_lowat`) wakes any blocked writer on `peer`.
            if peer.is_writable(pipe_cap) {
                notify_peer_shared_writable = true;
                match peer.owner {
                    SimNetOwner::Escrowed(_) | SimNetOwner::InTransit => {
                        peer.pending_edge = peer.pending_edge.union(Ready::WRITABLE);
                    }
                    SimNetOwner::Unit(u) => {
                        for waiter in peer.send_waiters.drain(..) {
                            wakes.push(SimNetWake {
                                unit: waiter.unit.or(Some(u)),
                                token: waiter.token,
                                shared_tag: peer.shared_tag,
                                edge: Ready::WRITABLE,
                            });
                        }
                        if let Some(tag) = peer.shared_tag {
                            wakes.push(SimNetWake {
                                unit: Some(u),
                                token: 0,
                                shared_tag: Some(tag),
                                edge: Ready::WRITABLE,
                            });
                        }
                    }
                    SimNetOwner::Detached => {}
                }
            }
        }
        if let Some(SimTcpEndpoint::Stream(local)) = self.sockets.get_mut(&id) {
            local.bytes_received = local.bytes_received.saturating_add(take_n as u64);
        }
        if notify_peer_shared_writable && let Some(u) = self.notify_shared_writable(peer_id) {
            wakes.push(SimNetWake {
                unit: Some(u),
                token: 0,
                shared_tag: None,
                edge: Ready::EMPTY,
            });
        }
        Ok((Some((take_n, newest_land_ns)), wakes))
    }

    /// Send bytes from `prefix` then `tail` over `id`.
    /// When `latency_ns > 0`, returns `Some(SimFlight)` for the caller/coordinator to
    /// schedule on `T_world` (`EventDomain::WorldNet`); when `latency_ns == 0`, bytes
    /// land immediately and return receiver wakes.
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    pub fn send(
        &mut self,
        id: SimSocketId,
        prefix: &[u8],
        tail: &[u8],
        now_world_ns: u64,
        seq: SimEventSeq,
        token: u64,
        caller_unit: Option<SimUnitId>,
    ) -> Result<(Option<(usize, Option<SimFlight>)>, Vec<SimNetWake>), IoError> {
        let (peer_id, local_addr, local_reset, local_black_holed, queued, notsent_lowat) =
            match self.sockets.get(&id) {
                Some(SimTcpEndpoint::Stream(s)) if !matches!(s.owner, SimNetOwner::Escrowed(_)) => {
                    (
                        s.peer,
                        s.local_addr,
                        s.reset,
                        s.black_holed,
                        s.outgoing.len(),
                        s.options.notsent_lowat as usize,
                    )
                }
                _ => return Err(NET_ERR_RESET),
            };
        let (peer_addr, peer_reset, peer_read_closed) = match self.sockets.get(&peer_id) {
            Some(SimTcpEndpoint::Stream(p)) => (p.local_addr, p.reset, p.read_closed),
            _ => return Err(NET_ERR_RESET),
        };
        if peer_read_closed || peer_reset || local_reset {
            return Err(NET_ERR_RESET);
        }
        match self.disrupted(local_addr.ip(), peer_addr.ip()) {
            Some(SimPartition::Break) => return Err(NET_ERR_RESET),
            Some(SimPartition::Stall) => {
                self.push_send_waiter(id, token, caller_unit);
                return Ok((None, Vec::new()));
            }
            None => {}
        }
        let offered = prefix.len().saturating_add(tail.len());
        if offered == 0 {
            return Ok((Some((0, None)), Vec::new()));
        }
        let queue_cap = self.pipe_capacity(id, peer_id) as usize;
        if !local_black_holed && notsent_lowat > 0 && queued >= notsent_lowat {
            self.push_send_waiter(id, token, caller_unit);
            return Ok((None, Vec::new()));
        }
        let space = if local_black_holed {
            queue_cap
        } else {
            queue_cap.saturating_sub(queued)
        };
        let limit = (self.config.fragment_bytes as usize)
            .min(space)
            .min(offered);
        if limit == 0 {
            self.push_send_waiter(id, token, caller_unit);
            return Ok((None, Vec::new()));
        }
        let sent = if self.config.random_fragments && limit > 1 {
            1 + self.rng.choose(limit)
        } else {
            limit
        };
        if local_black_holed {
            if let Some(SimTcpEndpoint::Stream(sender)) = self.sockets.get_mut(&id) {
                sender.black_holed_bytes += sent as u64;
                sender.tx_byte_cursor = sender.tx_byte_cursor.wrapping_add(sent as u32);
                sender.bytes_sent = sender.bytes_sent.saturating_add(sent as u64);
            }
            return Ok((Some((sent, None)), Vec::new()));
        }

        let latency = self.config.latency_ns;
        if let Some(audit) = self.audit.get_mut(&id) {
            audit.sent(prefix, tail, sent);
            if latency == 0 {
                audit.landed(sent, now_world_ns);
            }
        }
        if let Some(SimTcpEndpoint::Stream(sender)) = self.sockets.get_mut(&id) {
            let from_prefix = sent.min(prefix.len());
            sender.outgoing.extend(&prefix[..from_prefix]);
            let from_tail = sent - from_prefix;
            if from_tail > 0 {
                sender.outgoing.extend(&tail[..from_tail]);
            }
            sender.tx_byte_cursor = sender.tx_byte_cursor.wrapping_add(sent as u32);
            sender.bytes_sent = sender.bytes_sent.saturating_add(sent as u64);
            if latency == 0 {
                sender.landed += sent;
                sender.bytes_acked = sender.bytes_acked.saturating_add(sent as u64);
                sender.landed_stamps.push_back((sent, now_world_ns));
            }
        }
        if latency == 0 {
            let wakes = self.notify_peer_readable(peer_id, local_addr.ip());
            Ok((Some((sent, None)), wakes))
        } else {
            let arrive_at_ns = now_world_ns.saturating_add(latency);
            let flight = SimFlight {
                arrive_at_ns,
                seq,
                sender: id,
                count: sent,
            };
            self.flights.insert((arrive_at_ns, seq), flight);
            Ok((Some((sent, Some(flight))), Vec::new()))
        }
    }

    /// Land a scheduled in-flight segment at `arrive_at_ns`, dynamically resolving
    /// the receiver's CURRENT Unit owner (even if the socket crossed Units while in flight!).
    pub fn land_flight(&mut self, arrive_at_ns: u64, seq: SimEventSeq) -> Vec<SimNetWake> {
        let Some(flight) = self.flights.remove(&(arrive_at_ns, seq)) else {
            return Vec::new();
        };
        let (peer_id, sender_ip) = match self.sockets.get_mut(&flight.sender) {
            Some(SimTcpEndpoint::Stream(s)) => {
                if let Some(audit) = self.audit.get_mut(&flight.sender) {
                    audit.landed(flight.count, arrive_at_ns);
                }
                let remaining_in_flight = s.outgoing.len().saturating_sub(s.landed);
                let landed_now = flight.count.min(remaining_in_flight);
                s.landed += landed_now;
                s.bytes_acked = s.bytes_acked.saturating_add(landed_now as u64);
                if landed_now > 0 {
                    s.landed_stamps.push_back((landed_now, arrive_at_ns));
                }
                (s.peer, s.local_addr.ip())
            }
            _ => return Vec::new(),
        };
        self.notify_peer_readable(peer_id, sender_ip)
    }
}

mod audit;
mod aux;
pub mod options;
pub mod shared;

pub use options::{SimDeadlineArm, SimDeadlineCancel, SimDeadlineKind, phc_ns};
pub use shared::SimTxStampEvent;

fn ip_covers(bound: IpAddr, target: IpAddr) -> bool {
    match (bound, target) {
        (IpAddr::V4(a), IpAddr::V4(b)) => a == Ipv4Addr::UNSPECIFIED || a == b,
        (IpAddr::V6(a), IpAddr::V6(b)) => a == Ipv6Addr::UNSPECIFIED || a == b,
        _ => false,
    }
}
