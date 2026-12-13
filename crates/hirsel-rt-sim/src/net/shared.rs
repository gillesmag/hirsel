use super::*;
use crate::{allowances::SimAllowances, clock::WorldSimClock, net::options::phc_ns};
use hirsel_core_net::tcp_options::{TimestampDomain, TxStage, TxStamp};
use hirsel_rt_kernel::{
    readiness::Readies,
    sim_hooks::{SimClockId, SimSharedSent, SimSharedTaken},
};

#[derive(Clone, Copy, Debug)]
pub(super) struct SimSharedMember {
    pub socket: SimSocketId,
    pub credit: Option<u64>,
    pub done: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SimSharedWriter {
    pub socket: SimSocketId,
    pub blocked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimTxStampEvent {
    pub at_world_ns: u64,
    pub seq_event: SimEventSeq,
    pub set_id: SimObjectId,
    pub socket: SimSocketId,
    pub key: u64,
    pub tskey: u32,
    pub stage: TxStage,
    pub domain: TimestampDomain,
    pub target_unit: Option<SimUnitId>,
}

pub(super) struct SimSharedSet {
    pub readies: Readies,
    pub owner_unit: Option<SimUnitId>,
    pub members: BTreeMap<u64, SimSharedMember>,
    pub writers: BTreeMap<u64, SimSharedWriter>,
    pub readable: VecDeque<u64>,
    pub writable: VecDeque<u64>,
    pub tx_stamps: VecDeque<TxStamp>,
    pub tx_stamps_dropped: u64,
}

impl SimSharedSet {
    fn new(readies: Readies, owner_unit: Option<SimUnitId>) -> Self {
        Self {
            readies,
            owner_unit,
            members: BTreeMap::new(),
            writers: BTreeMap::new(),
            readable: VecDeque::new(),
            writable: VecDeque::new(),
            tx_stamps: VecDeque::new(),
            tx_stamps_dropped: 0,
        }
    }

    fn push_readable(&mut self, key: u64, pending: &mut Vec<Readies>) {
        if !self.readable.contains(&key) {
            self.readable.push_back(key);
        }
        pending.push(self.readies.clone());
    }

    fn push_writable(&mut self, key: u64, pending: &mut Vec<Readies>) {
        if !self.writable.contains(&key) {
            self.writable.push_back(key);
        }
        pending.push(self.readies.clone());
    }

    fn push_tx_stamp(&mut self, stamp: TxStamp, cap: usize, pending: &mut Vec<Readies>) {
        if cap == 0 || self.tx_stamps.len() >= cap {
            self.tx_stamps_dropped = self.tx_stamps_dropped.saturating_add(1);
        } else {
            self.tx_stamps.push_back(stamp);
        }
        pending.push(self.readies.clone());
    }
}

impl WorldSimNet {
    /// Drain deferred `SharedReceive` readiness notifications to invoke outside `ACTIVE_STATE`.
    pub fn take_shared_readies(&mut self) -> Vec<Readies> {
        std::mem::take(&mut self.pending_shared_readies)
    }

    pub fn shared_open(
        &mut self,
        set_id: SimObjectId,
        readies: Readies,
        owner_unit: Option<SimUnitId>,
    ) {
        self.shared_sets
            .insert(set_id, SimSharedSet::new(readies, owner_unit));
    }

    pub fn shared_close(&mut self, set_id: SimObjectId) {
        let Some(set) = self.shared_sets.remove(&set_id) else {
            return;
        };
        for m in set.members.values() {
            if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&m.socket)
                && s.shared_read.is_some_and(|(sid, _)| sid == set_id)
            {
                s.shared_read = None;
            }
        }
        for w in set.writers.values() {
            if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&w.socket)
                && s.shared_write.is_some_and(|(sid, _)| sid == set_id)
            {
                s.shared_write = None;
            }
        }
    }

    pub fn shared_pending(&self, set_id: SimObjectId) -> bool {
        let Some(set) = self.shared_sets.get(&set_id) else {
            return false;
        };
        !set.readable.is_empty() || !set.writable.is_empty() || !set.tx_stamps.is_empty()
    }

    pub fn shared_add_member(
        &mut self,
        set_id: SimObjectId,
        socket: SimSocketId,
        key: u64,
        credit: Option<u64>,
    ) -> Result<(), IoError> {
        let readable_now = self.stream_is_readable_now(socket);
        match self.sockets.get_mut(&socket) {
            Some(SimTcpEndpoint::Stream(s)) => {
                s.shared_read = Some((set_id, key));
            }
            _ => return Err(NET_ERR_EINVAL),
        }
        if let Some(set) = self.shared_sets.get_mut(&set_id) {
            set.members.insert(
                key,
                SimSharedMember {
                    socket,
                    credit,
                    done: false,
                },
            );
            if readable_now && credit != Some(0) {
                set.push_readable(key, &mut self.pending_shared_readies);
            }
        }
        Ok(())
    }

