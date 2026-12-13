//! World-level simulated UDP provider (`WorldSimUdp`).

use crate::profile::{DOMAIN_UDP, derive_stream};
use hirsel_core_net::SplitMix64;
use hirsel_rt_kernel::{
    provider::IoError,
    sim_hooks::{SimEventSeq, SimObjectId, SimUnitId},
};
use std::{
    collections::{BTreeMap, VecDeque},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

const PPM: u64 = 1_000_000;
const UDP_ERR_IN_USE: IoError = IoError { tag: 4, code: 0 };
const UDP_ERR_RESET: IoError = IoError { tag: 5, code: 0 };

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SimUdpLoss {
    pub good_to_bad: u64,
    pub bad_to_good: u64,
    pub good_loss: u64,
    pub bad_loss: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimUdpConfig {
    pub loss: SimUdpLoss,
    pub delay_ns: u64,
    pub jitter_ns: u64,
    pub reorder: u64,
    pub reorder_ns: u64,
    pub duplicate: u64,
    pub rebind: u64,
    pub source_v4: Ipv4Addr,
    pub source_v6: Ipv6Addr,
}

impl Default for SimUdpConfig {
    fn default() -> Self {
        Self {
            loss: SimUdpLoss::default(),
            delay_ns: 0,
            jitter_ns: 0,
            reorder: 0,
            reorder_ns: 0,
            duplicate: 0,
            rebind: 0,
            source_v4: Ipv4Addr::LOCALHOST,
            source_v6: Ipv6Addr::LOCALHOST,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SimUdpImpairment {
    pub loss: u64,
    pub delay_ns: u64,
    pub jitter_ns: u64,
    pub reorder: u64,
    pub reorder_ns: u64,
    pub duplicate: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimUdpLink {
    Cut,
    Impaired(SimUdpImpairment),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SimUdpSteer {
    #[default]
    Hash,
    Quic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimUdpCapture {
    Ordinary,
    Gro { stride: usize, captured: usize },
    UnknownBoundaries,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimUdpCaptureRecord {
    pub at_world_ns: u64,
    pub source: SocketAddr,
    pub destination: SocketAddr,
    pub payload: Vec<u8>,
    pub ecn: u8,
    pub capture: SimUdpCapture,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SimUdpLinkStats {
    pub lost: u64,
    pub reordered: u64,
    pub duplicated: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimUdpOwner {
    Unit(SimUnitId),
    InTransit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimUdpDatagram {
    pub peer: SocketAddr,
    pub to: SocketAddr,
    pub ecn: u8,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimUdpFlight {
    pub arrive_at_ns: u64,
    pub seq: SimEventSeq,
    pub target_binding: Option<SimObjectId>,
    pub serial: u64,
    pub is_duplicate: bool,
    pub item: SimUdpFlightItem,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimUdpFlightItem {
    Datagram(SimUdpDatagram),
    Captured(SimUdpCaptureRecord),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimUdpWake {
    pub unit: Option<SimUnitId>,
    pub token: u64,
    pub endpoint: SimObjectId,
}

#[derive(Clone, Debug)]
pub struct SimUdpBinding {
    pub id: SimObjectId,
    pub local: SocketAddr,
    pub outside: Option<SocketAddr>,
    pub opened: bool,
    pub members: Vec<SimObjectId>,
    pub live_members: usize,
    pub steer: SimUdpSteer,
    pub payload_room: usize,
}

#[derive(Clone, Debug)]
pub struct SimUdpEndpoint {
    pub id: SimObjectId,
    pub binding: SimObjectId,
    pub owner: SimUdpOwner,
    pub slots: usize,
    pub payload_room: usize,
    pub queue: VecDeque<SimUdpDatagram>,
    pub recv_waiters: Vec<(u64, Option<SimUnitId>)>,
    pub pending_readable: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct LinkChain {
    bad: bool,
    jitter: u64,
}

pub fn steer_member(steer: SimUdpSteer, members: u16, peer: SocketAddr, data: &[u8]) -> u16 {
    if members <= 1 {
        return 0;
    }
    let count = u64::from(members);
    if steer == SimUdpSteer::Quic {
        if data.is_empty() {
            return (peer_hash(peer) % count) as u16;
        }
        if (data[0] & 0x80) != 0 {
            if data.len() >= 6 {
                let d = usize::from(data[5]);
                if d > 0 && data.len() >= 6 + d {
                    if d >= 3 {
                        let member = u16::from_be_bytes([data[7], data[8]]);
                        if member < members {
                            return member;
                        }
                    }
                    return (fnv1a(&data[6..6 + d]) % count) as u16;
                }
            }
        } else if data.len() >= 4 {
            let member = u16::from_be_bytes([data[2], data[3]]);
            if member < members {
                return member;
            }
        }
    }
    (peer_hash(peer) % count) as u16
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn peer_hash(peer: SocketAddr) -> u64 {
    let mut key = [0u8; 19];
    let len = match peer.ip() {
        IpAddr::V4(ip) => {
            key[0] = 4;
            key[1..5].copy_from_slice(&ip.octets());
            key[5..7].copy_from_slice(&peer.port().to_be_bytes());
            7
        }
        IpAddr::V6(ip) => {
            key[0] = 6;
            key[1..17].copy_from_slice(&ip.octets());
            key[17..19].copy_from_slice(&peer.port().to_be_bytes());
            19
        }
    };
    fnv1a(&key[..len])
}

pub struct WorldSimUdp {
    config: SimUdpConfig,
    rng: SplitMix64,
    ephemeral_cursor: u16,
    serial: u64,
    bindings: BTreeMap<SimObjectId, SimUdpBinding>,
    endpoints: BTreeMap<SimObjectId, SimUdpEndpoint>,
    links: BTreeMap<(SimObjectId, SocketAddr), LinkChain>,
    rules: BTreeMap<(IpAddr, IpAddr), SimUdpLink>,
    flights: BTreeMap<(u64, SimEventSeq), SimUdpFlight>,
    stats: BTreeMap<(IpAddr, IpAddr), SimUdpLinkStats>,
    newest_serial: BTreeMap<(IpAddr, IpAddr), u64>,
}

impl WorldSimUdp {
    pub fn new(root_seed: u64) -> Self {
        Self {
            config: SimUdpConfig::default(),
            rng: derive_stream(DOMAIN_UDP, &[&root_seed.to_le_bytes()]),
            ephemeral_cursor: 0,
            serial: 0,
            bindings: BTreeMap::new(),
            endpoints: BTreeMap::new(),
            links: BTreeMap::new(),
            rules: BTreeMap::new(),
            flights: BTreeMap::new(),
            stats: BTreeMap::new(),
            newest_serial: BTreeMap::new(),
        }
    }

    pub fn config(&self) -> SimUdpConfig {
        self.config
    }

    pub fn set_config(&mut self, config: SimUdpConfig) {
        self.config = config;
    }

    pub fn set_link(&mut self, from: IpAddr, to: IpAddr, link: SimUdpLink) {
        self.rules.insert((from, to), link);
    }

    pub fn restore_link(&mut self, from: IpAddr, to: IpAddr) {
        self.rules.remove(&(from, to));
    }

    pub fn stats_for(&self, from: IpAddr, to: IpAddr) -> SimUdpLinkStats {
        self.stats.get(&(from, to)).copied().unwrap_or_default()
    }

    pub fn endpoint(&self, id: SimObjectId) -> Option<&SimUdpEndpoint> {
        self.endpoints.get(&id)
    }

    pub fn endpoints(&self) -> &BTreeMap<SimObjectId, SimUdpEndpoint> {
        &self.endpoints
    }

    pub fn flights(&self) -> &BTreeMap<(u64, SimEventSeq), SimUdpFlight> {
        &self.flights
    }

    fn chance(&mut self, probability_ppm: u64) -> bool {
        probability_ppm >= PPM
            || (probability_ppm != 0 && (self.rng.choose(PPM as usize) as u64) < probability_ppm)
    }

    fn drop_one(&mut self, loss: SimUdpLoss, bad: &mut bool) -> bool {
        let prob = if *bad { loss.bad_loss } else { loss.good_loss };
        let dropped = self.chance(prob);
        if *bad {
            *bad = !self.chance(loss.bad_to_good);
        } else {
            *bad = self.chance(loss.good_to_bad);
        }
        dropped
    }

    fn conflicts(&self, addr: SocketAddr) -> bool {
        for binding in self.bindings.values() {
            if binding.local.port() == addr.port()
                && (ip_covers(binding.local.ip(), addr.ip())
                    || ip_covers(addr.ip(), binding.local.ip()))
            {
                return true;
            }
            if let Some(outside) = binding.outside
                && outside.port() == addr.port()
                && (ip_covers(outside.ip(), addr.ip()) || ip_covers(addr.ip(), outside.ip()))
            {
                return true;
            }
        }
        false
    }

    fn alloc_ephemeral(&mut self, ip: IpAddr) -> Option<SocketAddr> {
        let origin = self.ephemeral_cursor;
        let mut cursor = origin;
        loop {
            let port = 1024u16.wrapping_add(cursor);
            cursor = ((u32::from(cursor) + 1) % 64_512) as u16;
            let addr = SocketAddr::new(ip, port);
            if !self.conflicts(addr) {
                self.ephemeral_cursor = cursor;
                return Some(addr);
            }
            if cursor == origin {
                return None;
            }
        }
    }

    fn target_binding(&self, to: SocketAddr) -> Option<SimObjectId> {
        for (&id, binding) in &self.bindings {
            let addr = binding.outside.unwrap_or(binding.local);
            if addr.port() == to.port() && ip_covers(addr.ip(), to.ip()) {
                return Some(id);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &mut self,
        member_ids: Vec<SimObjectId>,
        owner: SimUnitId,
        wanted: SocketAddr,
        bind: bool,
        slots: u32,
        slot_bytes: u32,
        steer: SimUdpSteer,
    ) -> Result<SocketAddr, IoError> {
        assert!(!member_ids.is_empty(), "UDP create requires >= 1 member id");
        let actual = if !bind {
            wanted
        } else if wanted.port() == 0 {
            let Some(addr) = self.alloc_ephemeral(wanted.ip()) else {
                return Err(UDP_ERR_IN_USE);
            };
            addr
        } else if self.conflicts(wanted) {
            return Err(UDP_ERR_IN_USE);
        } else {
            wanted
        };
        let binding_id = member_ids[0];
        let payload_room = usize::try_from(slot_bytes.saturating_sub(256))
            .unwrap_or(1500)
            .max(1);
        let live_members = member_ids.len();
        self.bindings.insert(
            binding_id,
            SimUdpBinding {
                id: binding_id,
                local: actual,
                outside: None,
                opened: !bind,
                members: member_ids.clone(),
                live_members,
                steer,
                payload_room,
            },
        );
        for id in member_ids {
            self.endpoints.insert(
                id,
                SimUdpEndpoint {
                    id,
                    binding: binding_id,
                    owner: SimUdpOwner::Unit(owner),
                    slots: usize::try_from(slots).unwrap_or(64).max(1),
                    payload_room,
                    queue: VecDeque::new(),
                    recv_waiters: Vec::new(),
                    pending_readable: false,
                },
            );
        }
        Ok(actual)
    }

    pub fn local_addr(&self, id: SimObjectId) -> Result<SocketAddr, IoError> {
        let Some(ep) = self.endpoints.get(&id) else {
            return Err(UDP_ERR_RESET);
        };
        let Some(binding) = self.bindings.get(&ep.binding) else {
            return Err(UDP_ERR_RESET);
        };
        Ok(binding.local)
    }

    #[allow(clippy::type_complexity)]
    pub fn send(
        &mut self,
        id: SimObjectId,
        now_world_ns: u64,
        datagrams: &[(SocketAddr, u8, &[u8])],
        mut alloc_seq: impl FnMut() -> SimEventSeq,
    ) -> Result<(usize, Vec<SimUdpWake>, Vec<SimUdpFlight>), IoError> {
        let Some(binding_id) = self.endpoints.get(&id).map(|e| e.binding) else {
            return Err(UDP_ERR_RESET);
        };
        if datagrams.is_empty() {
            return Ok((0, Vec::new(), Vec::new()));
        }
        let mut binding = match self.bindings.get(&binding_id) {
            Some(b) => b.clone(),
            None => return Err(UDP_ERR_RESET),
        };
        if binding.local.port() == 0 {
            let Some(local) = self.alloc_ephemeral(binding.local.ip()) else {
                return Err(UDP_ERR_IN_USE);
            };
            binding.local = local;
            self.bindings.insert(binding_id, binding.clone());
        }

        let mut immediate_wakes = Vec::new();
        let mut scheduled = Vec::new();
        for &(to, ecn, payload) in datagrams {
            let peer_ip = if !binding.local.ip().is_unspecified() {
                binding.local.ip()
            } else if to.is_ipv6() {
                IpAddr::V6(self.config.source_v6)
            } else {
                IpAddr::V4(self.config.source_v4)
            };
            if binding.opened
                && self.chance(self.config.rebind)
                && let Some(outside) = self.alloc_ephemeral(peer_ip)
            {
                binding.outside = Some(outside);
                self.bindings.insert(binding_id, binding.clone());
            }
            let peer = binding
                .outside
                .unwrap_or_else(|| SocketAddr::new(peer_ip, binding.local.port()));

            let mut duplicate_ppm = self.config.duplicate;
            let mut arrive;
            match self.rules.get(&(peer_ip, to.ip())).copied() {
                Some(SimUdpLink::Cut) => {
                    self.stats.entry((peer_ip, to.ip())).or_default().lost += 1;
                    continue;
                }
                Some(SimUdpLink::Impaired(rate)) => {
                    if self.chance(rate.loss) {
                        self.stats.entry((peer_ip, to.ip())).or_default().lost += 1;
                        continue;
                    }
                    let jitter = if rate.jitter_ns == 0 {
                        0
                    } else {
                        self.rng.choose((rate.jitter_ns + 1) as usize) as u64
                    };
                    arrive = now_world_ns
                        .saturating_add(rate.delay_ns)
                        .saturating_add(jitter);
                    if self.chance(rate.reorder) {
                        arrive = arrive.saturating_add(rate.reorder_ns);
                    }
                    duplicate_ppm = rate.duplicate;
                }
                None => {
                    let mut chain = self
                        .links
                        .get(&(binding_id, to))
                        .copied()
                        .unwrap_or_default();
                    let dropped = self.drop_one(self.config.loss, &mut chain.bad);
                    if self.config.jitter_ns != 0 {
                        let draw = self.rng.choose((self.config.jitter_ns + 1) as usize) as u64;
                        chain.jitter =
                            (chain.jitter / 2) + (draw / 2) + ((chain.jitter & draw) & 1);
                    }
                    self.links.insert((binding_id, to), chain);
                    if dropped {
                        self.stats.entry((peer_ip, to.ip())).or_default().lost += 1;
                        continue;
                    }
                    arrive = now_world_ns
                        .saturating_add(self.config.delay_ns)
                        .saturating_add(chain.jitter);
                    if self.chance(self.config.reorder) {
                        arrive = arrive.saturating_add(self.config.reorder_ns);
                    }
                }
            }

            let dgram = SimUdpDatagram {
                peer,
                to,
                ecn: ecn & 3,
                data: payload.to_vec(),
            };
            let dup = self.chance(duplicate_ppm);
            let serial = self.serial;
            self.serial += 1;
            if arrive <= now_world_ns {
                self.observe_delivery(peer_ip, to.ip(), serial, false);
                immediate_wakes.extend(self.deliver_datagram(dgram.clone()));
                if dup {
                    self.observe_delivery(peer_ip, to.ip(), serial, true);
                    immediate_wakes.extend(self.deliver_datagram(dgram));
                }
            } else {
                let target_binding = self.target_binding(to);
                let seq = alloc_seq();
                let flight = SimUdpFlight {
                    arrive_at_ns: arrive,
                    seq,
                    target_binding,
                    serial,
                    is_duplicate: false,
                    item: SimUdpFlightItem::Datagram(dgram.clone()),
                };
                self.flights.insert((arrive, seq), flight.clone());
                scheduled.push(flight);
                if dup {
                    let dup_seq = alloc_seq();
                    let dup_flight = SimUdpFlight {
                        arrive_at_ns: arrive,
                        seq: dup_seq,
                        target_binding,
                        serial,
                        is_duplicate: true,
                        item: SimUdpFlightItem::Datagram(dgram),
                    };
                    self.flights.insert((arrive, dup_seq), dup_flight.clone());
                    scheduled.push(dup_flight);
                }
            }
        }
        Ok((datagrams.len(), immediate_wakes, scheduled))
    }

    pub fn inject_capture(
        &mut self,
        record: SimUdpCaptureRecord,
        now_world_ns: u64,
        seq: SimEventSeq,
    ) -> (Vec<SimUdpWake>, Option<SimUdpFlight>) {
        if record.at_world_ns <= now_world_ns {
            let wakes = self.deliver_capture(record);
            (wakes, None)
        } else {
            let target_binding = self.target_binding(record.destination);
            let serial = self.serial;
            self.serial += 1;
            let flight = SimUdpFlight {
                arrive_at_ns: record.at_world_ns,
                seq,
                target_binding,
                serial,
                is_duplicate: false,
                item: SimUdpFlightItem::Captured(record),
            };
            self.flights
                .insert((flight.arrive_at_ns, seq), flight.clone());
            (Vec::new(), Some(flight))
        }
    }

    pub fn deliver_flight(&mut self, arrive_at_ns: u64, seq: SimEventSeq) -> Vec<SimUdpWake> {
        let Some(flight) = self.flights.remove(&(arrive_at_ns, seq)) else {
            return Vec::new();
        };
        match flight.item {
            SimUdpFlightItem::Datagram(dgram) => {
                self.observe_delivery(
                    dgram.peer.ip(),
                    dgram.to.ip(),
                    flight.serial,
                    flight.is_duplicate,
                );
                self.deliver_datagram(dgram)
            }
            SimUdpFlightItem::Captured(record) => self.deliver_capture(record),
        }
    }

    fn observe_delivery(&mut self, from: IpAddr, to: IpAddr, serial: u64, is_duplicate: bool) {
        let stats = self.stats.entry((from, to)).or_default();
        if is_duplicate {
            stats.duplicated += 1;
            return;
        }
        let newest = self.newest_serial.entry((from, to)).or_insert(0);
        if serial < *newest {
            stats.reordered += 1;
        } else {
            *newest = serial;
        }
    }

    fn deliver_capture(&mut self, record: SimUdpCaptureRecord) -> Vec<SimUdpWake> {
        if record.source.is_ipv6() != record.destination.is_ipv6() || record.ecn > 3 {
            return Vec::new();
        }
        let limit = if record.source.is_ipv6() {
            65_527usize
        } else {
            65_507usize
        };
        let Some(binding_id) = self.target_binding(record.destination) else {
            return Vec::new();
        };
        let room = self.bindings.get(&binding_id).map_or(0, |b| b.payload_room);
        let mut wakes = Vec::new();
        match record.capture {
            SimUdpCapture::Ordinary if record.payload.len() <= limit => {
                wakes.extend(self.deliver_datagram(SimUdpDatagram {
                    peer: record.source,
                    to: record.destination,
                    ecn: record.ecn,
                    data: record.payload,
                }));
            }
            SimUdpCapture::Gro { stride, captured } if stride != 0 && stride <= limit => {
                // Only datagrams wholly within both `captured` prefix and destination `room`.
                let usable = record.payload.len().min(captured);
                let mut offset = 0usize;
                while offset < usable {
                    let seg_len = stride.min(usable - offset);
                    if seg_len > room {
                        break;
                    }
                    let slice = record.payload[offset..offset + seg_len].to_vec();
                    wakes.extend(self.deliver_datagram(SimUdpDatagram {
                        peer: record.source,
                        to: record.destination,
                        ecn: record.ecn,
                        data: slice,
                    }));
                    offset += seg_len;
                }
            }
            SimUdpCapture::UnknownBoundaries
            | SimUdpCapture::Ordinary
            | SimUdpCapture::Gro { .. } => {}
        }
        wakes
    }

    fn deliver_datagram(&mut self, dgram: SimUdpDatagram) -> Vec<SimUdpWake> {
        let Some(binding_id) = self.target_binding(dgram.to) else {
            return Vec::new();
        };
        let target_endpoint_id = {
            let Some(binding) = self.bindings.get(&binding_id) else {
                return Vec::new();
            };
            let members = u16::try_from(binding.members.len()).unwrap_or(1);
            let idx = usize::from(steer_member(
                binding.steer,
                members,
                dgram.peer,
                &dgram.data,
            ));
            binding.members.get(idx).copied()
        };
        let Some(ep_id) = target_endpoint_id else {
            return Vec::new();
        };
        let Some(ep) = self.endpoints.get_mut(&ep_id) else {
            return Vec::new();
        };
        if ep.queue.len() >= ep.slots {
            return Vec::new();
        }
        ep.queue.push_back(dgram);
        let mut wakes = Vec::new();
        match ep.owner {
            SimUdpOwner::InTransit => {
                ep.pending_readable = true;
            }
            SimUdpOwner::Unit(u) => {
                for (token, waiter_unit) in ep.recv_waiters.drain(..) {
                    wakes.push(SimUdpWake {
                        unit: waiter_unit.or(Some(u)),
                        token,
                        endpoint: ep_id,
                    });
                }
            }
        }
        wakes
    }

    #[allow(clippy::type_complexity)]
    pub fn recv(
        &mut self,
        id: SimObjectId,
        out_bytes: &mut [u8],
        max_packets: usize,
        waits: bool,
        token: u64,
        caller_unit: Option<SimUnitId>,
    ) -> Result<Option<(usize, Vec<(SocketAddr, usize, u64, usize, u8)>)>, IoError> {
        let Some(ep) = self.endpoints.get_mut(&id) else {
            return Err(UDP_ERR_RESET);
        };
        if max_packets == 0 {
            return Ok(Some((0, Vec::new())));
        }
        let mut written = 0usize;
        let mut records = Vec::new();
        while records.len() < max_packets {
            let Some(front) = ep.queue.front() else {
                break;
            };
            let full_len = front.data.len();
            let remaining = out_bytes.len().saturating_sub(written);
            let appended = full_len.min(ep.payload_room).min(remaining);
            if !records.is_empty() && appended < full_len {
                break;
            }
            let Some(dgram) = ep.queue.pop_front() else {
                break;
            };
            if appended > 0 {
                out_bytes[written..written + appended].copy_from_slice(&dgram.data[..appended]);
            }
            records.push((dgram.peer, written, full_len as u64, appended, dgram.ecn));
            written += appended;
        }
        if records.is_empty() && waits {
            if token != 0 && !ep.recv_waiters.iter().any(|&(t, _)| t == token) {
                ep.recv_waiters.push((token, caller_unit));
            }
            return Ok(None);
        }
        Ok(Some((written, records)))
    }

    pub fn abort(&mut self, id: SimObjectId, token: u64) {
        if let Some(ep) = self.endpoints.get_mut(&id) {
            ep.recv_waiters.retain(|&(t, _)| t != token);
        }
    }

    pub fn detach_for_crossing(&mut self, id: SimObjectId) -> bool {
        if let Some(ep) = self.endpoints.get_mut(&id) {
            ep.owner = SimUdpOwner::InTransit;
            true
        } else {
            false
        }
    }

    pub fn attach_after_crossing(&mut self, id: SimObjectId, new_owner: SimUnitId) -> bool {
        if let Some(ep) = self.endpoints.get_mut(&id) {
            ep.owner = SimUdpOwner::Unit(new_owner);
            let has_pending = ep.pending_readable || !ep.queue.is_empty();
            ep.pending_readable = false;
            has_pending
        } else {
            false
        }
    }

    pub fn release(&mut self, id: SimObjectId) {
        let Some(ep) = self.endpoints.remove(&id) else {
            return;
        };
        if let Some(binding) = self.bindings.get_mut(&ep.binding) {
            binding.live_members = binding.live_members.saturating_sub(1);
            if binding.live_members == 0 {
                self.bindings.remove(&ep.binding);
                self.links.retain(|&(bid, _), _| bid != ep.binding);
            }
        }
    }
}

fn ip_covers(bound: IpAddr, target: IpAddr) -> bool {
    match (bound, target) {
        (IpAddr::V4(a), IpAddr::V4(b)) => a == Ipv4Addr::UNSPECIFIED || a == b,
        (IpAddr::V6(a), IpAddr::V6(b)) => a == Ipv6Addr::UNSPECIFIED || a == b,
        _ => false,
    }
}
