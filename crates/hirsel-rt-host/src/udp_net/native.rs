use super::*;
use hirsel_rt_reactor::udp::Captured;

use std::{
    net::UdpSocket,
    os::fd::OwnedFd,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

/// Adopt an inherited, bound edge UDP socket into this run's UDP socket table.
/// # Safety
/// The guest entry pins `context` and owns its host files on this worker.
pub unsafe fn adopt_udp(context: *mut Context, fd: OwnedFd) -> io::Result<u64> {
    let udp = UdpSocket::from(fd);
    let v6 = udp.local_addr()?.is_ipv6();
    #[expect(clippy::expect_used, reason = "the edge UDP options are within bounds")]
    let options = Options::new(64, 2048, 0, 0).expect("valid edge UDP options");
    let measure_ingress = hirsel_rt_reactor::udp_settings()?.ingress_measure;
    let dscp = hirsel_rt_reactor::udp_dscp()?;
    let Some(kernel) = KernelAllowance::configured()?.reserve(options) else {
        return Err(io::Error::from_raw_os_error(libc::ENOBUFS));
    };
    // SAFETY: the run's worker owns `files` and pins `(*context).run`.
    unsafe {
        let files = &mut *host_file::files(context);
        let ledger = run_state(files.registry.run_grants()).ledger.clone();
        let bytes = options.charge(None) + 8;
        let payer = (*context).current.payer();
        if payer.admit(Some(bytes)).is_err() {
            return Err(io::Error::from_raw_os_error(libc::ENOMEM));
        }
        let charge = Charge::new(payer, bytes);
        let poller = files.sockets.udp_poller()?;
        let socket = Socket::adopt(udp.into(), v6, options)?;
        let pool = ReceivePool::new(options)?;
        let Some(key) = ledger.handles.native(1) else {
            return Err(io::Error::from_raw_os_error(libc::EMFILE));
        };
        let Some(readiness) = files.sockets.insert_shared(socket.descriptor()) else {
            return Err(io::Error::from_raw_os_error(libc::EMFILE));
        };
        hirsel_rt_kernel::tasks::attach_net(&mut files.sockets, poller);
        files.udp_sockets.insert(
            key,
            Resource {
                carrier: Carrier::Standalone(Standalone {
                    socket,
                    pool,
                    readiness,
                    _kernel: kernel,
                    _charge: SocketCharge::new(ledger, key, charge),
                }),
                provider: *(*(*context).run).provider,
                rules: Arc::new(UdpRules::edge(v6, dscp, measure_ingress)),
                options,
                v6,
                bound: true,
                receiving: true,
                #[cfg(feature = "record")]
                tape_id: None,
            },
        );
        Ok(key)
    }
}

pub struct KernelAllowance {
    limit: u64,
    left: AtomicU64,
    defaults: (u64, u64),
}

impl KernelAllowance {
    pub fn new(bytes: u64, default_recv: u64, default_send: u64) -> Self {
        Self {
            limit: bytes,
            left: AtomicU64::new(bytes),
            defaults: (default_recv, default_send),
        }
    }

    pub fn configured() -> io::Result<&'static Self> {
        static ALLOWANCE: OnceLock<Option<KernelAllowance>> = OnceLock::new();
        let bytes = hirsel_rt_reactor::udp_settings()?.kernel_bytes;
        ALLOWANCE
            .get_or_init(|| {
                if bytes == 0 {
                    return Some(Self::new(0, 1, 0));
                }
                hirsel_rt_kernel::host::sys::udp_queue_bytes()
                    .filter(|(recv, send)| recv.saturating_add(*send) != 0)
                    .map(|(recv, send)| Self::new(bytes, recv, send))
            })
            .as_ref()
            .ok_or_else(|| io::Error::from_raw_os_error(libc::ENOBUFS))
    }

    pub fn available(&self) -> u64 {
        self.left.load(Ordering::Relaxed)
    }

    pub fn reserve(&self, options: Options) -> Option<KernelCharge<'_>> {
        let recv = if options.recv_bytes() == 0 {
            self.defaults.0
        } else {
            u64::from(options.recv_bytes())
        };
        let send = if options.send_bytes() == 0 {
            self.defaults.1
        } else {
            u64::from(options.send_bytes())
        };
        if recv > self.limit || send > self.limit {
            return None;
        }
        let needed = recv.checked_add(send)?;
        self.left
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(needed)
            })
            .ok()?;
        Some(KernelCharge(self, needed))
    }
}

pub struct KernelCharge<'a>(&'a KernelAllowance, u64);

impl Drop for KernelCharge<'_> {
    fn drop(&mut self) {
        self.0.left.fetch_add(self.1, Ordering::Relaxed);
    }
}

pub(super) enum Received {
    Batch(usize),
    Empty,
    BudgetExhausted,
}