    pub fn shared_credit(&mut self, set_id: SimObjectId, key: u64, credit: u64) {
        let socket = {
            let Some(set) = self.shared_sets.get_mut(&set_id) else {
                return;
            };
            let Some(member) = set.members.get_mut(&key) else {
                return;
            };
            member.credit = Some(credit);
            if credit == 0 {
                set.readable.retain(|&k| k != key);
                return;
            }
            member.socket
        };
        if self.stream_is_readable_now(socket)
            && let Some(set) = self.shared_sets.get_mut(&set_id)
        {
            set.push_readable(key, &mut self.pending_shared_readies);
        }
    }

    pub fn shared_remove_member(&mut self, set_id: SimObjectId, socket: SimSocketId, key: u64) {
        if let Some(set) = self.shared_sets.get_mut(&set_id) {
            set.members.remove(&key);
            set.readable.retain(|&k| k != key);
        }
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&socket)
            && s.shared_read == Some((set_id, key))
        {
            s.shared_read = None;
        }
    }

    pub fn shared_take(
        &mut self,
        set_id: SimObjectId,
        out: &mut [u8],
        stamped: bool,
        clock: &WorldSimClock,
        allowances: &SimAllowances,
    ) -> (Option<SimSharedTaken>, Vec<SimNetWake>) {
        loop {
            let Some(key) = self
                .shared_sets
                .get_mut(&set_id)
                .and_then(|set| set.readable.pop_front())
            else {
                return (None, Vec::new());
            };
            let (socket, credit, done) = match self
                .shared_sets
                .get(&set_id)
                .and_then(|set| set.members.get(&key))
            {
                Some(m) => (m.socket, m.credit, m.done),
                None => continue,
            };
            if done || credit == Some(0) {
                continue;
            }
            let room = out.len().min(credit.unwrap_or(u64::MAX) as usize);
            if room == 0 {
                continue;
            }
            match self.recv_inner(socket, &mut out[..room], 0, None) {
                Ok((None, _)) => continue,
                Ok((Some((0, _)), wakes)) => {
                    if let Some(set) = self.shared_sets.get_mut(&set_id)
                        && let Some(m) = set.members.get_mut(&key)
                    {
                        m.done = true;
                    }
                    return (Some(SimSharedTaken::Ended { key }), wakes);
                }
                Ok((Some((len, land_world_ns)), wakes)) => {
                    let rx_stamp = if stamped {
                        self.make_rx_stamp(socket, land_world_ns, clock, allowances)
                    } else {
                        None
                    };
                    let still_readable = self.stream_is_readable_now(socket);
                    if let Some(set) = self.shared_sets.get_mut(&set_id) {
                        let new_credit = if let Some(m) = set.members.get_mut(&key) {
                            if let Some(rem) = m.credit.as_mut() {
                                *rem = rem.saturating_sub(len as u64);
                            }
                            m.credit
                        } else {
                            None
                        };
                        if still_readable && new_credit != Some(0) {
                            set.push_readable(key, &mut self.pending_shared_readies);
                        }
                    }
                    return (
                        Some(SimSharedTaken::Bytes {
                            key,
                            len,
                            stamp: rx_stamp,
                        }),
                        wakes,
                    );
                }
                Err(error) => {
                    if let Some(set) = self.shared_sets.get_mut(&set_id)
                        && let Some(m) = set.members.get_mut(&key)
                    {
                        m.done = true;
                    }
                    return (Some(SimSharedTaken::Failed { key, error }), Vec::new());
                }
            }
        }
    }

    pub fn shared_add_writer(
        &mut self,
        set_id: SimObjectId,
        socket: SimSocketId,
        key: u64,
    ) -> Result<bool, IoError> {
        let tx_stamped = match self.sockets.get_mut(&socket) {
            Some(SimTcpEndpoint::Stream(s)) => {
                s.shared_write = Some((set_id, key));
                s.options.stamps.is_some_and(|st| st.mask.any_tx())
            }
            _ => return Err(NET_ERR_EINVAL),
        };
        if let Some(set) = self.shared_sets.get_mut(&set_id) {
            set.writers.insert(
                key,
                SimSharedWriter {
                    socket,
                    blocked: false,
                },
            );
        }
        Ok(tx_stamped)
    }

    pub fn shared_remove_writer(&mut self, set_id: SimObjectId, socket: SimSocketId, key: u64) {
        if let Some(set) = self.shared_sets.get_mut(&set_id) {
            set.writers.remove(&key);
            set.writable.retain(|&k| k != key);
            set.tx_stamps.retain(|st| st.key != key);
        }
        if let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get_mut(&socket)
            && s.shared_write == Some((set_id, key))
        {
            s.shared_write = None;
        }
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub fn shared_send(
        &mut self,
        set_id: SimObjectId,
        socket: SimSocketId,
        key: u64,
        prefix: &[u8],
        tail: &[u8],
        stamped: bool,
        now_world_ns: u64,
        alloc_seq: &mut dyn FnMut() -> SimEventSeq,
        clock: &WorldSimClock,
        allowances: &SimAllowances,
    ) -> (
        SimSharedSent,
        Option<SimFlight>,
        Vec<SimNetWake>,
        Vec<SimTxStampEvent>,
    ) {
        let (stamps_cfg, stamp_clock, local_ip, owner_unit, old_cursor) =
            match self.sockets.get(&socket) {
                Some(SimTcpEndpoint::Stream(s)) => (
                    s.options.stamps,
                    s.stamp_clock.unwrap_or(SimClockId(0)),
                    s.local_addr.ip(),
                    match s.owner {
                        SimNetOwner::Unit(u) => Some(u),
                        _ => None,
                    },
                    s.tx_byte_cursor,
                ),
                _ => {
                    return (
                        SimSharedSent::Failed(NET_ERR_RESET),
                        None,
                        Vec::new(),
                        Vec::new(),
                    );
                }
            };
        if stamped && !stamps_cfg.is_some_and(|st| st.mask.any_tx()) {
            return (
                SimSharedSent::Failed(NET_ERR_EINVAL),
                None,
                Vec::new(),
                Vec::new(),
            );
        }
        let seq_flight = alloc_seq();
        match self.send(
            socket,
            prefix,
            tail,
            now_world_ns,
            seq_flight,
            0,
            owner_unit,
        ) {
            Ok((None, wakes)) => {
                if let Some(set) = self.shared_sets.get_mut(&set_id)
                    && let Some(w) = set.writers.get_mut(&key)
                {
                    w.blocked = true;
                }
                (SimSharedSent::Blocked, None, wakes, Vec::new())
            }
            Ok((Some((len, flight)), wakes)) => {
                let tskey = if len == 0 {
                    old_cursor
                } else {
                    old_cursor.wrapping_add(len as u32).wrapping_sub(1)
                };
                let mut scheduled_stamps = Vec::new();
                if stamped
                    && len > 0
                    && let Some(cfg) = stamps_cfg
                {
                    let mask = cfg.mask;
                    let cap = allowances.tx_stamp_queue;
                    let sw_ns = clock.read_stamp_ns(stamp_clock, now_world_ns);
                    let target_unit = self
                        .shared_sets
                        .get(&set_id)
                        .and_then(|s| s.owner_unit)
                        .or(owner_unit);
                    if mask.tx_sched
                        && let Some(set) = self.shared_sets.get_mut(&set_id)
                    {
                        set.push_tx_stamp(
                            TxStamp {
                                key,
                                seq: tskey,
                                stage: TxStage::Sched,
                                domain: TimestampDomain::Software,
                                ns: sw_ns,
                            },
                            cap,
                            &mut self.pending_shared_readies,
                        );
                    }
                    if mask.tx_sw
                        && let Some(set) = self.shared_sets.get_mut(&set_id)
                    {
                        set.push_tx_stamp(
                            TxStamp {
                                key,
                                seq: tskey,
                                stage: TxStage::Software,
                                domain: TimestampDomain::Software,
                                ns: sw_ns,
                            },
                            cap,
                            &mut self.pending_shared_readies,
                        );
                    }
                    if mask.tx_hw
                        && matches!(cfg.domain, TimestampDomain::Hardware)
                        && allowances.hw_nic_stamping
                        && let Some(set) = self.shared_sets.get_mut(&set_id)
                    {
                        set.push_tx_stamp(
                            TxStamp {
                                key,
                                seq: tskey,
                                stage: TxStage::Hardware,
                                domain: TimestampDomain::Hardware,
                                ns: phc_ns(self.root_seed, local_ip, now_world_ns),
                            },
                            cap,
                            &mut self.pending_shared_readies,
                        );
                    }
                    if mask.tx_ack {
                        let rtt = self.config.latency_ns.saturating_mul(2);
                        if rtt == 0 {
                            if let Some(set) = self.shared_sets.get_mut(&set_id) {
                                set.push_tx_stamp(
                                    TxStamp {
                                        key,
                                        seq: tskey,
                                        stage: TxStage::Ack,
                                        domain: TimestampDomain::Software,
                                        ns: sw_ns,
                                    },
                                    cap,
                                    &mut self.pending_shared_readies,
                                );
                            }
                        } else {
                            scheduled_stamps.push(SimTxStampEvent {
                                at_world_ns: now_world_ns.saturating_add(rtt),
                                seq_event: alloc_seq(),
                                set_id,
                                socket,
                                key,
                                tskey,
                                stage: TxStage::Ack,
                                domain: TimestampDomain::Software,
                                target_unit,
                            });
                        }
                    }
                }
                (
                    SimSharedSent::Committed { len, seq: tskey },
                    flight,
                    wakes,
                    scheduled_stamps,
                )
            }
            Err(err) => (SimSharedSent::Failed(err), None, Vec::new(), Vec::new()),
        }
    }

    pub fn deliver_tx_stamp_event(
        &mut self,
        ev: SimTxStampEvent,
        t_world: u64,
        clock: &WorldSimClock,
        allowances: &SimAllowances,
    ) -> Option<SimUnitId> {
        let (stamp_clock, local_ip, peer_ip, reset) = match self.sockets.get(&ev.socket) {
            Some(SimTcpEndpoint::Stream(s)) => (
                s.stamp_clock.unwrap_or(SimClockId(0)),
                s.local_addr.ip(),
                s.peer_addr.ip(),
                s.reset,
            ),
            _ => return None,
        };
        if reset || self.split(local_ip, peer_ip).is_some() {
            return None;
        }
        let set = self.shared_sets.get_mut(&ev.set_id)?;
        if !set.writers.contains_key(&ev.key) {
            return None;
        }
        let ns = match ev.domain {
            TimestampDomain::Software => clock.read_stamp_ns(stamp_clock, t_world),
            TimestampDomain::Hardware => phc_ns(self.root_seed, local_ip, t_world),
        };
        set.push_tx_stamp(
            TxStamp {
                key: ev.key,
                seq: ev.tskey,
                stage: ev.stage,
                domain: ev.domain,
                ns,
            },
            allowances.tx_stamp_queue,
            &mut self.pending_shared_readies,
        );
        set.owner_unit.or(ev.target_unit)
    }

    pub fn shared_writable(&mut self, set_id: SimObjectId) -> Option<u64> {
        let set = self.shared_sets.get_mut(&set_id)?;
        while let Some(key) = set.writable.pop_front() {
            if let Some(w) = set.writers.get_mut(&key)
                && w.blocked
            {
                w.blocked = false;
                return Some(key);
            }
        }
        None
    }

    pub fn shared_tx_stamp(&mut self, set_id: SimObjectId) -> Option<TxStamp> {
        self.shared_sets.get_mut(&set_id)?.tx_stamps.pop_front()
    }

    pub fn shared_tx_stamps_dropped(&self, set_id: SimObjectId) -> u64 {
        self.shared_sets
            .get(&set_id)
            .map_or(0, |s| s.tx_stamps_dropped)
    }

    pub(crate) fn stream_is_readable_now(&self, id: SimSocketId) -> bool {
        let Some(SimTcpEndpoint::Stream(s)) = self.sockets.get(&id) else {
            return false;
        };
        let Some(SimTcpEndpoint::Stream(p)) = self.sockets.get(&s.peer) else {
            return true;
        };
        if s.reset || p.reset {
            return true;
        }
        match self.disrupted(p.local_addr.ip(), s.local_addr.ip()) {
            Some(SimPartition::Break) => return true,
            Some(SimPartition::Stall) => return false,
            None => {}
        }
        p.landed > 0 || (p.write_closed && !p.black_holed && p.outgoing.len() == p.landed)
    }

    pub(crate) fn notify_shared_readable(&mut self, socket: SimSocketId) -> Option<SimUnitId> {
        let (set_id, key) = match self.sockets.get(&socket) {
            Some(SimTcpEndpoint::Stream(s)) => s.shared_read?,
            _ => return None,
        };
        let set = self.shared_sets.get_mut(&set_id)?;
        let member = set.members.get(&key)?;
        if member.done || member.credit == Some(0) {
            return None;
        }
        set.push_readable(key, &mut self.pending_shared_readies);
        set.owner_unit
    }

    pub(crate) fn notify_shared_writable(&mut self, socket: SimSocketId) -> Option<SimUnitId> {
        let (set_id, key) = match self.sockets.get(&socket) {
            Some(SimTcpEndpoint::Stream(s)) => s.shared_write?,
            _ => return None,
        };
        let set = self.shared_sets.get_mut(&set_id)?;
        if set.writers.get(&key).is_some_and(|w| w.blocked) {
            set.push_writable(key, &mut self.pending_shared_readies);
            return set.owner_unit;
        }
        None
    }
}
