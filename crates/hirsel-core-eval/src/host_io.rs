use super::*;

pub fn run_stdio(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    stdin: &[u8],
    env: Option<hirsel_core_net::EnvSnapshot>,
) -> Report {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            stdin,
            env,
            ..WorldInput::default()
        },
    )
    .0
}

impl Machine<'_> {
    pub(super) fn carrier(&self, c: u64) -> (Vec<u8>, u64, u64, u64) {
        let (data, len, cap) = (self.load(c, 8), self.load(c + 8, 8), self.load(c + 16, 8));
        let bytes = match len {
            0 => Vec::new(),
            n => self.get(data, n as usize).to_vec(),
        };
        (bytes, data, len, cap)
    }
    pub(super) fn host_view(&mut self, bytes: &[u8]) -> u64 {
        let len = bytes.len() as u64;
        let data = self.block(len, None, 0, None);
        self.mem[split(data).0].bytes.copy_from_slice(bytes);
        let carrier = self.block(24, None, 0, None);
        self.store(carrier, 8, data);
        self.store(carrier + 8, 8, len);
        self.mem[split(data).0].fixed = true;
        self.mem[split(carrier).0].fixed = true;
        carrier
    }

    pub(super) fn env(&mut self, t: &Task, op: HostOp, a: &[u64]) -> Vec<u64> {
        use hirsel_core_net::EnvPatterns;
        let patterns = self.host.world.env_patterns.get(a[0] as usize);
        let covered = |name: &str| patterns.is_some_and(|p| p.covers(name));
        let mut rows = self
            .host
            .world
            .env_entries
            .iter()
            .filter(|row| covered(&row.0));
        let ok = |value| vec![value, 0, 0, 0];
        let error = |tag| vec![0, tag, 0, 0];
        match op {
            HostOp::EnvLen => ok(rows.count() as u64),
            HostOp::EnvName => ok(rows.nth(a[1] as usize).map_or(0, |row| row.1)),
            HostOp::EnvGet => {
                let name = std::str::from_utf8(self.carrier_bytes(a[1])).unwrap();
                if !covered(name) {
                    return error(1);
                }
                match self
                    .host
                    .world
                    .env_entries
                    .binary_search_by(|row| row.0.as_str().cmp(name))
                {
                    Ok(i) => self.host.world.env_entries[i]
                        .2
                        .map_or_else(|| error(2), ok),
                    Err(_) => ok(0),
                }
            }
            HostOp::EnvNarrow => {
                let text = std::str::from_utf8(self.carrier_bytes(a[1])).unwrap();
                let Some(filter) = EnvPatterns::parse(text) else {
                    return error(1);
                };
                let result = patterns.map_or_else(EnvPatterns::default, |p| p.intersect(&filter));
                let charge = result.charge();
                let payer = t.limits.last().unwrap();
                let requested = charge.unwrap_or(u64::MAX);
                if let Err(available) = self.admit_charge(payer, requested, charge.is_none()) {
                    return vec![requested, 2, 0, available];
                }
                let key = self.host.world.env_patterns.len() as u64;
                self.host.world.env_patterns.push(result);
                self.host
                    .world
                    .grant_charges
                    .push((payer.clone(), requested));
                ok(key)
            }
            _ => unreachable!(),
        }
    }

    pub(super) fn carrier_bytes(&self, carrier: u64) -> &[u8] {
        let len = self.load(carrier + 8, 8);
        if len == 0 {
            &[]
        } else {
            self.get(self.load(carrier, 8), len as usize)
        }
    }
    pub(super) fn deny_describe_capability(&self) {
        if self
            .host
            .world
            .launch
            .as_ref()
            .is_some_and(|launch| launch.is_describe())
        {
            std::panic::resume_unwind(Box::new(RunStop("DescribeCapability")));
        }
    }
    pub(super) fn port_socket(&self, key: u64, kind: u8) -> Option<(usize, u64, bool)> {
        let &(c, id, _) = self.host.world.port_keys.get(&(key & !3))?;
        let VirtualCell::Port { handles, .. } = &self.host.world.cells[c] else {
            unreachable!()
        };
        let live = handles.get(&id).is_some_and(|h| {
            let state = match (key & 3, h.write) {
                (0, None) | (1, Some(_)) => Some(h.state),
                (1, None) if kind == PORT_PIPE_READ => Some(h.state),
                (2, None) if kind == PORT_PIPE_WRITE => Some(h.state),
                (2, write) => write,
                _ => None,
            };
            h.kind == kind && state == Some(PortState::Live)
        });
        Some((c, id, live))
    }

    pub(super) fn port_join(&mut self, key: u64) -> bool {
        let Some(&(c, id, _)) = self.host.world.port_keys.get(&(key & !3)) else {
            return false;
        };
        let VirtualCell::Port { handles, .. } = &mut self.host.world.cells[c] else {
            unreachable!()
        };
        match handles.get_mut(&id) {
            Some(h)
                if h.kind == PORT_SOCKET
                    && h.state == PortState::Live
                    && h.write == Some(PortState::Live) =>
            {
                h.write = None;
                true
            }
            _ => false,
        }
    }

    pub(super) fn port_socket_part(&mut self, key: u64, split: bool) -> bool {
        let Some(&(c, id, _)) = self.host.world.port_keys.get(&(key & !3)) else {
            return false;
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
        let Some(h) = handles.get_mut(&id) else {
            self.host.world.port_keys.remove(&(key & !3));
            self.host.world.datagrams.remove(&key);
            return true;
        };
        if split {
            h.write = Some(PortState::Live);
            return true;
        }
        let slot = if key & 3 == 2 && h.kind != PORT_PIPE_WRITE {
            h.write.as_mut()
        } else {
            Some(&mut h.state)
        };
        let marked = match slot {
            Some(s) if *s == PortState::Live => {
                *s = PortState::Released(*next);
                true
            }
            _ => false,
        };
        if h.state != PortState::Live && h.write.is_none_or(|w| w != PortState::Live) {
            self.host.world.port_keys.remove(&(key & !3));
            self.host.world.datagrams.remove(&key);
        }
        if marked {
            *next += 1;
            let servers: Vec<usize> = servers.iter().map(|&(k, _)| k).collect();
            for k in servers {
                self.ready_provider(k);
            }
        }
        true
    }

    pub(super) fn unix_host(&mut self, t: &Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_net::{GrantRule, UnixDirection, valid_relative_path};

        let denied = || Ok(vec![0, 1, 0, 0]);
        let key = a[0];
        let creates_datagram = matches!(op, HostOp::DatagramOpen | HostOp::DatagramBind);
        let (grant, c, id, live) = match op {
            HostOp::UnixConnect
            | HostOp::UnixListen
            | HostOp::DatagramOpen
            | HostOp::DatagramBind => {
                let Some(&c) = self.host.world.port_grants.get(&key) else {
                    return denied();
                };
                (key, c, 0, true)
            }
            HostOp::UnixAccept => {
                let Some((c, id, live)) = self.port_socket(key, PORT_UNIX_LISTENER) else {
                    return denied();
                };
                (0, c, id, live)
            }
            _ => {
                let Some(state) = self.host.world.datagrams.get(&key) else {
                    return denied();
                };
                if (op == HostOp::DatagramRecv && !state.bound)
                    || (op == HostOp::DatagramSend && !state.connected)
                {
                    return denied();
                }
                let Some((c, id, live)) = self.port_socket(key, PORT_DATAGRAM) else {
                    return denied();
                };
                (state.grant, c, id, live)
            }
        };
        let direction = match op {
            HostOp::UnixConnect => Some(UnixDirection::Connect),
            HostOp::UnixListen => Some(UnixDirection::Listen),
            HostOp::DatagramBind => Some(UnixDirection::Bind),
            HostOp::DatagramConnect | HostOp::DatagramSendTo => Some(UnixDirection::Send),
            _ => None,
        };
        let mut fields = Vec::new();
        if let Some(dir) = direction {
            let root = self.carrier_bytes(a[1]);
            let path = self.carrier_bytes(a[2]);
            if root.is_empty() || path.len() > hirsel_core_net::unix::MAX_PATH_BYTES || !valid_relative_path(path)
                || !self.host.world.network.grants[&grant].iter().any(|rule| {
                    matches!(rule, GrantRule::Unix(rule) if rule.permits(
                        dir, std::str::from_utf8(root).unwrap(), std::str::from_utf8(path).unwrap()))
                })
            {
                return denied();
            }
            if matches!(op, HostOp::DatagramConnect | HostOp::DatagramSendTo) {
                fields.push(Vec::new());
            }
            fields.extend([root.to_vec(), path.to_vec()]);
        }
        let (root, path) = if direction.is_some() {
            let i = fields.len() - 2;
            (fields[i].len() as u64, fields[i + 1].len() as u64)
        } else {
            (0, 0)
        };
        let mut w = [0; 9];
        let (out, deadline) = match op {
            HostOp::UnixConnect => {
                w[..3].copy_from_slice(&[NET_UNIX_CONNECT, root, path]);
                (None, self.until(a, 3))
            }
            HostOp::UnixListen => {
                w[..4].copy_from_slice(&[NET_UNIX_LISTEN, root, path, a[3]]);
                (None, None)
            }
            HostOp::UnixAccept => {
                w[..2].copy_from_slice(&[NET_UNIX_ACCEPT, id]);
                (None, self.until(a, 1))
            }
            HostOp::DatagramOpen => {
                w[0] = NET_DATAGRAM_OPEN;
                (None, None)
            }
            HostOp::DatagramBind => {
                w[..3].copy_from_slice(&[NET_DATAGRAM_BIND, root, path]);
                (None, None)
            }
            HostOp::DatagramConnect => {
                w[..4].copy_from_slice(&[NET_DATAGRAM_CONNECT, id, root, path]);
                (None, None)
            }
            HostOp::DatagramSend => {
                let data = self.carrier_bytes(a[1]);
                w[..3].copy_from_slice(&[NET_DATAGRAM_SEND, id, data.len() as u64]);
                fields.extend([Vec::new(), data.to_vec()]);
                (None, self.until(a, 2))
            }
            HostOp::DatagramSendTo => {
                let data = self.carrier_bytes(a[3]);
                w[..5].copy_from_slice(&[NET_DATAGRAM_SEND_TO, id, root, path, data.len() as u64]);
                fields.push(data.to_vec());
                (None, self.until(a, 4))
            }
            HostOp::DatagramRecv => {
                let (_, _, len, cap) = self.carrier(a[1]);
                w[..3].copy_from_slice(&[NET_DATAGRAM_RECV, id, cap.saturating_sub(len)]);
                (Some(a[1]), self.until(a, 2))
            }
            _ => unreachable!(),
        };
        let result = self.port_call_with(t, c, w, fields, out, live, &mut None, deadline)?;
        if result[1] == 0 {
            if creates_datagram && self.host.world.port_keys.contains_key(&result[0]) {
                self.host.world.datagrams.insert(
                    result[0],
                    DatagramState {
                        grant,
                        bound: op == HostOp::DatagramBind,
                        connected: false,
                    },
                );
            } else if op == HostOp::DatagramConnect
                && let Some(state) = self.host.world.datagrams.get_mut(&key)
            {
                state.connected = true;
            }
        }
        Ok(result)
    }

    pub(super) fn network_resolve(&mut self, t: &Task, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_net::{GrantRule, Name};
        let Some(name) = std::str::from_utf8(self.carrier_bytes(a[1]))
            .ok()
            .and_then(Name::parse)
        else {
            return Ok(vec![0, 1, 0, 0]);
        };
        let allowed = self
            .host
            .world
            .network
            .grants
            .get(&a[0])
            .is_some_and(|rules| {
                rules
                    .iter()
                    .any(|r| matches!(r, GrantRule::Resolve(rule) if rule.permits(&name)))
            });
        if allowed && let Some(&c) = self.host.world.port_grants.get(&a[0]) {
            return self.net_call(t, HostOp::Resolve, c, 0, true, a);
        }
        Ok(vec![0, 1, 0, 0])
    }

    pub(super) fn narrow_add(
        &mut self,
        builder: u64,
        rule: Option<hirsel_core_net::GrantRule>,
    ) -> Vec<u64> {
        let (_, rules, _, invalid) = self
            .host
            .world
            .narrowing
            .get_mut(&builder)
            .expect("a list narrow adds to the builder it began");
        match rule {
            Some(rule) => rules.push(rule),
            None => *invalid = true,
        }
        vec![0, 0, 0, 0]
    }

    pub(super) fn narrow_net(
        &mut self,
        t: &Task,
        parent: u64,
        rules: &[hirsel_core_net::GrantRule],
        ceilings: &[hirsel_core_net::tcp_options::SocketCeiling],
    ) -> Vec<u64> {
        let grants = &self.host.world.network.grants;
        let ceiling = hirsel_core_net::tcp_options::SocketCeiling::narrow(
            self.host.world.network.ceilings.get(&parent).copied(),
            ceilings,
        );
        let intersections: Vec<_> = grants
            .get(&parent)
            .into_iter()
            .flatten()
            .flat_map(|r| rules.iter().filter_map(move |rule| r.intersect(rule)))
            .collect();
        let ceiling_size = ceiling.map_or(0u64, |c| c.logical_size());
        let charge = intersections
            .iter()
            .try_fold(ceiling_size, |total, r| total.checked_add(r.logical_size()))
            .and_then(|n| n.checked_add(7))
            .map(|n| n & !7)
            .expect("host-sized rule storage");
        let payer = t.limits.last().unwrap();
        if let Err(available) = self.admit(payer, charge) {
            return vec![charge, 2, 0, available];
        }
        let key = if let Some(&c) = self.host.world.port_grants.get(&parent) {
            self.host.world.new_port_grant(c)
        } else {
            self.host
                .world
                .network
                .grants
                .range(..PORT_GRANT)
                .next_back()
                .map_or(0, |(&key, _)| key)
                .checked_add(1)
                .expect("run-local handle counter")
        };
        self.host.world.network.grants.insert(key, intersections);
        if let Some(ceiling) = ceiling {
            self.host.world.network.ceilings.insert(key, ceiling);
        }
        self.host.world.grant_charges.push((payer.clone(), charge));
        vec![key, 0, 0, 0]
    }
}
