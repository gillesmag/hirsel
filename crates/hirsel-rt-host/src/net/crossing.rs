use super::TcpRoute;
use crate::host_file;

/// Owns a socket or listener while it is in transit.
pub(crate) enum CrossedSocket {
    Native {
        carrier: Option<hirsel_rt_reactor::SocketTransfer>,
        udp: Option<crate::udp_net::Transfer>,
        route: Option<TcpRoute>,
        /// A `Hello`'s record moves with its socket (TLS-9: `Hello` is `send`).
        hello: Option<Box<crate::tls_server::Hello>>,
        /// A recording unit's socket: its object there and its snapshot
        /// (docs/recording.md, "Sockets that cross").
        #[cfg(feature = "record")]
        taped: Option<Box<crate::recording::Departed>>,
    },
    /// A `WorldSimNet` whole plain TCP socket or listener in transit across Units.
    #[cfg(feature = "sim-world")]
    SimWorld(crate::sim_world::SimSocketTransfer),
}

// SAFETY: the provider descriptor moves as opaque data and is used only
// under its existing calling contract.
unsafe impl Send for CrossedSocket {}

impl CrossedSocket {
    pub(crate) fn check(files: &host_file::Files, key: u64) {
        if crate::udp_net::is_socket(key) {
            return;
        }
        if key & 3 != 0
            || super::shared::is_shared(key)
            || files.unix_served.contains_key(&key)
            || files.tls_sessions.contains_key(&key)
            || files.tls_writes.contains_key(&key)
            || files
                .tcp_routes
                .get(&key)
                .is_some_and(|route| hirsel_rt_kernel::cell::owns(&route.provider))
        {
            // A port owns its served keys. TLS halves own separate stream state.
            hirsel_rt_kernel::run_stop::stop_static(b"UnitSocket");
        }
    }

    pub(crate) fn detach(files: &mut host_file::Files, key: u64) -> Self {
        if crate::udp_net::is_socket(key) {
            return Self::Native {
                carrier: None,
                udp: Some(crate::udp_net::Transfer::detach(files, key)),
                route: None,
                hello: None,
                #[cfg(feature = "record")]
                taped: None,
            };
        }
        #[cfg(feature = "sim-world")]
        if let Some(sim_id) = files.sim_sockets.remove(&key) {
            let meta = hirsel_rt_kernel::sim_hooks::net_socket_meta(sim_id);
            hirsel_rt_kernel::sim_hooks::net_detach(sim_id);
            return Self::SimWorld(crate::sim_world::SimSocketTransfer {
                id: sim_id,
                route: files.tcp_routes.remove(&key),
                hello: files.tls_hellos.remove(&key),
                meta,
            });
        }
        let route = files.tcp_routes.remove(&key);
        // A recording unit's carrier names its object; the reactor key is
        // that object's source. A replaying unit holds no reactor socket.
        #[cfg(feature = "record")]
        let (carrier, taped) = match files.net_tape {
            Some(tape) => {
                let source = tape.source(key);
                let taped = crate::recording::depart(&tape.provider, key, tape.handle(key));
                match source {
                    Some(source) => (
                        Some(files.sockets.detach(source).unwrap_or_else(|_| {
                            hirsel_rt_kernel::run_stop::stop_static(b"HostPoll")
                        })),
                        taped,
                    ),
                    None if taped.is_some() => (None, taped),
                    None => hirsel_rt_kernel::run_stop::stop_static(b"HostPoll"),
                }
            }
            None => {
                let transfer = files
                    .sockets
                    .detach(key)
                    .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostPoll"));
                let taped = opaque_departed(key, route, &transfer);
                (Some(transfer), taped)
            }
        };
        #[cfg(not(feature = "record"))]
        let carrier = Some(
            files
                .sockets
                .detach(key)
                .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostPoll")),
        );
        Self::Native {
            carrier,
            udp: None,
            route,
            hello: files.tls_hellos.remove(&key),
            #[cfg(feature = "record")]
            taped,
        }
    }

    pub(crate) fn attach(self, files: &mut host_file::Files) -> u64 {
        match self {
            #[cfg(feature = "sim-world")]
            Self::SimWorld(transfer) => {
                let key = crate::sim_world::alloc_sim_net_key(files);
                files.sim_sockets.insert(key, transfer.id);
                if let Some(route) = transfer.route {
                    files.tcp_routes.insert(key, route);
                }
                if let Some(hello) = transfer.hello {
                    files.tls_hellos.insert(key, hello);
                }
                let edge = hirsel_rt_kernel::sim_hooks::net_attach(transfer.id, key);
                if !edge.is_empty() {
                    let _ = hirsel_rt_kernel::units::poll::push_current_unit_arrival(key, edge);
                }
                key
            }
            Self::Native {
                mut carrier,
                mut udp,
                mut route,
                mut hello,
                #[cfg(feature = "record")]
                taped,
            } => {
                if let Some(udp) = udp.take() {
                    return udp.attach(files);
                }
                #[cfg(feature = "record")]
                let key = match carrier.take() {
                    Some(carrier) => {
                        let reactor = files.sockets.attach(carrier).unwrap_or_else(|_| {
                            hirsel_rt_kernel::run_stop::stop_static(b"HostPoll")
                        });
                        carrier_in(files, reactor, &mut route, taped.as_deref())
                    }
                    #[expect(
                        clippy::expect_used,
                        reason = "detach tapes every carrierless TCP socket"
                    )]
                    None => taped
                        .as_ref()
                        .expect("a replaying socket keeps its departed record")
                        .key(),
                };
                #[cfg(not(feature = "record"))]
                #[expect(
                    clippy::unwrap_used,
                    reason = "detach gives every TCP socket a carrier"
                )]
                let key = files
                    .sockets
                    .attach(carrier.take().unwrap())
                    .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostPoll"));
                if let Some(route) = route.take() {
                    files.tcp_routes.insert(key, route);
                }
                if let Some(hello) = hello.take() {
                    files.tls_hellos.insert(key, hello);
                }
                key
            }
        }
    }
}

