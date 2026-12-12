//! P3 (`NET-1a`) option enforcement, allowances, stall deadlines, RX/TX virtual
//! clock timestamps, PHC stream, and `TcpInfo` computation for `WorldSimNet`.
use super::*;
use crate::{
    allowances::{SimAllowances, SimOsProfile},
    clock::{EventDomain, WorldEventKey, WorldSimClock, apply_drift},
    profile::{DOMAIN_PHC, derive_stream},
};
use hirsel_core_net::tcp_options::{
    RxStamp, StampQuality, TcpEffectiveOptions, TcpInfo, TcpKeepalive, TcpOptionUpdate, TcpOptions,
    TcpState, TimestampDomain, validate_tcp_option_update, validate_tcp_options,
};
use hirsel_rt_kernel::sim_hooks::{SimClockId, SimSocketMeta};

/// Which deterministic `Partition::Stall` deadline expired on a `SimTcpStream`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimDeadlineKind {
    UserTimeout,
    Keepalive,
}

/// Request to schedule a `T_world` stall deadline event on `WorldSimClock`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimDeadlineArm {
    pub socket: SimSocketId,
    pub kind: SimDeadlineKind,
    pub at_world_ns: u64,
    pub generation: u64,
    pub seq: SimEventSeq,
    pub target_unit: Option<SimUnitId>,
}

/// Previously armed `T_world` stall deadline to cancel on `WorldSimClock`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimDeadlineCancel {
    pub at_world_ns: u64,
    pub key: WorldEventKey,
}

/// Deterministic virtual NIC PHC reading (`"hirsel.sim-phc.v1"`) for `ip` at `t_world_ns`.
///
/// Uses a large per-NIC base offset and seeded drift in `[-500, +500]` ppm so PHC
/// timestamps live in an independent hardware clock domain distinct from `WorldSimClock`.
pub fn phc_ns(root_seed: u64, ip: IpAddr, t_world_ns: u64) -> u64 {
    let ip_bytes: [u8; 17] = match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            [
                4, o[0], o[1], o[2], o[3], 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ]
        }
        IpAddr::V6(v6) => {
            let o = v6.octets();
            [
                6, o[0], o[1], o[2], o[3], o[4], o[5], o[6], o[7], o[8], o[9], o[10], o[11], o[12],
                o[13], o[14], o[15],
            ]
        }
    };
    let mut rng = derive_stream(DOMAIN_PHC, &[&root_seed.to_le_bytes(), &ip_bytes]);
    let base_offset = 1_000_000_000_000_000u64.saturating_add(rng.choose(1_000_000_000_000) as u64);
    let rate_ppm = (rng.choose(1_001) as i64) - 500;
    base_offset.saturating_add(apply_drift(t_world_ns, rate_ppm))
}

/// Validate `opts` and enforce `SimAllowances` + `SimOsProfile` before creating a socket.
///
/// Order matches P3 §1.4 & §2.4:
/// 1. Scalar/mask validation -> `Other(22)` (`EINVAL`).
/// 2. `busy_poll_us` & `hw_timestamps` allowances -> `Exhausted`.
/// 3. `SimOsProfile::Darwin` platform refusals -> `Other(OPTION_UNSUPPORTED)`.
/// 4. `tcp_kernel_bytes` allowance reservation -> `Exhausted`.
pub fn check_tcp_open_allowances(
    allowances: &mut SimAllowances,
    opts: &TcpOptions,
) -> Result<u64, IoError> {
    if !validate_tcp_options(opts) {
        return Err(NET_ERR_EINVAL);
    }
    if opts.busy_poll_us > 0 && opts.busy_poll_us > allowances.busy_poll_us {
        return Err(NET_ERR_EXHAUSTED);
    }
    if opts
        .stamps
        .is_some_and(|st| matches!(st.domain, TimestampDomain::Hardware))
        && !allowances.hw_timestamps
    {
        return Err(NET_ERR_EXHAUSTED);
    }
    if matches!(allowances.os_profile, SimOsProfile::Darwin)
        && (opts.quick_ack
            || opts.user_timeout_ms > 0
            || opts.busy_poll_us > 0
            || opts.stamps.is_some())
    {
        return Err(NET_ERR_OPTION_UNSUPPORTED);
    }
    if allowances.tcp_kernel_bytes == 0 {
        return Err(NET_ERR_EXHAUSTED);
    }
    let charge = u64::from(opts.recv_bytes).saturating_add(u64::from(opts.send_bytes));
    if !allowances.reserve_tcp(charge) {
        return Err(NET_ERR_EXHAUSTED);
    }
    Ok(charge)
}

