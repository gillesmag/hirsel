use crate::{AddressDirection, BindPorts, Rule};
use std::{
    collections::{BTreeMap, HashMap},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BindDenial {
    InvalidAddress,
    MissingRule,
}

type Ports = Vec<(u16, u16)>;
type Family = BTreeMap<u8, HashMap<u128, Ports>>;

/// The DSCP code set a host permits when its operator grants nothing more: code 0 alone.
pub const DEFAULT_DSCP: u64 = 1;

/// The UDP address rules of one Net. Each indexed prefix owns its merged port intervals.
#[derive(Default)]
pub struct UdpRules {
    bind: [Family; 2],
    send: [Family; 2],
    ingress_discards: Option<IngressCounter>,
    dscp: u64,
}

impl UdpRules {
    /// `dscp` is the exact code set a send may mark: bit `c` permits code point `c`.
    pub fn new(rules: impl IntoIterator<Item = Rule>, dscp: u64, measure_ingress: bool) -> Self {
        let mut index = Self {
            ingress_discards: measure_ingress.then(IngressCounter::default),
            dscp,
            ..Self::default()
        };
        for rule in rules {
            let target = match rule.dir {
                AddressDirection::UdpBind => &mut index.bind,
                AddressDirection::UdpSend => &mut index.send,
                _ => continue,
            };
            target[rule.family as usize]
                .entry(rule.bits)
                .or_default()
                .entry(rule.prefix())
                .or_default()
                .push((rule.first, rule.last));
        }
        for family in index.bind.iter_mut().chain(&mut index.send) {
            for ports in family.values_mut().flat_map(HashMap::values_mut) {
                ports.sort_unstable();
                let mut merged: usize = 0;
                for read in 0..ports.len() {
                    let (start, end) = ports[read];
                    if merged != 0 && start <= ports[merged - 1].1.saturating_add(1) {
                        let previous = &mut ports[merged - 1].1;
                        *previous = (*previous).max(end);
                    } else {
                        ports[merged] = (start, end);
                        merged += 1;
                    }
                }
                ports.truncate(merged);
            }
        }
        index
    }

    /// Rules for an inherited public edge UDP socket: permits replying to any valid
    /// unicast peer of the socket's address family (`0.0.0.0/0` or `::/0`, ports 1..=65535),
    /// while `send_denial` still rejects unspecified, broadcast, mapped and link-local peers.
    pub fn edge(v6: bool, dscp: u64, measure_ingress: bool) -> Self {
        let mut index = Self {
            ingress_discards: measure_ingress.then(IngressCounter::default),
            dscp,
            ..Self::default()
        };
        index.send[usize::from(v6)]
            .entry(0)
            .or_default()
            .entry(0)
            .or_default()
            .push((1, 65535));
        index
    }

    pub fn permits_send(&self, addr: SocketAddr) -> bool {
        self.send_denial(addr).is_none()
    }

    pub(super) fn send_denial(&self, addr: SocketAddr) -> Option<super::SendRefusal> {
        if addr.ip().is_unspecified()
            || addr.ip() == IpAddr::V4(Ipv4Addr::BROADCAST)
            || invalid_v6(addr)
        {
            return Some(super::SendRefusal::Denied);
        }
        (!matching(&self.send, addr, false).any(|ports| interval_end(ports, addr.port()).is_some()))
            .then_some(super::SendRefusal::MissingRule(addr))
    }

    pub fn permits_ingress(&self, addr: SocketAddr, datagrams: impl FnOnce() -> u64) -> bool {
        if self.permits_send(addr) {
            return true;
        }
        if let Some(counter) = &self.ingress_discards {
            counter.0.fetch_add(datagrams(), Relaxed);
        }
        false
    }

    pub fn permits_dscp(&self, code: u8) -> bool {
        code < 64 && self.dscp >> code & 1 != 0
    }

    pub fn bind_denial(&self, addr: SocketAddr) -> Option<BindDenial> {
        if invalid_v6(addr) {
            return Some(BindDenial::InvalidAddress);
        }
        (!matching(&self.bind, addr, addr.ip().is_unspecified()).any(|ports| {
            if addr.port() == 0 {
                ports.iter().any(|&(_, end)| end > 0)
            } else {
                interval_end(ports, addr.port()).is_some()
            }
        }))
        .then_some(BindDenial::MissingRule)
    }

    pub fn bind_ports(&self, addr: SocketAddr) -> BindPorts {
        BindPorts::from_ranges(
            matching(&self.bind, addr, addr.ip().is_unspecified())
                .flatten()
                .copied(),
        )
    }
}

#[derive(Default)]
struct IngressCounter(AtomicU64);

impl Drop for IngressCounter {
    fn drop(&mut self) {
        let count = *self.0.get_mut();
        if count != 0 {
            eprintln!("UDP_INGRESS_DISCARD {count}");
        }
    }
}

fn matching(index: &[Family; 2], addr: SocketAddr, wildcard: bool) -> impl Iterator<Item = &Ports> {
    let (family, ip, width) = match addr.ip() {
        IpAddr::V4(ip) => (0, u128::from(u32::from(ip)), 32),
        IpAddr::V6(ip) => (1, u128::from(ip), 128),
    };
    index[family].iter().filter_map(move |(&bits, prefixes)| {
        let prefix = if bits == 0 {
            0
        } else if wildcard {
            return None;
        } else {
            ip & (u128::MAX << (width - bits))
        };
        prefixes.get(&prefix)
    })
}

fn interval_end(ports: &[(u16, u16)], port: u16) -> Option<u16> {
    let i = ports
        .partition_point(|&(lo, _)| lo <= port)
        .checked_sub(1)?;
    let hi = ports[i].1;
    (port <= hi).then_some(hi)
}

fn invalid_v6(addr: SocketAddr) -> bool {
    matches!(addr.ip(), IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some() || ip.is_unicast_link_local())
}