#[cfg(feature = "record")]
fn opaque_departed(
    key: u64,
    route: Option<TcpRoute>,
    carrier: &hirsel_rt_reactor::SocketTransfer,
) -> Option<Box<crate::recording::Departed>> {
    if hirsel_rt_kernel::tasks::running::current_group().is_none() {
        return None;
    }
    let route = route?;
    let snapshot = match route.origin {
        super::TcpOrigin::Connected(addr) => hirsel_rt_kernel::unit::sockets::Snapshot::Stream {
            accepted: false,
            address: super::address_bytes(addr),
            local: 0,
            state: 0,
        },
        super::TcpOrigin::Accepted(local) => hirsel_rt_kernel::unit::sockets::Snapshot::Stream {
            accepted: true,
            address: carrier
                .peer_addr()
                .map(|addr| super::address_bytes(super::Address::from(addr)))
                .unwrap_or([0; 19]),
            local,
            state: 0,
        },
        super::TcpOrigin::Listener(_) => hirsel_rt_kernel::unit::sockets::Snapshot::Listener {
            address: carrier
                .local_addr()
                .map(|addr| super::address_bytes(super::Address::from(addr)))
                .unwrap_or([0; 19]),
        },
    };
    Some(Box::new(crate::recording::Departed {
        key,
        cell: 0,
        generation: 0,
        ordinal: 0,
        source: Some(route.provider),
        snapshot: Some(snapshot),
        arrival: None,
    }))
}

#[cfg(feature = "record")]
fn carrier_in(
    files: &host_file::Files,
    reactor: u64,
    route: &mut Option<TcpRoute>,
    taped: Option<&crate::recording::Departed>,
) -> u64 {
    let source = taped.and_then(|d| d.source()).or(route.map(|r| r.provider));
    let Some(tape) = files.net_tape else {
        if let (Some(route), Some(source)) = (route.as_mut(), source) {
            route.provider = source;
        }
        return reactor;
    };
    // A listener a unit without a recording sends has no source to name.
    let source =
        source.unwrap_or_else(|| hirsel_rt_kernel::run_stop::stop_static(b"UnitRecording"));
    match crate::recording::settle(&tape.provider, tape.handle(0), taped, source, reactor) {
        Some(carrier) => {
            if let Some(route) = route.as_mut() {
                route.provider = tape.provider;
            }
            carrier
        }
        None => reactor,
    }
}

enum SocketCrossing {
    InTransit(Vec<CrossedSocket>),
    Taken(Vec<u64>),
}

impl SocketCrossing {
    pub(crate) fn take(&mut self, files: &mut host_file::Files) {
        if let Self::InTransit(sockets) = self {
            let keys = sockets
                .drain(..)
                .map(|socket| socket.attach(files))
                .collect();
            *self = Self::Taken(keys);
        }
    }

    pub(crate) fn keys(&mut self, files: &mut host_file::Files) -> Vec<u64> {
        self.take(files);
        #[expect(clippy::unreachable, reason = "take always leaves Self::Taken")]
        let Self::Taken(keys) = self else {
            unreachable!()
        };
        std::mem::take(keys)
    }

    /// The recording's record of the socket in transit whose sender's
    /// carrier is `key`.
    #[cfg(feature = "record")]
    pub(crate) fn departed(&mut self, key: u64) -> Option<&mut crate::recording::Departed> {
        let Self::InTransit(sockets) = self else {
            return None;
        };
        sockets
            .iter_mut()
            .filter_map(|s| match s {
                CrossedSocket::Native { taped, .. } => taped.as_deref_mut(),
                #[cfg(feature = "sim-world")]
                CrossedSocket::SimWorld(_) => None,
            })
            .find(|d| d.key() == key)
    }

    pub(crate) fn discard(&mut self) -> Vec<u64> {
        match std::mem::replace(self, Self::Taken(Vec::new())) {
            Self::InTransit(_) => Vec::new(),
            Self::Taken(keys) => keys,
        }
    }
}

struct Transfer(std::sync::Mutex<SocketCrossing>);

impl CrossedSocket {
    pub(crate) fn transfer(sockets: Vec<Self>) -> hirsel_rt_kernel::unit::sockets::CrossingSockets {
        std::sync::Arc::new(Transfer(std::sync::Mutex::new(SocketCrossing::InTransit(
            sockets,
        ))))
    }
}

impl hirsel_rt_kernel::unit::sockets::SocketTransfer for Transfer {
    unsafe fn take(&self, registry: *mut hirsel_rt_reactor::Sockets) {
        // SAFETY: the destination unit supplied its pinned host registry.
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take(unsafe { &mut *host_file::Files::from_handle(registry) });
    }

    unsafe fn keys(&self, registry: *mut hirsel_rt_reactor::Sockets) -> Vec<u64> {
        // SAFETY: the caller owns the destination and takes the settled keys.
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys(unsafe { &mut *host_file::Files::from_handle(registry) })
    }

    fn discard(&self) -> Vec<u64> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .discard()
    }

    #[cfg(feature = "record")]
    fn visit_snapshot(
        &self,
        key: u64,
        visit: &mut hirsel_rt_kernel::unit::sockets::VisitSnapshot<'_>,
    ) {
        if let Some(record) = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .departed(key)
        {
            record.visit_snapshot(visit);
        }
    }
}