/// Reserve TCP kernel allowance for an accepted child socket inheriting `opts`.
pub fn reserve_accept_charge(
    allowances: &mut SimAllowances,
    opts: &TcpOptions,
) -> Result<u64, IoError> {
    if allowances.tcp_kernel_bytes == 0 {
        return Err(NET_ERR_EXHAUSTED);
    }
    let charge = u64::from(opts.recv_bytes).saturating_add(u64::from(opts.send_bytes));
    if !allowances.reserve_tcp(charge) {
        return Err(NET_ERR_EXHAUSTED);
    }
    Ok(charge)
}

pub(super) fn keepalive_deadline_ns(k: TcpKeepalive) -> u64 {
    let total_s = u64::from(k.idle_s)
        .saturating_add(u64::from(k.interval_s).saturating_mul(u64::from(k.count)));
    total_s.saturating_mul(1_000_000_000)
}

pub(super) fn user_timeout_deadline_ns(ms: u32) -> u64 {
    u64::from(ms).saturating_mul(1_000_000)
}

impl SimTcpStream {
    /// Whether this stream's send buffer currently satisfies writable readiness
    /// (`outgoing.len() < pipe_cap` and, when `notsent_lowat > 0`, `outgoing.len() < notsent_lowat`).
    pub(crate) fn is_writable(&self, pipe_cap: u64) -> bool {
        if self.write_closed || self.reset {
            return false;
        }
        let unsent = self.outgoing.len() as u64;
        if unsent >= pipe_cap {
            return false;
        }
        if self.options.notsent_lowat > 0 && unsent >= u64::from(self.options.notsent_lowat) {
            return false;
        }
        true
    }
}

impl WorldSimNet {
    /// Effective simulated pipe capacity (bytes) from sender `sender_id` to `peer_id`.
    pub(crate) fn pipe_capacity(&self, sender_id: SimSocketId, peer_id: SimSocketId) -> u64 {
        let send_req = match self.sockets.get(&sender_id) {
            Some(SimTcpEndpoint::Stream(s)) => u64::from(s.options.send_bytes),
            _ => 0,
        };
        let recv_req = match self.sockets.get(&peer_id) {
            Some(SimTcpEndpoint::Stream(p)) => u64::from(p.options.recv_bytes),
            _ => 0,
        };
        match (send_req, recv_req) {
            (0, 0) => self.config.queue_bytes,
            (s, 0) => s,
            (0, r) => r,
            (s, r) => s.min(r),
        }
    }

    /// Snapshot P3 socket metadata for `CrossedSocket::SimWorld`.
    pub fn socket_meta(&self, id: SimSocketId) -> Option<SimSocketMeta> {
        match self.sockets.get(&id)? {
            SimTcpEndpoint::Listener(l) => Some(SimSocketMeta {
                options: l.options,
                kernel_charge: l.kernel_charge,
                tx_byte_cursor: 0,
                stamp_clock: l.stamp_clock,
            }),
            SimTcpEndpoint::Stream(s) => Some(SimSocketMeta {
                options: s.options,
                kernel_charge: s.kernel_charge,
                tx_byte_cursor: s.tx_byte_cursor,
                stamp_clock: s.stamp_clock,
            }),
        }
    }

