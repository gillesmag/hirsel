use super::*;
use hirsel_core_net::{AddressDirection, GrantRule};

#[derive(Default)]
pub struct Network {
    pub grants: BTreeMap<u64, Vec<hirsel_core_net::GrantRule>>,
    pub ceilings: BTreeMap<u64, hirsel_core_net::tcp_options::SocketCeiling>,
    pub socket_ceilings: BTreeMap<u64, hirsel_core_net::tcp_options::SocketCeiling>,
    pub sockets: hirsel_rt_reactor::Sockets,
}
pub fn run_network_into(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    network: Network,
    remaining: &mut Network,
) -> Report {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            network: Some(network),
            network_out: Some(remaining),
            ..WorldInput::default()
        },
    )
    .0
}

#[derive(Clone, Default)]
pub(super) struct HelloRecord {
    pub(super) name: Vec<u8>,
    pub(super) offers: Vec<Vec<u8>>,
}

pub(super) fn served_hello(staged: &[u8], n: u64) -> Option<HelloRecord> {
    let (name, offers) = staged.split_at_checked(usize::try_from(n).ok()?)?;
    let offers = hirsel_core_net::tls::alpn_offers(offers)?;
    hirsel_core_net::tls::hello_name(name).then(|| HelloRecord {
        name: name.to_vec(),
        offers: offers.into_iter().map(<[u8]>::to_vec).collect(),
    })
}

pub(super) struct ClientCheck {
    rules: Vec<hirsel_core_net::TlsRule>,
    port: u16,
    pin: hirsel_core_net::TlsTrust,
    identity: hirsel_core_net::tls::ClientIdentity,
}

impl ClientCheck {
    pub(super) fn delivered_name(&self, name: &[u8]) -> Option<hirsel_core_net::Name> {
        let name = self.identity.delivered_name(name)?;
        self.rules
            .iter()
            .any(|rule| rule.permits(&name, self.port, self.pin))
            .then_some(name)
    }
}

