use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::NonZeroU16;

use hirsel_core_net::{
    AddressDirection, GrantRule, Ip,
    tcp_options::{RxStamp, StampQuality, TimestampDomain, UdpOptionsAbi, encode_udp_stamps_flags},
    udp::{self, BindDenial, Options, Packet, SendRefusal, TxPacket, UdpRules},
};

use super::*;

const OPEN: u64 = 21;
pub(super) const BIND: u64 = 22;
pub(super) const RECV: u64 = 23;
const SEND: u64 = 24;
pub(super) const LOCAL: u64 = 25;
pub(super) const TRY_RECV: u64 = 29;
const SOCKETS: u64 = 17;
const PACKETS: u64 = 18;

const PORT_UDP: u8 = 11;
const TX_SIZE: u64 = 48;
const TX_ADDR: u64 = 24;
const TX_FLAGS: u64 = TX_ADDR + Ip::SIZE as u64 + 2;
const PACKET_SIZE: u64 = 64;
const PACKET_STAMP: u64 = 8;
const PACKET_W0: u64 = 24;
const PACKET_W1: u64 = 32;
const PACKET_ADDR: u64 = 40;
const PACKET_FLAGS: u64 = PACKET_ADDR + Ip::SIZE as u64 + 2;

pub(super) fn packet_charge(count: u64) -> u64 {
    PACKET_SIZE * count
}

#[derive(Default)]
pub(super) struct UdpPorts {
    sockets: BTreeMap<u64, Socket>,
    retired: BTreeMap<(usize, u64), Socket>,
}

struct Socket {
    config: Arc<Config>,
    receiving: bool,
    intake: Option<Arc<(Limit, u64)>>,
}

pub(super) struct Config {
    options: Options,
    rules: UdpRules,
    bound: bool,
    ipv6: bool,
    payer: Limit,
    member_bytes: u64,
    intake_bytes: u64,
}

pub(super) enum Call {
    Create {
        config: Arc<Config>,
        output: Option<u64>,
    },
    Local {
        ipv6: bool,
    },
    Receive {
        config: Arc<Config>,
        bytes: u64,
        packets: u64,
        staged: Vec<Packet>,
    },
}

pub(super) fn operation(op: u64) -> bool {
    (OPEN..=LOCAL).contains(&op) || op == TRY_RECV
}

fn socket_addr(words: &[u64]) -> Option<SocketAddr> {
    let ip = match words[..3] {
        [0, 0, lo] => IpAddr::V4(Ipv4Addr::from(u32::try_from(lo).ok()?)),
        [1, hi, lo] => IpAddr::V6(Ipv6Addr::from((u128::from(hi) << 64) | u128::from(lo))),
        _ => return None,
    };
    Some(SocketAddr::new(ip, u16::try_from(words[3]).ok()?))
}

fn error(op: HostOp, tag: u64, code: u64) -> Vec<u64> {
    let mut row = vec![0, tag, code, 0];
    if matches!(
        op,
        HostOp::UdpBind | HostOp::UdpBindGroup | HostOp::UdpLocalAddr
    ) {
        row.extend([0; 4]);
    }
    row
}