    /// Bind a simulated TCP listener with explicit `TcpOptions`, `stamp_clock`, and `SimAllowances`.
    #[allow(clippy::too_many_arguments)]
    pub fn listen_with(
        &mut self,
        id: SimSocketId,
        owner: SimNetOwner,
        wanted: SocketAddr,
        backlog: u16,
        opts: TcpOptions,
        stamp_clock: Option<SimClockId>,
        allowances: Option<&mut SimAllowances>,
    ) -> Result<SocketAddr, IoError> {
        let mut allowances = allowances;
        let charge = match allowances.as_deref_mut() {
            Some(a) => check_tcp_open_allowances(a, &opts)?,
            None => {
                if !validate_tcp_options(&opts) {
                    return Err(NET_ERR_EINVAL);
                }
                0
            }
        };
        let in_use = || {
            if let Some(a) = allowances {
                a.release_tcp(charge);
            }
            NET_ERR_IN_USE
        };
        let actual = if wanted.port() == 0 {
            let Some(port) = self.alloc_ephemeral_port(wanted.ip()) else {
                return Err(in_use());
            };
            SocketAddr::new(wanted.ip(), port)
        } else {
            if self.find_listener(wanted).is_some() {
                return Err(in_use());
            }
            wanted
        };
        let limit = usize::from(backlog).max(1);
        self.sockets.insert(
            id,
            SimTcpEndpoint::Listener(SimTcpListener {
                id,
                owner,
                addr: actual,
                backlog: limit,
                queued: VecDeque::with_capacity(limit),
                accept_waiters: Vec::new(),
                local_key: None,
                pending_edge: Ready::EMPTY,
                options: opts,
                stamp_clock,
                kernel_charge: charge,
            }),
        );
        Ok(actual)
    }

