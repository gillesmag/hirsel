use super::*;
use hirsel_core_net::{AddressDirection, GrantRule};

pub(super) fn is_fill_room_op(op: u64) -> bool {
    matches!(
        op,
        1 | 4
            | NET_HELLO
            | NET_DATAGRAM_RECV
            | udp::RECV
            | udp::TRY_RECV
            | NET_TCP_OPTIONS
            | NET_TCP_INFO
            | NET_RECV_STAMPED
    )
}

pub(super) fn is_tcp_p3_nonwaiting_op(op: HostOp) -> bool {
    matches!(
        op,
        HostOp::NetNarrowCeiling
            | HostOp::TcpSetOption
            | HostOp::TcpQuickAck
            | HostOp::TcpOptions
            | HostOp::TcpInfo
            | HostOp::ReadInfo
            | HostOp::WriteInfo
            | HostOp::SharedTakeStamped
            | HostOp::SharedSendStamped
            | HostOp::SharedTxStamp
            | HostOp::SharedTxStampsDropped
            | HostOp::SharedInfo
    )
}

impl Machine<'_> {
    pub(super) fn net_narrow_ceiling(&mut self, a: &[u64]) -> Vec<u64> {
        let ceiling = hirsel_core_net::tcp_options::SocketCeiling::from_abi(
            a[1] as u32,
            a[2] as u32,
            a[3] as u32,
            a[4] as u8,
            a[5],
        );
        let (_, _, ceilings, invalid) = self
            .host
            .world
            .narrowing
            .get_mut(&a[0])
            .expect("a list narrow adds to the builder it began");
        match ceiling {
            Some(c) => ceilings.push(c),
            None => *invalid = true,
        }
        vec![0, 0, 0, 0]
    }

    pub(super) fn tcp_p3_host(&mut self, t: &Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_net::tcp_options::{
            OPTION_UNSUPPORTED, RxStampAbi, TCP_EFFECTIVE_OPTIONS_WIRE_BYTES, TCP_INFO_WIRE_BYTES,
            TcpOptionUpdate, TcpOptionsAbi, validate_tcp_option_update, validate_tcp_options,
        };
        let unsupported = |addr_out: bool| {
            let mut row = vec![0, 8, u64::from(OPTION_UNSUPPORTED), 0];
            if addr_out {
                row.extend([0; 4]);
            }
            Ok(row)
        };
        let invalid = |addr_out: bool| {
            let mut row = vec![0, 8, 22, 0];
            if addr_out {
                row.extend([0; 4]);
            }
            Ok(row)
        };
        let denied = |addr_out: bool| {
            let mut row = vec![0, 1, 0, 0];
            if addr_out {
                row.extend([0; 4]);
            }
            Ok(row)
        };
        match op {
            HostOp::ConnectWith | HostOp::ListenWith => {
                let listen = op == HostOp::ListenWith;
                let ptr = if listen { a[6] } else { a[5] };
                let abi = TcpOptionsAbi {
                    words: std::array::from_fn(|i| self.load(ptr + i as u64 * 8, 8)),
                };
                let Some((opts, _clock)) = abi.decode() else {
                    return invalid(listen);
                };
                if !validate_tcp_options(&opts) {
                    return invalid(listen);
                }
                let ceiling = self.host.world.network.ceilings.get(&a[0]).copied();
                if let Some(ceiling) = ceiling
                    && !ceiling.permits_tcp(&opts)
                {
                    return denied(listen);
                }
                let Some(rules) = self.host.world.network.grants.get(&a[0]) else {
                    return denied(listen);
                };
                let denial = hirsel_core_net::address_denial(
                    rules.iter().filter_map(GrantRule::as_address),
                    if listen {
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
                    if !listen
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
                        *last = [if listen { 2 } else { 1 }, a[1], a[2], a[3], a[4]];
                    }
                    let mut row = vec![0, u64::from(tag), 0, 0];
                    if listen {
                        row.extend([0; 4]);
                    }
                    return Ok(row);
                }
                let Some(&c) = self.host.world.port_grants.get(&a[0]) else {
                    return unsupported(listen);
                };
                let public = !listen && self.public_only(a);
                let mut words = [0u64; 11];
                words[0] = if listen {
                    NET_LISTEN_WITH
                } else {
                    NET_CONNECT_WITH
                };
                words[1..5].copy_from_slice(&a[1..5]);
                words[5] = if listen { a[5] } else { u64::from(public) };
                words[6..11].copy_from_slice(&abi.net_op_words());
                let row = if listen && a[4] == 0 {
                    let candidates = hirsel_core_net::listen_ports(
                        rules.iter().filter_map(GrantRule::as_address),
                        a[1] as u8,
                        a[2],
                        a[3],
                    );
                    let mut out = vec![0, 4, 0, 0, 0, 0, 0, 0];
                    for port in candidates.candidates(a[2] ^ a[3]) {
                        words[4] = u64::from(port);
                        let row =
                            self.port_call_with(t, c, words, vec![], None, true, &mut None, None)?;
                        if row[1] != 4 {
                            out = row;
                            break;
                        }
                    }
                    out
                } else {
                    let deadline = if listen { None } else { self.until(a, 6) };
                    let row =
                        self.port_call_with(t, c, words, vec![], None, true, &mut None, deadline)?;
                    self.own_address(
                        public && self.host.world.port_grants.get(&a[0]) == Some(&c),
                        c,
                        row,
                    )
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
                Ok(row)
            }
            HostOp::TcpSetOption => {
                let Some(update) =
                    TcpOptionUpdate::decode_abi(a[1] as u8, a[2] as u32, a[3] as u32, a[4] as u32)
                else {
                    return invalid(false);
                };
                if !validate_tcp_option_update(update) {
                    return invalid(false);
                }
                if let Some(&ceiling) = self.host.world.network.socket_ceilings.get(&(a[0] & !3))
                    && !ceiling.permits_tcp_update(update)
                {
                    return denied(false);
                }
                let Some((c, id, live)) = self.port_socket(a[0], PORT_SOCKET) else {
                    return unsupported(false);
                };
                let words = [NET_TCP_SET_OPTION, id, a[1], a[2], a[3], a[4]];
                self.port_call_with(t, c, words, vec![], None, live, &mut None, None)
            }
            HostOp::TcpQuickAck => {
                if let Some(&ceiling) = self.host.world.network.socket_ceilings.get(&(a[0] & !3))
                    && !ceiling.permits_tcp_update(TcpOptionUpdate::QuickAck)
                {
                    return denied(false);
                }
                let Some((c, id, live)) = self.port_socket(a[0], PORT_SOCKET) else {
                    return unsupported(false);
                };
                let words = [NET_TCP_QUICK_ACK, id];
                self.port_call_with(t, c, words, vec![], None, live, &mut None, None)
            }
            HostOp::TcpOptions => {
                let Some((c, id, live)) = self.port_socket(a[0], PORT_SOCKET) else {
                    return unsupported(false);
                };
                let mut call = PortCall::new(
                    t.k,
                    [NET_TCP_OPTIONS, id, TCP_EFFECTIVE_OPTIONS_WIRE_BYTES as u64],
                );
                call.out_raw = Some(a[1]);
                self.port_request(t, c, call, live, &mut None, None)
            }
            HostOp::TcpInfo | HostOp::ReadInfo | HostOp::WriteInfo => {
                let Some((c, id, live)) = self.port_socket(a[0], PORT_SOCKET) else {
                    return unsupported(false);
                };
                let mut call = PortCall::new(t.k, [NET_TCP_INFO, id, TCP_INFO_WIRE_BYTES as u64]);
                call.out_raw = Some(a[1]);
                self.port_request(t, c, call, live, &mut None, None)
            }
            HostOp::RecvStamped => {
                let none = RxStampAbi::encode(None);
                self.store(a[6], 8, none.words[0]);
                self.store(a[6] + 8, 8, none.words[1]);
                let Some((c, id, live)) = self.port_socket(a[0], PORT_SOCKET) else {
                    return unsupported(false);
                };
                let (_, _, len, cap) = self.carrier(a[1]);
                let room = cap.saturating_sub(len).min(a[2]);
                let deadline = self.until(a, 3);
                let mut call = PortCall::new(t.k, [NET_RECV_STAMPED, id, room, a[2]]);
                call.out = Some(a[1]);
                call.out_raw = Some(a[6]);
                self.port_request(t, c, call, live, &mut None, deadline)
            }
            _ => unreachable!("tcp_p3_host only handles P3 TCP ops"),
        }
    }
}