impl Machine<'_> {
    fn udp_addr(&self, at: u64) -> SocketAddr {
        let ip = if self.load(at, 1) == 0 {
            Ipv4Addr::from(<[u8; 4]>::try_from(self.get(at + 2, 4)).unwrap()).into()
        } else {
            Ipv6Addr::from(std::array::from_fn::<_, 8, _>(|i| {
                self.load(at + 2 + i as u64 * 2, 2) as u16
            }))
            .into()
        };
        SocketAddr::new(ip, self.load(at + Ip::SIZE as u64, 2) as u16)
    }

    fn udp_socket_release(&mut self, socket: Socket) {
        let config = socket.config;
        self.refund(config.payer.clone(), config.member_bytes);
        if let Some((payer, bytes)) = socket.intake.and_then(Arc::into_inner) {
            self.refund(payer, bytes);
        }
    }

    pub(super) fn retire_udp(&mut self, key: u64) {
        let Some(socket) = self.host.world.udp.sockets.remove(&key) else {
            return;
        };
        if let Some(&(port, id, _)) = self.host.world.port_keys.get(&key) {
            let VirtualCell::Port {
                sealed,
                handles,
                used,
                ..
            } = &mut self.host.world.cells[port]
            else {
                unreachable!()
            };
            if !*sealed {
                self.host.world.udp.retired.insert((port, id), socket);
                return;
            }
            handles.remove(&id);
            *used -= HANDLE_ROOM;
            self.host.world.port_keys.remove(&key);
        }
        self.udp_socket_release(socket);
    }

    pub(super) fn finish_udp_retirement(&mut self, port: usize, id: u64) {
        if let Some(socket) = self.host.world.udp.retired.remove(&(port, id)) {
            self.udp_socket_release(socket);
        }
    }

    pub(super) fn finish_udp_retirements(&mut self, port: usize) {
        let retired: Vec<u64> = self
            .host
            .world
            .udp
            .retired
            .range((port, 0)..=(port, u64::MAX))
            .map(|(&(_, id), _)| id)
            .collect();
        for id in retired {
            let VirtualCell::Port { handles, used, .. } = &mut self.host.world.cells[port] else {
                unreachable!()
            };
            if handles.remove(&id).is_some() {
                *used -= HANDLE_ROOM;
            }
            self.finish_udp_retirement(port, id);
        }
    }

    fn udp_missing_rule(&mut self, port: usize, dir: AddressDirection, addr: SocketAddr) {
        let (count, last) = self.host.world.missing_rule.entry(Some(port)).or_default();
        *count += 1;
        let (family, hi, lo) = match addr.ip() {
            IpAddr::V4(ip) => (0, 0, u64::from(u32::from(ip))),
            IpAddr::V6(ip) => {
                let bits = u128::from(ip);
                (1, (bits >> 64) as u64, bits as u64)
            }
        };
        *last = [dir as u64, family, hi, lo, u64::from(addr.port())];
    }

    pub(super) fn udp_create(&mut self, t: &mut Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        let Some(&port) = self.host.world.port_grants.get(&a[0]) else {
            return Ok(error(op, 1, 0));
        };
        let open = op == HostOp::UdpOpen;
        let mut endpoint = if open {
            [a[1], 0, 0, 0]
        } else {
            a[1..5].try_into().unwrap()
        };
        let Some(addr) = socket_addr(&endpoint) else {
            return Ok(error(op, 1, 0));
        };
        let group = if op == HostOp::UdpBindGroup {
            let count = a[6] as u16;
            let spare = self.load(a[8] + 16, 8) - self.load(a[8] + 8, 8);
            if count < 2 || a[7] > 1 || spare < u64::from(count) {
                return Ok(error(op, 1, 0));
            }
            NonZeroU16::new(count)
        } else {
            None
        };
        let opts_ptr = if open { a[2] } else { a[5] };
        let abi = UdpOptionsAbi {
            words: [
                self.load(opts_ptr, 8),
                self.load(opts_ptr + 8, 8),
                self.load(opts_ptr + 16, 8),
                self.load(opts_ptr + 24, 8),
            ],
        };
        let Some((options, _stamp_clock)) = abi.decode() else {
            return Ok(error(op, 8, 22));
        };
        let ceiling = self.host.world.network.ceilings.get(&a[0]).copied();
        if let Some(ceiling) = ceiling
            && !ceiling.permits_udp(
                options.recv_bytes(),
                options.send_bytes(),
                options.busy_poll_us(),
                options.stamps(),
            )
        {
            return Ok(error(op, 1, 0));
        }
        let rules = UdpRules::new(
            self.host.world.network.grants[&a[0]]
                .iter()
                .filter_map(GrantRule::as_address),
            ceiling.map_or(udp::DEFAULT_DSCP, |c| udp::DEFAULT_DSCP & c.allowed_dscp),
            false,
        );
        if !open && let Some(reason) = rules.bind_denial(addr) {
            if reason == BindDenial::MissingRule {
                self.udp_missing_rule(port, AddressDirection::UdpBind, addr);
            }
            return Ok(error(op, 1, 0));
        }
        let payer = t.limits.last().unwrap().clone();
        let count = group.map_or(1, |n| u64::from(n.get()));
        let bytes = options.charge(group) + 8 * count;
        if let Err(available) = self.admit(&payer, bytes) {
            self.record(
                t,
                Cause {
                    kind: "Capacity",
                    message: [bytes, available, 0],
                    site: self.site(t),
                    detail: Default::default(),
                },
            );
            return Err(Stop::Chained);
        }
        let config = Arc::new(Config {
            options,
            rules,
            bound: !open,
            ipv6: addr.is_ipv6(),
            payer: payer.clone(),
            member_bytes: options.charge(None) + 8,
            intake_bytes: if group.is_some() {
                options.charge(None)
            } else {
                0
            },
        });
        let mut words = [0; 11];
        if open {
            words[..8].copy_from_slice(&[
                OPEN,
                a[1],
                options.slots() as u64,
                options.slot_bytes() as u64,
                u64::from(options.recv_bytes()),
                u64::from(options.send_bytes()),
                u64::from(options.busy_poll_us()),
                u64::from(encode_udp_stamps_flags(options.stamps())),
            ]);
        } else {
            words[0] = BIND;
            words[1..5].copy_from_slice(&a[1..5]);
            words[5..8].copy_from_slice(&abi.net_op_words());
            words[8] = 0;
            words[9] = count;
            words[10] = group.map_or(0, |_| a[7]);
        }
        let candidates = if !open && addr.port() == 0 {
            config
                .rules
                .bind_ports(addr)
                .candidates(endpoint[1] ^ endpoint[2])
                .collect()
        } else {
            vec![addr.port()]
        };
        let mut row = Ok(error(op, 4, 0));
        for candidate in candidates {
            if self.host.world.port_grants.get(&a[0]) != Some(&port) {
                row = Err(Stop::Cause("Bounds"));
                break;
            }
            if !open {
                endpoint[3] = u64::from(candidate);
                words[1..5].copy_from_slice(&endpoint);
            }
            let mut call = PortCall::new(t.k, words);
            call.udp = Some(Call::Create {
                config: Arc::clone(&config),
                output: group.map(|_| a[8]),
            });
            row = self.port_request(t, port, call, true, &mut None, None);
            if !matches!(&row, Ok(row) if row[1] == 4) {
                break;
            }
        }
        if !matches!(&row, Ok(row) if row[1] == 0) {
            self.refund(payer, bytes);
        }
        row
    }

    pub(super) fn udp_existing(&mut self, t: &mut Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        let Some((port, id, true)) = self.port_socket(a[0], PORT_UDP) else {
            return Ok(error(op, 1, 0));
        };
        let socket = &self.host.world.udp.sockets[&a[0]];
        if op != HostOp::UdpSend && !socket.receiving {
            return Ok(error(op, 1, 0));
        }
        let config = Arc::clone(&socket.config);
        let mut words = [0; 11];
        words[1] = id;
        let mut fields = Vec::new();
        let mut udp = None;
        let deadline = match op {
            HostOp::UdpRecv | HostOp::UdpTryRecv => {
                let room = self.load(a[1] + 16, 8) - self.load(a[1] + 8, 8);
                let entries = self.load(a[2] + 16, 8) - self.load(a[2] + 8, 8);
                if entries == 0 {
                    return Ok(vec![0; 4]);
                }
                let (entry_steps, byte_steps) = config.options.receive_steps(room, entries);
                self.take_steps(t, entry_steps)?;
                self.take_steps(t, byte_steps)?;
                let blocking = op == HostOp::UdpRecv;
                words[..4].copy_from_slice(&[
                    if blocking { RECV } else { TRY_RECV },
                    id,
                    room,
                    entries,
                ]);
                udp = Some(Call::Receive {
                    config,
                    bytes: a[1],
                    packets: a[2],
                    staged: Vec::new(),
                });
                if blocking { self.until(a, 3) } else { None }
            }
            HostOp::UdpSend => {
                let len = self.load(a[1] + 8, 8);
                let count = self.load(a[2] + 8, 8);
                let data = self.load(a[2], 8);
                self.take_steps(t, udp::send_entry_steps(count))?;
                let packets = (0..count).map(|i| {
                    let at = data + i * TX_SIZE;
                    TxPacket {
                        to: self.udp_addr(at + TX_ADDR),
                        at: self.load(at + 8, 8),
                        len: self.load(at + 16, 8),
                        ecn: self.load(at + TX_FLAGS, 1) as u8,
                        dscp: self.load(at + TX_FLAGS + 1, 1) as u8,
                    }
                });
                let byte_steps =
                    match udp::send_byte_steps(packets.clone(), len, config.ipv6, &config.rules) {
                        Ok(steps) => steps,
                        Err(SendRefusal::Denied) => return Ok(error(op, 1, 0)),
                        Err(SendRefusal::MissingRule(addr)) => {
                            self.udp_missing_rule(port, AddressDirection::UdpSend, addr);
                            return Ok(error(op, 1, 0));
                        }
                        Err(SendRefusal::Oversize(max)) => {
                            return Ok(error(op, 12, u64::from(max)));
                        }
                    };
                let wire = packets.flat_map(encode_tx).collect();
                self.take_steps(
                    t,
                    u64::try_from(byte_steps).expect("a typed UdpTx list fits memory"),
                )?;
                words[..4].copy_from_slice(&[SEND, id, len, count]);
                fields = vec![Vec::new(), self.carrier_bytes(a[1]).to_vec(), wire];
                self.until(a, 3)
            }
            HostOp::UdpLocalAddr => {
                words[0] = LOCAL;
                udp = Some(Call::Local { ipv6: config.ipv6 });
                None
            }
            _ => unreachable!(),
        };
        // Charging steps can yield to a provider whose limit ends in the meantime.
        if self.port_socket(a[0], PORT_UDP) != Some((port, id, true)) {
            return Err(Stop::Cause("Bounds"));
        }
        let mut call = PortCall::new(t.k, words);
        call.fields = fields;
        call.udp = udp;
        let row = self.port_request(t, port, call, true, &mut None, deadline)?;
        if op == HostOp::UdpSend && row[1] == 0 && row[0] != 0 {
            self.host
                .world
                .udp
                .sockets
                .get_mut(&a[0])
                .unwrap()
                .receiving = true;
        }
        Ok(row)
    }

    pub(super) fn udp_fill_packets(&mut self, a: &[u64]) -> Vec<u64> {
        let (port, id) = Self::call_of(a[1]);
        if self
            .host
            .world
            .port_grants
            .get(&(a[0] - SERVED_BASE + PORT_GRANT))
            != Some(&port)
        {
            return vec![0; 4];
        }
        let cell = &mut self.host.world.cells[port];
        let VirtualCell::Port {
            calls, room, used, ..
        } = cell
        else {
            unreachable!()
        };
        let call = &calls[&id];
        let Some(Call::Receive { staged, .. }) = &call.udp else {
            return vec![0; 4];
        };
        if call.finished || call.answer.is_some() {
            return vec![0; 4];
        }
        let available = *room - *used;
        let count = (call.words[3] - staged.len() as u64).min(self.load(a[2] + 8, 8));
        let needed = packet_charge(count);
        if needed > available {
            return vec![needed, 1, 0, available];
        }
        let data = self.load(a[2], 8);
        let records = (0..count)
            .map(|i| {
                let at = data + i * PACKET_SIZE;
                let ns = self.load(at + PACKET_STAMP, 8);
                let dom_or_none = self.load(at + PACKET_STAMP + 8, 1) as u8;
                let qual = self.load(at + PACKET_STAMP + 9, 1) as u8;
                let stamp = if dom_or_none == 2 {
                    None
                } else {
                    TimestampDomain::from_tag(dom_or_none)
                        .zip(StampQuality::from_tag(qual))
                        .map(|(domain, quality)| RxStamp {
                            domain,
                            quality,
                            ns,
                        })
                };
                Packet {
                    peer: self.udp_addr(at + PACKET_ADDR),
                    len: self.load(at + PACKET_W0, 8),
                    appended: self.load(at + PACKET_W1, 8),
                    ecn: self.load(at + PACKET_FLAGS, 1) as u8,
                    stamp,
                }
            })
            .collect::<Vec<_>>();
        let (calls, _, used, ..) = self.host.world.cells[port].port();
        let Some(Call::Receive { staged, .. }) = &mut calls.get_mut(&id).unwrap().udp else {
            unreachable!()
        };
        staged.extend(records);
        *used += needed;
        vec![count, 0, 0, 0]
    }

    pub(super) fn udp_reply(&mut self, port: usize, id: u64, tag: u64, w: &[u64]) -> X<Vec<u64>> {
        let reply = self.udp_answer(port, id, tag, w);
        let op = self.host.world.cells[port].port().0[&id].words[0];
        let (row, result) = match reply {
            Some(Ok(row)) => (row, Ok(vec![0; 4])),
            Some(Err(capacity)) => (
                port_outcome(Vocab::Net, op, port_closed(Vocab::Net, op)),
                Ok(capacity),
            ),
            None => (
                port_outcome(Vocab::Net, op, port_closed(Vocab::Net, op)),
                Err(Stop::Cause("Fail")),
            ),
        };
        if op == RECV && tag == PACKETS && row[0] == 0 && row[1] == 0 {
            let cell = &mut self.host.world.cells[port];
            cell.free_staged(id);
            let (calls, _, _, next, _) = cell.port();
            let call = calls.get_mut(&id).unwrap();
            call.taken = false;
            call.requeued_at = Some(*next);
            *next += 1;
            let VirtualCell::Port { servers, .. } = cell else {
                unreachable!()
            };
            for task in servers.iter().map(|&(task, _)| task).collect::<Vec<_>>() {
                self.ready_provider(task);
            }
        } else if let Some(caller) = self.host.world.cells[port].settle(id, row) {
            self.ready_provider(caller);
        }
        result
    }

    fn udp_answer(
        &mut self,
        port: usize,
        id: u64,
        tag: u64,
        w: &[u64],
    ) -> Option<Result<Vec<u64>, Vec<u64>>> {
        let (calls, handles, ..) = self.host.world.cells[port].port();
        let call = &calls[&id];
        let op = call.words[0];
        let mut row = port_outcome(Vocab::Net, op, [0; 5]);
        match (op, tag) {
            (_, 1)
                if ((1..=8).contains(&w[0]) && (w[0] == 8 || w[1] == 0))
                    || (op == SEND && w[0] == 12 && w[1] == 0) =>
            {
                row[1] = w[0];
                row[2] = u64::from(u32::try_from(w[1]).ok()?);
            }
            (OPEN | BIND, SOCKETS) => {
                let Some(Call::Create { config, output }) = &call.udp else {
                    unreachable!()
                };
                let addr = socket_addr(&w[1..5])?;
                let first = w[0];
                let count = if op == OPEN { 1 } else { call.words[9] };
                let last = first.checked_add(count - 1)?;
                let endpoint_ok = if op == OPEN {
                    addr.is_ipv6() == config.ipv6 && addr.ip().is_unspecified() && addr.port() == 0
                } else {
                    w[1..4] == call.words[1..4]
                        && w[4] != 0
                        && (call.words[4] == 0 || w[4] == call.words[4])
                };
                if !endpoint_ok
                    || first == 0
                    || count != w[5]
                    || handles.range(first..=last).next().is_some()
                {
                    return None;
                }
                let config = Arc::clone(config);
                let output = *output;
                row[0] = match self.udp_install(port, first..=last, config, output) {
                    Ok(key) => key,
                    Err(problem) => return Some(Err(problem)),
                };
                if op == BIND {
                    row[4..].copy_from_slice(&w[1..5]);
                }
            }
            (LOCAL, 16) => {
                let actual = socket_addr(&w[1..5])?;
                let Some(Call::Local { ipv6 }) = call.udp else {
                    unreachable!()
                };
                if actual.port() == 0 || actual.is_ipv6() != ipv6 {
                    return None;
                }
                row[4..].copy_from_slice(&w[1..5]);
            }
            (SEND, 3) if w[0] <= call.words[3] => row[0] = w[0],
            (RECV | TRY_RECV, PACKETS) => {
                let Some(Call::Receive {
                    config,
                    bytes,
                    packets,
                    staged,
                }) = &call.udp
                else {
                    unreachable!()
                };
                if op == TRY_RECV && w[0] == 0 && staged.is_empty() && call.staged.is_empty() {
                    return Some(Ok(row));
                }
                if w[0] != staged.len() as u64
                    || !udp::valid_receive(
                        config.ipv6,
                        None,
                        config.options.payload_room(),
                        call.words[2],
                        call.words[3],
                        staged,
                        call.staged.len(),
                    )
                {
                    return None;
                }
                let config = Arc::clone(config);
                let records = staged.clone();
                let payload = call.staged.clone();
                let bytes = *bytes;
                let packets = *packets;
                row[0] = self.udp_deliver(&config, bytes, packets, &records, &payload);
            }
            _ => return None,
        }
        Some(Ok(row))
    }

    fn udp_install(
        &mut self,
        port: usize,
        ids: std::ops::RangeInclusive<u64>,
        config: Arc<Config>,
        output: Option<u64>,
    ) -> Result<u64, Vec<u64>> {
        let VirtualCell::Port {
            room,
            used,
            handles,
            ..
        } = &mut self.host.world.cells[port]
        else {
            unreachable!()
        };
        let needed = HANDLE_ROOM * (ids.end() - ids.start() + 1);
        let available = *room - *used;
        if needed > available {
            return Err(vec![needed, 1, 0, available]);
        }
        *used += needed;
        let first = self.host.world.next_port_key;
        let intake = (config.intake_bytes != 0)
            .then(|| Arc::new((config.payer.clone(), config.intake_bytes)));
        for id in ids {
            let key = port_slots::next_socket_key(&mut self.host.world.next_port_key);
            handles.insert(id, PortHandle::new(PORT_UDP));
            self.host.world.port_keys.insert(key, (port, id, 0));
            self.host.world.udp.sockets.insert(
                key,
                Socket {
                    receiving: config.bound,
                    config: Arc::clone(&config),
                    intake: intake.clone(),
                },
            );
        }
        if let Some(output) = output {
            let data = self.load(output, 8);
            let len = self.load(output + 8, 8);
            let count = self.host.world.next_port_key - first;
            for (index, sequence) in (first..self.host.world.next_port_key).enumerate() {
                self.store(
                    data + (len + index as u64) * 8,
                    8,
                    PORT_KEYS | (sequence << 2),
                );
            }
            self.store(output + 8, 8, len + count);
        }
        Ok(PORT_KEYS | (first << 2))
    }

    fn udp_deliver(
        &mut self,
        config: &Config,
        bytes: u64,
        packets: u64,
        records: &[Packet],
        mut payload: &[u8],
    ) -> u64 {
        let data = self.load(bytes, 8);
        let mut at = self.load(bytes + 8, 8);
        let array = self.load(packets, 8);
        let len = self.load(packets + 8, 8);
        let mut count = 0;
        for packet in records {
            let (body, rest) = payload.split_at(packet.appended as usize);
            payload = rest;
            if !config.bound && !config.rules.permits_ingress(packet.peer, || 1) {
                continue;
            }
            if !body.is_empty() {
                self.put(data + at, body);
            }
            let entry = array + (len + count) * PACKET_SIZE;
            self.store(entry, 1, 0);
            match packet.stamp {
                None => {
                    self.store(entry + PACKET_STAMP, 8, 0);
                    self.store(entry + PACKET_STAMP + 8, 1, 2);
                    self.store(entry + PACKET_STAMP + 9, 1, 0);
                }
                Some(stamp) => {
                    self.store(entry + PACKET_STAMP, 8, stamp.ns);
                    self.store(entry + PACKET_STAMP + 8, 1, stamp.domain as u64);
                    self.store(entry + PACKET_STAMP + 9, 1, stamp.quality as u64);
                }
            }
            self.store(entry + PACKET_W0, 8, at);
            self.store(entry + PACKET_W1, 8, packet.len);
            self.put(
                entry + PACKET_ADDR,
                &Ip::from(packet.peer.ip()).layout_bytes(),
            );
            self.store(
                entry + PACKET_ADDR + Ip::SIZE as u64,
                2,
                u64::from(packet.peer.port()),
            );
            self.store(
                entry + PACKET_FLAGS,
                1,
                u64::from(packet.len > packet.appended),
            );
            self.store(entry + PACKET_FLAGS + 1, 1, u64::from(packet.ecn));
            at += packet.appended;
            count += 1;
        }
        self.store(bytes + 8, 8, at);
        self.store(packets + 8, 8, len + count);
        count
    }
}

fn encode_tx(packet: TxPacket) -> [u8; 36] {
    let mut bytes = [0; 36];
    match packet.to.ip() {
        IpAddr::V4(ip) => bytes[9..17].copy_from_slice(&u64::from(u32::from(ip)).to_le_bytes()),
        IpAddr::V6(ip) => {
            bytes[0] = 1;
            let bits = u128::from(ip);
            bytes[1..9].copy_from_slice(&((bits >> 64) as u64).to_le_bytes());
            bytes[9..17].copy_from_slice(&(bits as u64).to_le_bytes());
        }
    }
    bytes[17..19].copy_from_slice(&packet.to.port().to_le_bytes());
    bytes[19..27].copy_from_slice(&packet.at.to_le_bytes());
    bytes[27..35].copy_from_slice(&packet.len.to_le_bytes());
    bytes[35] = packet.class();
    bytes
}