    /// Connect to a simulated TCP listener with explicit `TcpOptions`, `stamp_clock`, and `SimAllowances`.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_with(
        &mut self,
        client_id: SimSocketId,
        server_id: SimSocketId,
        client_owner: SimNetOwner,
        remote_addr: SocketAddr,
        public: bool,
        opts: TcpOptions,
        stamp_clock: Option<SimClockId>,
        allowances: Option<&mut SimAllowances>,
    ) -> Result<(SocketAddr, Vec<SimNetWake>), IoError> {
        let mut allowances = allowances;
        let charge = match allowances.as_deref_mut() {
            Some(a) => check_tcp_open_allowances(a, &opts)?,
            None => {
                if !validate_tcp_options(&opts) {
                    return Err(NET_ERR_EINVAL);
                }
                0
            }
        };
        let fail = |err: IoError, a: Option<&mut SimAllowances>| {
            if let Some(a) = a {
                a.release_tcp(charge);
            }
            Err(err)
        };
        if public && self.local_addrs.contains(&remote_addr.ip()) {
            return fail(
                IoError {
                    tag: 1,
                    code: hirsel_core_net::OWN_ADDRESS,
                },
                allowances,
            );
        }
        let local_ip = self.source_ip.unwrap_or_else(|| remote_addr.ip());
        if self.split(local_ip, remote_addr.ip()).is_some() {
            return fail(NET_ERR_RESET, allowances);
        }
        let Some(listener_id) = self.find_listener(remote_addr) else {
            return fail(NET_ERR_REFUSED, allowances);
        };
        let (has_room, listener_opts, listener_clock) = match self.sockets.get(&listener_id) {
            Some(SimTcpEndpoint::Listener(l)) => {
                (l.queued.len() < l.backlog, l.options, l.stamp_clock)
            }
            _ => (false, TcpOptions::defaults(), None),
        };
        if !has_room {
            return fail(NET_ERR_REFUSED, allowances);
        }
        let local_port = 1024u16.wrapping_add(self.ephemeral_cursor);
        self.ephemeral_cursor = ((u32::from(self.ephemeral_cursor) + 1) % 64_512) as u16;
        let local_addr = SocketAddr::new(local_ip, local_port);

        let client_ep = SimTcpStream::new(
            client_id,
            server_id,
            client_owner,
            local_addr,
            remote_addr,
            opts,
            stamp_clock,
            charge,
        );
        // Server socket inherits listener's TcpOptions & stamp_clock; its kernel charge
        // is reserved on `accept_with` so unaccepted backlog entries never leak allowances.
        let server_ep = SimTcpStream::new(
            server_id,
            client_id,
            SimNetOwner::Detached,
            remote_addr,
            local_addr,
            listener_opts,
            listener_clock,
            0,
        );
        self.sockets
            .insert(client_id, SimTcpEndpoint::Stream(client_ep));
        self.sockets
            .insert(server_id, SimTcpEndpoint::Stream(server_ep));

        let mut wakes = Vec::new();
        if let Some(SimTcpEndpoint::Listener(l)) = self.sockets.get_mut(&listener_id) {
            l.queued.push_back(server_id);
            match l.owner {
                SimNetOwner::Escrowed(_) | SimNetOwner::InTransit => {
                    l.pending_edge = l.pending_edge.union(Ready::READABLE);
                }
                SimNetOwner::Unit(u) => {
                    for waiter in l.accept_waiters.drain(..) {
                        wakes.push(SimNetWake {
                            unit: waiter.unit.or(Some(u)),
                            token: waiter.token,
                            shared_tag: None,
                            edge: Ready::READABLE,
                        });
                    }
                }
                SimNetOwner::Detached => {}
            }
        }
        Ok((remote_addr, wakes))
    }

    /// Accept the next queued peer from `listener_id`, enforcing `SimAllowances` for the child.
    pub fn accept_with(
        &mut self,
        listener_id: SimSocketId,
        caller_owner: SimNetOwner,
        token: u64,
        caller_unit: Option<SimUnitId>,
        allowances: Option<&mut SimAllowances>,
    ) -> Result<Option<(SimSocketId, SocketAddr)>, IoError> {
        let (server_id, listener_opts) = {
            let Some(SimTcpEndpoint::Listener(l)) = self.sockets.get_mut(&listener_id) else {
                return Err(NET_ERR_RESET);
            };
            if matches!(l.owner, SimNetOwner::Escrowed(_)) {
                return Err(NET_ERR_DENIED);
            }
            let Some(server_id) = l.queued.pop_front() else {
                if token != 0 && !l.accept_waiters.iter().any(|w| w.token == token) {
                    l.accept_waiters.push(SimNetWaiter {
                        token,
                        unit: caller_unit,
                    });
                }
                return Ok(None);
            };
            (server_id, l.options)
        };
        let charge = match allowances {
            Some(a) => match reserve_accept_charge(a, &listener_opts) {
                Ok(c) => c,
                Err(err) => {
                    // Unfunded accept closes the accepted child while leaving the listener intact.
                    let _ = self.release(server_id, 0);
                    return Err(err);
                }
            },
            None => 0,
        };
        let peer_addr = match self.sockets.get_mut(&server_id) {
            Some(SimTcpEndpoint::Stream(s)) => {
                s.owner = caller_owner;
                s.kernel_charge = charge;
                s.peer_addr
            }
            _ => return Err(NET_ERR_RESET),
        };
        Ok(Some((server_id, peer_addr)))
    }

    /// Read effective TCP options for `id` with Linux 2x / Darwin 1x buffer readback.
    pub fn tcp_options(
        &self,
        id: SimSocketId,
        allowances: &SimAllowances,
    ) -> Result<TcpEffectiveOptions, IoError> {
        let opts = match self.sockets.get(&id) {
            Some(SimTcpEndpoint::Listener(l)) => l.options,
            Some(SimTcpEndpoint::Stream(s)) => s.options,
            None => return Err(NET_ERR_RESET),
        };
        let default_buf = self.config.queue_bytes.min(u64::from(u32::MAX)) as u32;
        let is_linux = matches!(allowances.os_profile, SimOsProfile::Linux);
        let scale = |req: u32| {
            if req == 0 {
                default_buf
            } else if is_linux {
                req.saturating_mul(2)
            } else {
                req
            }
        };
        Ok(TcpEffectiveOptions {
            nodelay: opts.nodelay,
            quick_ack_supported: is_linux,
            keepalive: opts.keepalive,
            user_timeout_ms: opts.user_timeout_ms,
            notsent_lowat: opts.notsent_lowat,
            recv_bytes_requested: opts.recv_bytes,
            recv_bytes_actual: scale(opts.recv_bytes),
            send_bytes_requested: opts.send_bytes,
            send_bytes_actual: scale(opts.send_bytes),
            busy_poll_us: opts.busy_poll_us,
            stamps: opts.stamps,
        })
    }

    /// Apply a live single-field `TcpOptionUpdate` on a simulated TCP stream.
    #[allow(clippy::type_complexity)]
    pub fn tcp_set_option(
        &mut self,
        id: SimSocketId,
        update: TcpOptionUpdate,
        allowances: &SimAllowances,
        now_world_ns: u64,
        alloc_seq: &mut dyn FnMut() -> SimEventSeq,
    ) -> Result<(Vec<SimNetWake>, Vec<SimDeadlineArm>, Vec<SimDeadlineCancel>), IoError> {
        if !validate_tcp_option_update(update) {
            return Err(NET_ERR_EINVAL);
        }
        if matches!(allowances.os_profile, SimOsProfile::Darwin)
            && matches!(
                update,
                TcpOptionUpdate::QuickAck | TcpOptionUpdate::UserTimeoutMs(1..)
            )
        {
            return Err(NET_ERR_OPTION_UNSUPPORTED);
        }
        let peer_id = match self.sockets.get_mut(&id) {
            Some(SimTcpEndpoint::Stream(s)) => {
                if s.reset {
                    return Err(NET_ERR_RESET);
                }
                match update {
                    TcpOptionUpdate::Nodelay(v) => s.options.nodelay = v,
                    TcpOptionUpdate::QuickAck => s.options.quick_ack = true,
                    TcpOptionUpdate::Keepalive(k) => s.options.keepalive = k,
                    TcpOptionUpdate::UserTimeoutMs(ms) => s.options.user_timeout_ms = ms,
                    TcpOptionUpdate::NotsentLowat(bytes) => s.options.notsent_lowat = bytes,
                }
                s.peer
            }
            Some(SimTcpEndpoint::Listener(_)) => return Err(NET_ERR_OPTION_UNSUPPORTED),
            None => return Err(NET_ERR_RESET),
        };
        let mut wakes = Vec::new();
        if matches!(update, TcpOptionUpdate::NotsentLowat(_)) {
            let cap = self.pipe_capacity(id, peer_id);
            let now_writable = match self.sockets.get(&id) {
                Some(SimTcpEndpoint::Stream(s)) => s.is_writable(cap),
                _ => false,
            };
            if now_writable {
                wakes.extend(self.wake_stream_writers(id));
                self.notify_shared_writable(id);
            }
        }
        let (arms, cancels) = self.sync_socket_stall_deadlines(id, now_world_ns, alloc_seq);
        Ok((wakes, arms, cancels))
    }

    /// Re-arm `TCP_QUICKACK` on a simulated TCP read half.
    pub fn tcp_quick_ack(
        &mut self,
        id: SimSocketId,
        allowances: &SimAllowances,
    ) -> Result<(), IoError> {
        if matches!(allowances.os_profile, SimOsProfile::Darwin) {
            return Err(NET_ERR_OPTION_UNSUPPORTED);
        }
        match self.sockets.get_mut(&id) {
            Some(SimTcpEndpoint::Stream(s)) if !s.reset => {
                s.options.quick_ack = true;
                Ok(())
            }
            Some(SimTcpEndpoint::Listener(_)) => Err(NET_ERR_OPTION_UNSUPPORTED),
            _ => Err(NET_ERR_RESET),
        }
    }

    /// Compute deterministic `TcpInfo` from endpoint counters, link config, and `SimOsProfile`.
    pub fn tcp_info(
        &self,
        id: SimSocketId,
        allowances: &SimAllowances,
    ) -> Result<TcpInfo, IoError> {
        let is_linux = matches!(allowances.os_profile, SimOsProfile::Linux);
        let rtt_us =
            (2u64.saturating_mul(self.config.latency_ns) / 1_000).min(u64::from(u32::MAX)) as u32;
        let snd_mss = self.config.fragment_bytes.clamp(1, u64::from(u32::MAX)) as u32;
        match self.sockets.get(&id) {
            Some(SimTcpEndpoint::Listener(_)) => {
                let cwnd = self.config.queue_bytes.min(u64::from(u32::MAX)) as u32;
                Ok(TcpInfo {
                    state: TcpState::Listen,
                    rtt_us,
                    rttvar_us: 0,
                    min_rtt_us: is_linux.then_some(rtt_us),
                    snd_mss,
                    snd_cwnd_bytes: cwnd,
                    snd_ssthresh_bytes: u32::MAX,
                    retransmits: 0,
                    reordering: is_linux.then_some(0),
                    lost_packets: is_linux.then_some(0),
                    unacked_packets: is_linux.then_some(0),
                    bytes_acked: is_linux.then_some(0),
                    bytes_sent: Some(0),
                    bytes_received: Some(0),
                    pacing_rate_bps: None,
                    delivery_rate_bps: None,
                    delivery_rate_app_limited: is_linux.then_some(false),
                })
            }
            Some(SimTcpEndpoint::Stream(s)) => {
                let peer_write_closed = match self.sockets.get(&s.peer) {
                    Some(SimTcpEndpoint::Stream(p)) => p.write_closed,
                    _ => true,
                };
                let state = if s.reset {
                    TcpState::Close
                } else if s.write_closed && peer_write_closed {
                    TcpState::TimeWait
                } else if s.write_closed {
                    TcpState::FinWait1
                } else if peer_write_closed {
                    TcpState::CloseWait
                } else {
                    TcpState::Established
                };
                let cwnd = self.pipe_capacity(id, s.peer).min(u64::from(u32::MAX)) as u32;
                let unacked_bytes = s.bytes_sent.saturating_sub(s.bytes_acked);
                let unacked_pkts = unacked_bytes
                    .div_ceil(u64::from(snd_mss.max(1)))
                    .min(u64::from(u32::MAX)) as u32;
                Ok(TcpInfo {
                    state,
                    rtt_us,
                    rttvar_us: 0,
                    min_rtt_us: is_linux.then_some(rtt_us),
                    snd_mss,
                    snd_cwnd_bytes: cwnd,
                    snd_ssthresh_bytes: u32::MAX,
                    retransmits: s.retransmits,
                    reordering: is_linux.then_some(0),
                    lost_packets: is_linux.then_some(0),
                    unacked_packets: is_linux.then_some(unacked_pkts),
                    bytes_acked: is_linux.then_some(s.bytes_acked),
                    bytes_sent: Some(s.bytes_sent),
                    bytes_received: Some(s.bytes_received),
                    pacing_rate_bps: None,
                    delivery_rate_bps: None,
                    delivery_rate_app_limited: is_linux.then_some(false),
                })
            }
            None => Err(NET_ERR_RESET),
        }
    }

    /// Compute the RX stamp for bytes received on `id` whose newest segment landed at `land_world_ns`.
    pub(crate) fn make_rx_stamp(
        &self,
        id: SimSocketId,
        land_world_ns: u64,
        clock: &WorldSimClock,
        allowances: &SimAllowances,
    ) -> Option<RxStamp> {
        let SimTcpEndpoint::Stream(s) = self.sockets.get(&id)? else {
            return None;
        };
        let stamps = s.options.stamps?;
        if !stamps.mask.rx {
            return None;
        }
        match stamps.domain {
            TimestampDomain::Software => {
                let cid = s.stamp_clock.unwrap_or(SimClockId(0));
                Some(RxStamp {
                    domain: TimestampDomain::Software,
                    quality: StampQuality::Coalesced,
                    ns: clock.read_stamp_ns(cid, land_world_ns),
                })
            }
            TimestampDomain::Hardware => {
                if !allowances.hw_nic_stamping {
                    Some(RxStamp {
                        domain: TimestampDomain::Hardware,
                        quality: StampQuality::Unavailable,
                        ns: 0,
                    })
                } else {
                    Some(RxStamp {
                        domain: TimestampDomain::Hardware,
                        quality: StampQuality::Coalesced,
                        ns: phc_ns(self.root_seed, s.local_addr.ip(), land_world_ns),
                    })
                }
            }
        }
    }

    /// Receive up to `buf.len()` landed bytes from `id` along with its `Option<RxStamp>`.
    /// Refuses with `Other(22)` (`EINVAL`) before issue if `stamps.mask.rx` is not enabled.
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    pub fn recv_stamped(
        &mut self,
        id: SimSocketId,
        buf: &mut [u8],
        token: u64,
        caller_unit: Option<SimUnitId>,
        clock: &WorldSimClock,
        allowances: &SimAllowances,
    ) -> Result<(Option<(usize, Option<RxStamp>)>, Vec<SimNetWake>), IoError> {
        let has_rx = match self.sockets.get(&id) {
            Some(SimTcpEndpoint::Stream(s)) => s.options.stamps.is_some_and(|st| st.mask.rx),
            Some(SimTcpEndpoint::Listener(_)) => return Err(NET_ERR_EINVAL),
            None => return Err(NET_ERR_RESET),
        };
        if !has_rx {
            return Err(NET_ERR_EINVAL);
        }
        let (got, wakes) = self.recv_inner(id, buf, token, caller_unit)?;
        let Some((count, land_world_ns)) = got else {
            return Ok((None, wakes));
        };
        let stamp = if count == 0 {
            None
        } else {
            self.make_rx_stamp(id, land_world_ns, clock, allowances)
        };
        Ok((Some((count, stamp)), wakes))
    }

    /// Sync `user_timeout_ms` and `keepalive` stall deadlines for one socket `id`.
    pub fn sync_socket_stall_deadlines(
        &mut self,
        id: SimSocketId,
        now_world_ns: u64,
        alloc_seq: &mut dyn FnMut() -> SimEventSeq,
    ) -> (Vec<SimDeadlineArm>, Vec<SimDeadlineCancel>) {
        let mut arms = Vec::new();
        let mut cancels = Vec::new();
        let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get(&id) else {
            return (arms, cancels);
        };
        if s.reset || (s.read_closed && s.write_closed) {
            cancels.extend(self.cancel_socket_deadlines(id));
            return (arms, cancels);
        }
        let local_ip = s.local_addr.ip();
        let peer_ip = s.peer_addr.ip();
        let out_stalled = self.disrupted(local_ip, peer_ip) == Some(SimPartition::Stall);
        let any_stalled = self.split(local_ip, peer_ip) == Some(SimPartition::Stall);
        let target_unit = match s.owner {
            SimNetOwner::Unit(u) => Some(u),
            _ => None,
        };
        let want_user_timeout = out_stalled
            && s.options.user_timeout_ms > 0
            && (!s.outgoing.is_empty() || !s.send_waiters.is_empty() || s.shared_write.is_some());
        let want_keepalive = any_stalled && s.options.keepalive.is_some();

        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id) {
            // Reconcile user_timeout_ms deadline.
            if want_user_timeout {
                if s.stall_timeout.is_none() {
                    s.stall_gen = s.stall_gen.wrapping_add(1);
                    let generation = s.stall_gen;
                    let seq = alloc_seq();
                    let at_world_ns = now_world_ns
                        .saturating_add(user_timeout_deadline_ns(s.options.user_timeout_ms));
                    let key = WorldEventKey {
                        domain: EventDomain::WorldNet,
                        object: id.0,
                        seq,
                    };
                    s.stall_timeout = Some((at_world_ns, key, generation));
                    arms.push(SimDeadlineArm {
                        socket: id,
                        kind: SimDeadlineKind::UserTimeout,
                        at_world_ns,
                        generation,
                        seq,
                        target_unit,
                    });
                }
            } else if let Some((at, key, _)) = s.stall_timeout.take() {
                cancels.push(SimDeadlineCancel {
                    at_world_ns: at,
                    key,
                });
            }

            // Reconcile keepalive deadline.
            if want_keepalive {
                if let Some(k) = s.options.keepalive
                    && s.keepalive_timeout.is_none()
                {
                    s.stall_gen = s.stall_gen.wrapping_add(1);
                    let generation = s.stall_gen;
                    let seq = alloc_seq();
                    let at_world_ns = now_world_ns.saturating_add(keepalive_deadline_ns(k));
                    let key = WorldEventKey {
                        domain: EventDomain::WorldNet,
                        object: id.0,
                        seq,
                    };
                    s.keepalive_timeout = Some((at_world_ns, key, generation));
                    arms.push(SimDeadlineArm {
                        socket: id,
                        kind: SimDeadlineKind::Keepalive,
                        at_world_ns,
                        generation,
                        seq,
                        target_unit,
                    });
                }
            } else if let Some((at, key, _)) = s.keepalive_timeout.take() {
                cancels.push(SimDeadlineCancel {
                    at_world_ns: at,
                    key,
                });
            }
        }
        (arms, cancels)
    }

    /// Arm/cancel stall deadlines across all live sockets (called after `cut` / `restore` / `restore_all`).
    pub fn sync_all_stall_deadlines(
        &mut self,
        now_world_ns: u64,
        alloc_seq: &mut dyn FnMut() -> SimEventSeq,
    ) -> (Vec<SimDeadlineArm>, Vec<SimDeadlineCancel>) {
        let ids: Vec<SimSocketId> = self.sockets.keys().copied().collect();
        let mut arms = Vec::new();
        let mut cancels = Vec::new();
        for id in ids {
            let (a, c) = self.sync_socket_stall_deadlines(id, now_world_ns, alloc_seq);
            arms.extend(a);
            cancels.extend(c);
        }
        (arms, cancels)
    }

    /// Cancel any armed stall deadlines on `id`.
    pub fn cancel_socket_deadlines(&mut self, id: SimSocketId) -> Vec<SimDeadlineCancel> {
        let mut cancels = Vec::new();
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id) {
            if let Some((at, key, _)) = s.stall_timeout.take() {
                cancels.push(SimDeadlineCancel {
                    at_world_ns: at,
                    key,
                });
            }
            if let Some((at, key, _)) = s.keepalive_timeout.take() {
                cancels.push(SimDeadlineCancel {
                    at_world_ns: at,
                    key,
                });
            }
        }
        cancels
    }

    /// Fire a `user_timeout_ms` or `keepalive` stall deadline at exact `T_world`,
    /// transitioning the endpoint to `Reset` and waking all parked waiters & `SharedReceive` sets.
    pub fn fire_stall_deadline(
        &mut self,
        id: SimSocketId,
        kind: SimDeadlineKind,
        generation: u64,
    ) -> Vec<SimNetWake> {
        let mut wakes = Vec::new();
        let (matched, retr_inc) = match self.sockets.get_mut(&id) {
            Some(SimTcpEndpoint::Stream(s)) if !s.reset => {
                let slot = match kind {
                    SimDeadlineKind::UserTimeout => &mut s.stall_timeout,
                    SimDeadlineKind::Keepalive => &mut s.keepalive_timeout,
                };
                if slot.is_some_and(|(_, _, g)| g == generation) {
                    *slot = None;
                    let inc = match kind {
                        SimDeadlineKind::UserTimeout => 1,
                        SimDeadlineKind::Keepalive => {
                            s.options.keepalive.map_or(1, |k| u64::from(k.count))
                        }
                    };
                    (true, inc)
                } else {
                    (false, 0)
                }
            }
            _ => (false, 0),
        };
        if !matched {
            return wakes;
        }
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&id) {
            s.reset = true;
            s.retransmits = s.retransmits.saturating_add(retr_inc);
            s.stall_timeout = None;
            s.keepalive_timeout = None;
            match s.owner {
                SimNetOwner::Escrowed(_) | SimNetOwner::InTransit | SimNetOwner::Detached => {
                    s.pending_edge = s.pending_edge.union(Ready::READABLE).union(Ready::WRITABLE);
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
        self.notify_shared_readable(id);
        self.notify_shared_writable(id);
        wakes
    }
}