impl Call {
    pub(super) unsafe fn create(&mut self, bind: bool) -> Outcome {
        // SAFETY: the request is executing on the owning unit and pins Files.
        unsafe {
            let files = &mut *self.files;
            let ledger = super::run_state(files.registry.run_grants()).ledger.clone();
            let keys = self
                .group
                .map_or(1, |(members, _)| 1 + u64::from(members.get()));
            if let Err(outcome) = stamps::check_native_allowances(self.options) {
                return outcome;
            }
            let allowance = match KernelAllowance::configured() {
                Ok(allowance) => allowance,
                Err(problem) => return transport(problem),
            };
            let (Some(kernel), Some(key)) =
                (allowance.reserve(self.options), ledger.handles.native(keys))
            else {
                return signal(EXHAUSTED);
            };
            let poller = match files.sockets.udp_poller() {
                Ok(poller) => poller,
                Err(problem) => return transport(problem),
            };
            let v6 = self.endpoint.family == 1;
            let socket = match Socket::open(v6, self.options) {
                Ok(socket) => socket,
                Err(problem) => return stamps::map_socket_error(problem),
            };
            if bind {
                let mut addr = std::net::SocketAddr::from(self.endpoint);
                let bound = if addr.port() == 0 {
                    self.rules.bind_ports(addr).bind(|port| {
                        addr.set_port(port);
                        socket.bind(addr)
                    })
                } else {
                    socket.bind(addr)
                };
                match bound {
                    Ok(endpoint) => self.endpoint = endpoint.into(),
                    Err(problem) => return transport(problem),
                }
            }
            if let Some((members, steer)) = self.group {
                let n = usize::from(members.get());
                #[expect(clippy::unwrap_used, reason = "a create takes its charge once")]
                let mut charge = self.charge.take().unwrap();
                let per_member = self.options.charge(None) + 8;
                let mut charges = Vec::new();
                if charges.try_reserve_exact(n).is_err() {
                    return signal(EXHAUSTED);
                }
                for i in 0..n {
                    charges.push(Some(SocketCharge::new(
                        ledger.clone(),
                        key + i as u64,
                        charge.partition(per_member),
                    )));
                }
                let charge = SocketCharge::new(ledger, key + n as u64, charge);
                let waiters = super::run_state(files.registry.run_grants())
                    .waiters
                    .clone();
                let opened = poller.add_udp_group(
                    socket,
                    self.options,
                    members,
                    steer,
                    move |token| waiters.ready(token),
                    move |index| {
                        let _keep_intake = (&charge, &kernel);
                        #[expect(
                            clippy::unwrap_used,
                            reason = "each member's charge is released once"
                        )]
                        drop(charges[index].take().unwrap());
                    },
                );
                let opened = match opened {
                    Ok(opened) => opened,
                    Err(problem) => return transport(problem),
                };
                let output = &mut *self.packets;
                for (index, member) in opened.into_iter().enumerate() {
                    let handle = key + index as u64;
                    files.udp_sockets.insert(
                        handle,
                        Resource {
                            carrier: Carrier::Member(member),
                            provider: self.provider,
                            rules: self.rules.clone(),
                            options: self.options,
                            v6,
                            bound: true,
                            receiving: true,
                            #[cfg(feature = "record")]
                            tape_id: None,
                        },
                    );
                    output.data.cast::<u64>().add(output.len).write(handle);
                    output.len += 1;
                }
                hirsel_rt_kernel::tasks::attach_net(&mut files.sockets, poller);
                return Outcome::default();
            }
            let pool = match ReceivePool::new(self.options) {
                Ok(pool) => pool,
                Err(problem) => return transport(problem),
            };
            let Some(readiness) = files.sockets.insert_shared(socket.descriptor()) else {
                return signal(EXHAUSTED);
            };
            #[expect(clippy::unwrap_used, reason = "a create takes its charge once")]
            files.udp_sockets.insert(
                key,
                Resource {
                    carrier: Carrier::Standalone(Standalone {
                        socket,
                        pool,
                        readiness,
                        _kernel: kernel,
                        _charge: SocketCharge::new(ledger, key, self.charge.take().unwrap()),
                    }),
                    provider: self.provider,
                    rules: self.rules.clone(),
                    options: self.options,
                    v6,
                    bound: bind,
                    receiving: bind,
                    #[cfg(feature = "record")]
                    tape_id: None,
                },
            );
            Outcome {
                value: key,
                ..Outcome::default()
            }
        }
    }

    pub(super) unsafe fn receive(
        &self,
        resource: &mut Resource,
        sockets: &mut hirsel_rt_reactor::Sockets,
    ) -> io::Result<Received> {
        // SAFETY: the current request exclusively owns both typed output carriers.
        let (bytes, packets) = unsafe { (&mut *self.bytes, &mut *self.packets) };
        let poller = sockets.udp_poller()?;
        hirsel_rt_kernel::tasks::attach_net(sockets, poller.clone());
        let mut budget = poller.udp_turn_budget();
        let mut n = 0;
        while packets.len < packets.capacity {
            let captured = match &mut resource.carrier {
                Carrier::Standalone(socket) => socket.pool.front(),
                Carrier::Member(member) => member.reader().front(),
                #[expect(clippy::unreachable, reason = "served sockets have no kernel socket")]
                Carrier::Served(_) => unreachable!(),
                #[cfg(feature = "record")]
                #[expect(clippy::unreachable, reason = "replayed sockets have no kernel socket")]
                Carrier::Replayed { .. } => unreachable!(),
                #[cfg(feature = "sim-world")]
                #[expect(
                    clippy::unreachable,
                    reason = "WorldSimUdp sockets never enter native receive"
                )]
                Carrier::SimWorld(_) => unreachable!(),
            };
            match captured {
                Some(Captured::Discarded) if budget.dispatch(0) => {
                    #[expect(
                        clippy::unreachable,
                        reason = "only a standalone pool yields Discarded"
                    )]
                    let Carrier::Standalone(socket) = &mut resource.carrier else {
                        unreachable!()
                    };
                    socket.pool.advance();
                }
                Some(Captured::Discarded) if n == 0 => return Ok(Received::BudgetExhausted),
                Some(Captured::Datagram {
                    peer,
                    ecn,
                    stamp,
                    length,
                    payload,
                    captured_at,
                }) => {
                    let appended = (bytes.capacity - bytes.len).min(payload.len());
                    if n != 0 && appended != length {
                        break;
                    }
                    if !budget.dispatch(payload.len()) {
                        if n == 0 {
                            return Ok(Received::BudgetExhausted);
                        }
                        break;
                    }
                    let packet = PacketCarrier {
                        case: 0,
                        stamp: stamps::OptionRxStampCarrier::from_option(stamp),
                        peer: peer.into(),
                        at: bytes.len as u64,
                        len: length as u64,
                        truncated: appended != length,
                        ecn,
                    };
                    // SAFETY: both appends are within spare capacity and the pool is separate storage.
                    unsafe {
                        if appended != 0 {
                            ptr::copy_nonoverlapping(
                                payload.as_ptr(),
                                bytes.data.add(bytes.len),
                                appended,
                            );
                        }
                        packets
                            .data
                            .cast::<PacketCarrier>()
                            .add(packets.len)
                            .write(packet);
                    }
                    bytes.len += appended;
                    packets.len += 1;
                    n += 1;
                    match &mut resource.carrier {
                        Carrier::Standalone(socket) => socket.pool.advance(),
                        Carrier::Member(member) => {
                            member.reader().advance();
                            member.measure_delivery(&poller, captured_at);
                        }
                        #[expect(
                            clippy::unreachable,
                            reason = "served sockets have no kernel socket"
                        )]
                        Carrier::Served(_) => unreachable!(),
                        #[cfg(feature = "record")]
                        #[expect(
                            clippy::unreachable,
                            reason = "replayed sockets have no kernel socket"
                        )]
                        Carrier::Replayed { .. } => unreachable!(),
                        #[cfg(feature = "sim-world")]
                        #[expect(
                            clippy::unreachable,
                            reason = "WorldSimUdp sockets never enter native receive"
                        )]
                        Carrier::SimWorld(_) => unreachable!(),
                    }
                }
                None if n == 0 => {
                    let Carrier::Standalone(socket) = &mut resource.carrier else {
                        break;
                    };
                    let ingress = (!resource.bound).then_some(resource.rules.as_ref());
                    if socket.pool.read(&socket.socket, ingress, &budget)? == 0 {
                        return Ok(Received::BudgetExhausted);
                    }
                }
                _ => break,
            }
        }
        Ok(if n == 0 {
            Received::Empty
        } else {
            Received::Batch(n)
        })
    }
}

impl From<crate::net::Address> for SocketAddr {
    fn from(address: crate::net::Address) -> Self {
        let ip = if address.family == 0 {
            std::net::IpAddr::V4(std::net::Ipv4Addr::from(address.lo as u32))
        } else {
            std::net::IpAddr::V6(std::net::Ipv6Addr::from(
                u128::from(address.hi) << 64 | u128::from(address.lo),
            ))
        };
        SocketAddr::new(ip, address.port)
    }
}

impl From<SocketAddr> for crate::net::Address {
    fn from(address: SocketAddr) -> Self {
        let (family, hi, lo) = match address.ip() {
            std::net::IpAddr::V4(ip) => (0, 0, u64::from(u32::from(ip))),
            std::net::IpAddr::V6(ip) => {
                let n = u128::from(ip);
                (1, (n >> 64) as u64, n as u64)
            }
        };
        Self {
            family,
            hi,
            lo,
            port: address.port(),
        }
    }
}