impl Machine<'_> {
    pub(super) fn public_only(&self, a: &[u64]) -> bool {
        self.host
            .world
            .network
            .grants
            .get(&a[0])
            .is_some_and(|rules| {
                let rules = rules.iter().filter_map(|rule| match rule {
                    hirsel_core_net::GrantRule::Address(rule) => Some(*rule),
                    _ => None,
                });
                hirsel_core_net::public_only(rules, a[1] as u8, a[2], a[3], a[4] as u16)
            })
    }

    pub(super) fn own_address(&mut self, public: bool, port: usize, row: Vec<u64>) -> Vec<u64> {
        if public && row[1] == 1 {
            *self.host.world.own_address.entry(Some(port)).or_default() += 1;
        }
        row
    }

    pub(super) fn net_permits_connect(&self, a: &[u64]) -> bool {
        self.host
            .world
            .network
            .grants
            .get(&a[0])
            .is_some_and(|rules| {
                rules.iter().filter_map(GrantRule::as_address).any(|rule| {
                    rule.permits(
                        AddressDirection::Connect,
                        a[1] as u8,
                        a[2],
                        a[3],
                        a[4] as u16,
                    )
                })
            })
    }

    pub(super) fn host_list_view(&mut self, items: &[Vec<u8>]) -> u64 {
        let elements = self.block(24 * items.len() as u64, None, 0, None);
        for (i, item) in items.iter().enumerate() {
            let element = self.host_view(item);
            let at = elements + 24 * i as u64;
            self.store(at, 8, self.load(element, 8));
            self.store(at + 8, 8, item.len() as u64);
        }
        self.mem[split(elements).0].fixed = true;
        let carrier = self.block(24, None, 0, None);
        self.store(carrier, 8, elements);
        self.store(carrier + 8, 8, items.len() as u64);
        self.store(carrier + 16, 8, items.len() as u64);
        self.mem[split(carrier).0].fixed = true;
        carrier
    }

    pub(super) fn net_call(
        &mut self,
        t: &Task,
        op: HostOp,
        c: usize,
        id: u64,
        live: bool,
        a: &[u64],
    ) -> X<Vec<u64>> {
        self.check_cancel(t)?;
        let served_exec = matches!(
            self.host.world.cells[c],
            VirtualCell::Port {
                vocab: Vocab::Exec,
                ..
            }
        );
        let public = op == HostOp::Connect && self.public_only(a);
        let (words, fields, out): (Vec<u64>, Vec<Vec<u8>>, Option<u64>) = match op {
            HostOp::Connect => (vec![0, a[1], a[2], a[3], a[4], public.into()], vec![], None),
            HostOp::Listen => (
                vec![2, a[1], a[2], a[3], a[4], a[5], 0, 0, id],
                vec![],
                None,
            ),
            HostOp::Accept => (vec![3, id], vec![], None),
            HostOp::LocalAddr => (vec![NET_LOCAL_ADDR, id], vec![], None),
            HostOp::PeerAddr => (vec![NET_PEER_ADDR, id], vec![], None),
            HostOp::Resolve => {
                let name = self.carrier_bytes(a[1]).to_vec();
                let (_, _, len, cap) = self.carrier(a[2]);
                let room = cap
                    .saturating_sub(len)
                    .saturating_mul(hirsel_core_net::IP_RECORD_LEN as u64);
                (vec![1, name.len() as u64, room], vec![name], Some(a[2]))
            }
            HostOp::RecvBounded => {
                let (_, _, len, cap) = self.carrier(a[1]);
                let room = cap.saturating_sub(len);
                let (tag, room) = if served_exec {
                    (exec::RECV, room)
                } else {
                    (4, room.min(a[2]))
                };
                (vec![tag, id, room, a[2]], vec![], Some(a[1]))
            }
            HostOp::RecvReady => (vec![NET_READY, id], vec![], None),
            HostOp::SendPair => {
                let prefix = self.carrier(a[1]).0;
                let tail = self.carrier(a[2]).0;
                (
                    vec![
                        if served_exec { exec::SEND } else { 5 },
                        id,
                        prefix.len() as u64,
                        tail.len() as u64,
                    ],
                    vec![vec![], prefix, tail],
                    None,
                )
            }
            _ => unreachable!("a TCP operation"),
        };
        let mut w = [0; 9];
        w[..words.len()].copy_from_slice(&words);
        let deadline = match op {
            HostOp::Connect => self.until(a, 5),
            HostOp::Accept | HostOp::RecvReady => self.until(a, 1),
            HostOp::Resolve | HostOp::RecvBounded | HostOp::SendPair => self.until(a, 3),
            _ => None,
        };
        let row = self.port_call_with(t, c, w, fields, out, live, &mut None, deadline);
        row.map(|row| {
            self.own_address(
                public && self.host.world.port_grants.get(&a[0]) == Some(&c),
                c,
                row,
            )
        })
    }

    pub(super) fn network_host(&mut self, t: &Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        match op {
            HostOp::Connect | HostOp::Listen => {
                if let Some(rules) = self.host.world.network.grants.get(&a[0]) {
                    let denial = hirsel_core_net::address_denial(
                        rules.iter().filter_map(GrantRule::as_address),
                        if op == HostOp::Listen {
                            AddressDirection::Listen
                        } else {
                            AddressDirection::Connect
                        },
                        a[1] as u8,
                        a[2],
                        a[3],
                        a[4] as u16,
                    );
                    if let Some(tag) = denial {
                        let rules = rules.iter().filter_map(GrantRule::as_address);
                        if op == HostOp::Connect
                            && hirsel_core_net::not_public(
                                rules,
                                AddressDirection::Connect,
                                a[1] as u8,
                                a[2],
                                a[3],
                                a[4] as u16,
                            )
                        {
                            let provider = self.host.world.port_grants.get(&a[0]).copied();
                            *self.host.world.not_public.entry(provider).or_default() += 1;
                        } else {
                            let provider = self.host.world.port_grants.get(&a[0]).copied();
                            let (count, last) =
                                self.host.world.missing_rule.entry(provider).or_default();
                            *count += 1;
                            *last = [
                                if op == HostOp::Listen { 2 } else { 1 },
                                a[1],
                                a[2],
                                a[3],
                                a[4],
                            ];
                        }
                        let mut row = vec![0, u64::from(tag), 0, 0];
                        if op == HostOp::Listen {
                            row.extend([0; 4]);
                        }
                        return Ok(row);
                    }
                    let ceiling = self.host.world.network.ceilings.get(&a[0]).copied();
                    if let Some(&c) = self.host.world.port_grants.get(&a[0]) {
                        let row = if op == HostOp::Listen && a[4] == 0 {
                            let candidates = hirsel_core_net::listen_ports(
                                rules.iter().filter_map(GrantRule::as_address),
                                a[1] as u8,
                                a[2],
                                a[3],
                            );
                            let mut args = a.to_vec();
                            let mut out = vec![0, 4, 0, 0, 0, 0, 0, 0];
                            for port in candidates.candidates(a[2] ^ a[3]) {
                                args[4] = u64::from(port);
                                let row =
                                    self.net_call(t, op, c, u64::from(port != 0), true, &args)?;
                                if row[1] != 4 {
                                    out = row;
                                    break;
                                }
                            }
                            out
                        } else {
                            self.net_call(t, op, c, 0, true, a)?
                        };
                        if row[1] == 0
                            && let Some(ceiling) = ceiling
                        {
                            self.host
                                .world
                                .network
                                .socket_ceilings
                                .insert(row[0] & !3, ceiling);
                        }
                        return Ok(row);
                    }
                }
            }
            HostOp::LocalAddr | HostOp::PeerAddr => {
                let socket = self.port_socket(a[0], PORT_SOCKET);
                let addressable =
                    if op == HostOp::LocalAddr && socket.is_some_and(|(_, _, live)| !live) {
                        self.port_socket(a[0], 4)
                    } else {
                        socket
                    };
                if let Some((c, id, live)) = addressable {
                    return self.net_call(t, op, c, id, live, a);
                }
            }
            HostOp::Accept | HostOp::RecvBounded | HostOp::RecvReady | HostOp::SendPair => {
                let stream = op != HostOp::Accept;
                let kind = if stream { PORT_SOCKET } else { 4 };
                let original = self.port_socket(a[0], kind);
                let socket = if stream && original.is_some_and(|(_, _, live)| !live) {
                    self.port_socket(a[0], PORT_UNIX_SOCKET)
                } else {
                    original
                };
                if let Some((c, id, mut live)) = socket {
                    if stream
                        && matches!(
                            self.host.world.cells[c],
                            VirtualCell::Port {
                                vocab: Vocab::Exec,
                                ..
                            }
                        )
                    {
                        let kind = if op == HostOp::SendPair {
                            PORT_PIPE_WRITE
                        } else {
                            PORT_PIPE_READ
                        };
                        (_, _, live) = self.port_socket(a[0], kind).unwrap();
                        if op == HostOp::RecvReady {
                            self.check_cancel(t)?;
                            return Ok(vec![0, 0, 0, 0]);
                        }
                    }
                    let row = self.net_call(t, op, c, id, live, a)?;
                    if op == HostOp::Accept
                        && row[1] == 0
                        && let Some(&ceiling) =
                            self.host.world.network.socket_ceilings.get(&(a[0] & !3))
                    {
                        self.host
                            .world
                            .network
                            .socket_ceilings
                            .insert(row[0] & !3, ceiling);
                    }
                    return Ok(row);
                }
            }
            _ => unreachable!(),
        }
        let mut denied = vec![0, 1, 0, 0];
        if matches!(
            op,
            HostOp::Listen | HostOp::Accept | HostOp::LocalAddr | HostOp::PeerAddr
        ) {
            denied.extend([0; 4]);
        }
        Ok(denied)
    }

    fn tls_offer(&self, a: &[u64], port: u16) -> Result<Vec<Vec<u8>>, (u64, u64)> {
        use hirsel_core_net::{GrantRule, tls};
        let name = tls::verification_name(self.carrier_bytes(a[2])).ok_or((9, 1))?;
        let len = self.load(a[5] + 8, 8);
        let limit = tls::DEFAULT_ALPN_COUNT;
        if len > limit as u64 {
            return Err((9, 2));
        }
        let data = self.load(a[5], 8);
        let protocols: Vec<_> = (0..len)
            .map(|i| self.carrier_bytes(data + i * 24))
            .collect();
        if !tls::valid_protocols(&protocols, limit) {
            return Err((9, 2));
        }
        let pem = if a[3] == 1 {
            self.carrier_bytes(a[4])
        } else {
            &[]
        };
        let (trust, _) = tls::trust(a[3] as u8, pem).ok_or((9, 3))?;
        let allowed = self
            .host
            .world
            .network
            .grants
            .get(&a[0])
            .is_some_and(|rules| {
                rules.iter().any(
                    |rule| matches!(rule, GrantRule::Tls(rule) if rule.permits(&name, port, trust)),
                )
            });
        if !allowed {
            return Err((1, 0));
        }
        Ok(protocols.into_iter().map(<[u8]>::to_vec).collect())
    }

    pub(super) fn tls_connect(&mut self, t: &Task, a: &[u64], presenting: bool) -> X<Vec<u64>> {
        let (a, present) = if presenting {
            ([&a[..5], &a[7..]].concat(), Some((a[5], a[6])))
        } else {
            (a.to_vec(), None)
        };
        let key = a[1];
        let served = self.host.world.port_grants.get(&a[0]).copied();
        if let Some(&(c, _, peer)) = self.host.world.port_keys.get(&(key & !3)) {
            return self.port_tls(t, &a, c, peer, served, present);
        }
        self.host.world.network.sockets.release(key);
        Ok(vec![0, 1, 0, 0, 0, 0, 0, 0])
    }

    pub(super) fn tls_hello(&mut self, t: &Task, a: &[u64]) -> X<Vec<u64>> {
        let key = a[0];
        let Some((c, id, true)) = self.port_socket(key, PORT_SOCKET).filter(|&(c, id, _)| {
            let VirtualCell::Port { handles, .. } = &self.host.world.cells[c] else {
                unreachable!()
            };
            handles.get(&id).is_some_and(|h| h.accepted.is_some())
        }) else {
            self.socket_drop(key);
            return Ok(vec![0, 1, 0, 0]);
        };
        let mut w = [0; 9];
        w[..3].copy_from_slice(&[NET_HELLO, id, hirsel_core_net::tls::HELLO_ROOM]);
        let row = match self.check_cancel(t).and_then(|()| {
            let deadline = self.until(a, 1);
            self.port_call_with(t, c, w, vec![], None, true, &mut None, deadline)
        }) {
            Ok(row) => row,
            Err(stop) => {
                self.socket_drop(key);
                return Err(stop);
            }
        };
        let hello = self.host.world.hello_names.remove(&t.k);
        if row[1] != 0 {
            self.socket_drop(key);
            return Ok(row);
        }
        self.host
            .world
            .tls_hellos
            .insert(key, hello.unwrap_or_default());
        Ok(vec![key, 0, 0, 0])
    }

    pub(super) fn tls_accept(&mut self, t: &Task, a: &[u64], op: HostOp) -> X<Vec<u64>> {
        use hirsel_core_net::{GrantRule, SecretUse, tls};
        let verified = op == HostOp::TlsAcceptVerified;
        let tickets = op == HostOp::TlsAcceptWithTickets;
        let at = usize::from(verified);
        let (key, chain, secret) = (a[at], a[at + 1], a[at + 2]);
        let (alpn, until) = if verified {
            (a[7], 8)
        } else {
            (a[3], 4 + usize::from(tickets))
        };
        let words = if verified { 8 } else { 4 };
        let failed = |s: &mut Self, tag: u64, code: u64| {
            s.socket_drop(key);
            let mut row = vec![0; words];
            row[1..3].copy_from_slice(&[tag, code]);
            Ok(row)
        };
        let hello = self.host.world.tls_hellos.remove(&key).is_some();
        let Some((c, id, true)) = self.port_socket(key, PORT_SOCKET).filter(|_| hello) else {
            return failed(self, 1, 0);
        };
        if !self
            .secret(secret)
            .is_some_and(|key| key.policy.uses().permits(SecretUse::TLS_SERVE))
        {
            return failed(self, 1, 0);
        }
        if tickets {
            let data = self.load(a[4], 8);
            for i in 0..self.load(a[4] + 8, 8) {
                let key = self.secret(self.load(data + i * 16, 8)).unwrap();
                if !key.opaque || !key.policy.uses().permits(SecretUse::TLS_TICKET) {
                    return failed(self, 1, 0);
                }
                if key.bytes.len() != 32 {
                    return failed(self, 9, 8);
                }
            }
        }
        let mut check = None;
        if verified {
            if self.host.world.port_grants.get(&a[0]) != Some(&c) {
                return failed(self, 1, 0);
            }
            let Some((pin, Some(_))) = tls::trust(1, self.carrier_bytes(a[4])) else {
                return failed(self, 9, 3);
            };
            let VirtualCell::Port { handles, .. } = &self.host.world.cells[c] else {
                unreachable!()
            };
            let port = handles[&id].accepted.unwrap_or(0);
            let rules: Vec<_> = self
                .host
                .world
                .network
                .grants
                .get(&a[0])
                .into_iter()
                .flatten()
                .filter_map(|rule| match rule {
                    GrantRule::TlsClient(rule) if rule.holds(port, pin) => Some(rule.clone()),
                    _ => None,
                })
                .collect();
            if rules.is_empty() {
                return failed(self, 1, 0);
            }
            let Some(identity) =
                tls::ClientIdentity::from_operands(a[5] as u8, self.carrier_bytes(a[6]))
            else {
                return failed(self, 9, 1);
            };
            check = Some(ClientCheck {
                rules,
                port,
                pin,
                identity,
            });
        }
        let list = |s: &Self, carrier: u64| -> Vec<Vec<u8>> {
            let (data, len) = (s.load(carrier, 8), s.load(carrier + 8, 8));
            (0..len)
                .map(|i| s.carrier_bytes(data + i * 24).to_vec())
                .collect()
        };
        let entries = list(self, chain);
        if !tls::valid_chain(&entries) {
            return failed(self, 9, 7);
        }
        let protocols = list(self, alpn);
        if !tls::valid_protocols(&protocols, tls::DEFAULT_ALPN_COUNT) {
            return failed(self, 9, 2);
        }
        let packed = pack_chain(&entries);
        let wire: Vec<u8> = protocols
            .iter()
            .flat_map(|p| std::iter::once(p.len() as u8).chain(p.iter().copied()))
            .collect();
        let mut w = [0; 9];
        let mut fields = vec![vec![], packed, wire];
        if let Some(check) = check {
            let roots = self.carrier_bytes(a[4]).to_vec();
            let expected = check.identity.expected_text().into_bytes();
            w[..6].copy_from_slice(&[
                NET_VERIFY,
                id,
                fields[1].len() as u64,
                fields[2].len() as u64,
                roots.len() as u64,
                253,
            ]);
            fields.push(roots);
            w[7] = expected.len() as u64;
            fields.push(expected);
            self.host.world.client_checks.insert(t.k, check);
        } else {
            w[..4].copy_from_slice(&[
                NET_SERVE,
                id,
                fields[1].len() as u64,
                fields[2].len() as u64,
            ]);
        }
        let requested = if tickets { 0 } else { a[until + 3] };
        w[6] = requested;
        let row = self.check_cancel(t).and_then(|()| {
            let deadline = self.until(a, until);
            self.port_call_with(t, c, w, fields, None, true, &mut None, deadline)
        });
        self.host.world.client_checks.remove(&t.k);
        let name = self.host.world.verified_names.remove(&t.k);
        let row = match row {
            Ok(row) => row,
            Err(stop) => {
                self.socket_drop(key);
                return Err(stop);
            }
        };
        if row[1] != 0 {
            return failed(self, row[1], row[2]);
        }
        if requested != 0 {
            self.store(a[until + 4], 8, row[words]);
        }
        self.port_socket_part(key, true);
        self.host
            .world
            .tls_writes
            .insert(key & !3, (name, false, Default::default()));
        if verified {
            return Ok([&[key, 0, 0, row[3]], &row[4..8]].concat());
        }
        Ok(vec![key, 0, 0, row[3]])
    }

    pub(super) fn tls_verified_name(&mut self, w: u64) -> Vec<u64> {
        let name = self
            .host
            .world
            .tls_writes
            .get(&(w & !3))
            .and_then(|(name, ..)| name.as_ref())
            .map(|name| name.text().into_bytes())
            .unwrap_or_default();
        vec![self.host_view(&name), 0, 0, 0]
    }

    fn port_tls(
        &mut self,
        t: &Task,
        a: &[u64],
        c: usize,
        peer: u16,
        served: Option<usize>,
        present: Option<(u64, u64)>,
    ) -> X<Vec<u64>> {
        let key = a[1];
        let failed = |s: &mut Self, tag: u64, code: u64| {
            s.port_socket_part(key, false);
            Ok(vec![0, tag, code, 0, 0, 0, 0, 0])
        };
        let Some((_, id, true)) = self.port_socket(key, PORT_SOCKET) else {
            return failed(self, 1, 0);
        };
        let VirtualCell::Port { handles, .. } = &self.host.world.cells[c] else {
            unreachable!()
        };
        if served != Some(c) || !handles[&id].client_socket {
            return failed(self, 1, 0);
        }
        let offered = match self.tls_offer(a, peer) {
            Ok(offered) => offered,
            Err((tag, code)) => return failed(self, tag, code),
        };
        let name = hirsel_core_net::tls::verification_name(self.carrier_bytes(a[2])).unwrap();
        let mut packed = None;
        if let Some((chain, secret)) = present {
            if !self
                .secret(secret)
                .is_some_and(|key| key.policy.client().iter().any(|p| p.covers(&name)))
            {
                return failed(self, 1, 0);
            }
            let (data, len) = (self.load(chain, 8), self.load(chain + 8, 8));
            let entries: Vec<_> = (0..len)
                .map(|i| self.carrier_bytes(data + i * 24))
                .collect();
            if !hirsel_core_net::tls::valid_chain(&entries) {
                return failed(self, 9, 7);
            }
            packed = Some(pack_chain(&entries));
        }
        let canonical = match &name {
            hirsel_core_net::Name::Dns(name) => name.as_bytes().to_vec(),
            hirsel_core_net::Name::Ip(ip) => ip.to_string().into_bytes(),
        };
        let wire: Vec<u8> = offered
            .iter()
            .flat_map(|p| std::iter::once(p.len() as u8).chain(p.iter().copied()))
            .collect();
        let mut w = [0; 9];
        w[..6].copy_from_slice(&[
            if packed.is_some() { NET_PRESENT } else { 6 },
            id,
            canonical.len() as u64,
            wire.len() as u64,
            u64::from(a[3] == 0),
            packed.as_ref().map_or(0, |p| p.len() as u64),
        ]);
        w[6] = a[9];
        let row = match self.check_cancel(t).and_then(|()| {
            let deadline = self.until(a, 6);
            let mut fields = vec![vec![], canonical, wire];
            fields.extend(packed.map(|p| [vec![], p]).into_iter().flatten());
            self.port_call_with(t, c, w, fields, None, true, &mut None, deadline)
        }) {
            Ok(row) => row,
            Err(stop) => {
                self.port_socket_part(key, false);
                return Err(stop);
            }
        };
        if row[1] != 0 {
            return failed(self, row[1], row[2]);
        }
        if a[9] != 0 {
            self.store(a[10], 8, row[8]);
        }
        self.port_socket_part(key, true);
        self.host
            .world
            .tls_writes
            .insert(key & !3, (Some(name), false, Default::default()));
        Ok([&[key, 0, 0], &row[3..8]].concat())
    }
}

fn pack_chain(entries: &[impl AsRef<[u8]>]) -> Vec<u8> {
    entries
        .iter()
        .flat_map(|der| {
            let der = der.as_ref();
            (der.len() as u32)
                .to_le_bytes()
                .into_iter()
                .chain(der.iter().copied())
        })
        .collect()
}
