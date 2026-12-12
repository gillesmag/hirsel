//! Host-side `Provider` vtables and crossing handles for world-level simulated
//! providers (`WorldSimNet`, `WorldSimUdp`, `WorldSimFs`) under `feature = "sim-world"`.
//!
//! Compiled strictly under `#[cfg(feature = "sim-world")]` (classified `"test-only"`
//! in `tools/buck2/production-features.json`) so production runtime archives link
//! zero simulator code.

use crate::{
    host_file::Files,
    net::{Address, NetworkRequest, TcpOptionRequest, TcpRoute, other_code},
    os_net::signal,
    provider::*,
    udp_net::SocketCharge,
};
use hirsel_core_net::tcp_options::{
    RxStampAbi, TcpEffectiveOptionsAbi, TcpInfoAbi, TcpOptionUpdate,
};
use hirsel_rt_kernel::{
    provider::{
        ABORT_DEADLINE, IoError, Outcome, Provider, Request, STEP_PENDING, Step, Wait,
        deadline::{DeadlineSite, Due},
    },
    sim_hooks::{self, SimClockId, SimNetAddr, SimObjectId, SimSocketMeta},
};
use std::{net::SocketAddr, sync::Arc};

/// High-bit tag for Unit-local `WorldSimNet` TCP socket/listener carrier keys.
///
/// Leaves bits `0..2` free for `net.split` halves (`| 1` read, `| 2` write) and
/// stays disjoint from OS reactor keys (`0..`), UDP (`1 << 60`), Shared (`1 << 62`),
/// and Proc (`1 << 63`).
pub const SIM_NET_TAG: u64 = 1 << 59;

/// Allocate a fresh aligned (`key & 3 == 0`) Unit-local carrier key for a
/// `WorldSimNet` socket or listener in `files`.
pub(crate) fn alloc_sim_net_key(files: &mut Files) -> u64 {
    files.next_sim_socket = files.next_sim_socket.wrapping_add(1);
    SIM_NET_TAG | (files.next_sim_socket << 2)
}

/// Convert between `crate::net::Address` and `hirsel_rt_kernel::sim_hooks::SimNetAddr`.
pub(crate) fn to_sim_addr(addr: Address) -> SimNetAddr {
    SimNetAddr {
        family: addr.family,
        hi: addr.hi,
        lo: addr.lo,
        port: addr.port,
    }
}

pub(crate) fn from_sim_addr(addr: SimNetAddr) -> Address {
    Address {
        family: addr.family,
        hi: addr.hi,
        lo: addr.lo,
        port: addr.port,
    }
}

/// In-transit descriptor for a `WorldSimNet` whole plain TCP socket or listener
/// crossing between Units (`CrossedSocket::SimWorld`).
pub(crate) struct SimSocketTransfer {
    pub(crate) id: SimObjectId,
    pub(crate) route: Option<TcpRoute>,
    pub(crate) hello: Option<Box<crate::tls_server::Hello>>,
    pub(crate) meta: Option<SimSocketMeta>,
}

/// Simulated UDP socket handle owned by `udp_net::Carrier::SimWorld`, retaining
/// the exact same `SocketCharge` / `SocketLedger` accounting as production sockets.
pub(crate) struct SimUdpHandle {
    pub(crate) id: SimObjectId,
    pub(crate) _charge: Arc<SocketCharge>,
    pub(crate) _intake: Option<Arc<SocketCharge>>,
}

impl Drop for SimUdpHandle {
    fn drop(&mut self) {
        sim_hooks::udp_release(self.id);
    }
}

/// Bind a per-run `SimWorld` reference on `RunGrants` (P1 §2.2, `sim-world` test-only).
pub fn bind_sim_world(
    grants: &crate::host_file::RunGrants,
    world: Arc<dyn std::any::Any + Send + Sync>,
) -> Result<(), Arc<dyn std::any::Any + Send + Sync>> {
    grants.set_sim_world(world)
}

/// Run sourced OS process setup on the calling simulated worker (`launch_sim_with`, `w = 1`).
///
/// # Safety
/// `input`, `parameter_names`, and `sources` remain pinned for the duration of the run.
pub unsafe fn run_sourced_sim(
    input: &crate::entry::OsConfig,
    parameter_names: *const hirsel_rt_kernel::process::View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
    omit_digest: bool,
    run: impl FnOnce(&hirsel_rt_kernel::process::Config, hirsel_rt_kernel::process::Entry) -> u8,
) -> u8 {
    let launch_metadata = if omit_digest {
        hirsel_core_ids::launch::Metadata::source
    } else {
        hirsel_rt_kernel::host::native_metadata
    };
    // SAFETY: forwarded caller contract.
    unsafe {
        crate::entry::scope::run_sourced_for_sim(
            input,
            parameter_names,
            sources,
            entry,
            launch_metadata,
            run,
        )
    }
}

/// Construct the host-side `Provider` vtable backed by `SimWorld::{net, udp}`.
pub fn net_provider() -> Provider {
    Provider {
        state: std::ptr::null_mut(),
        wait: sim_wait,
        issue: sim_net_issue,
        resume: sim_net_issue,
        abort: sim_net_abort,
        deliver: sim_deliver,
    }
}

/// Whether `provider` is the host-side `WorldSimNet` / `WorldSimUdp` provider.
pub fn owns_net(provider: &Provider) -> bool {
    std::ptr::fn_addr_eq(
        provider.issue,
        sim_net_issue as unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Step,
    )
}

/// Construct the host-side `Provider` vtable backed by `SimWorld::fs`.
pub fn fs_provider() -> Provider {
    Provider {
        state: std::ptr::null_mut(),
        wait: sim_wait,
        issue: sim_fs_issue,
        resume: sim_fs_issue,
        abort: sim_fs_abort,
        deliver: sim_deliver,
    }
}

/// Whether `provider` is the host-side `WorldSimFs` provider.
pub fn owns_fs(provider: &Provider) -> bool {
    std::ptr::fn_addr_eq(
        provider.issue,
        sim_fs_issue as unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Step,
    )
}

unsafe extern "C" fn sim_wait(_state: *mut u8, _request: *mut Request, _token: u64) -> Wait {
    Wait::default()
}

unsafe extern "C" fn sim_deliver(
    _state: *mut u8,
    _request: *mut Request,
    outcome: Outcome,
) -> Outcome {
    outcome
}

fn done(outcome: Outcome) -> Step {
    Step {
        outcome,
        ..Step::default()
    }
}

fn failed(error: IoError) -> Step {
    done(Outcome {
        error,
        ..Outcome::default()
    })
}

unsafe extern "C" fn sim_net_issue(_state: *mut u8, request: *mut Request, token: u64) -> Step {
    // SAFETY: `request` is pinned by the Hirsel `Provider` issue/resume contract.
    unsafe {
        let req = &mut *request;
        if udp_operation(req.operation) {
            return crate::udp_net::step(request, token);
        }
        if unix_operation(req.operation) {
            if req.operation == UNIX_CONNECT {
                let unix = &*req.path.cast::<crate::unix_net::UnixRequest<'_>>();
                return match sim_hooks::net_control(unix.root, unix.path) {
                    Ok(true) => failed(IoError { tag: 2, code: 0 }),
                    Ok(false) => failed(IoError { tag: 1, code: 0 }),
                    Err(err) => failed(err),
                };
            }
            return done(crate::os_net::error(libc::EOPNOTSUPP));
        }
        if req.operation == RESOLVE {
            let resolve = &mut *req.path.cast_mut().cast::<crate::resolve::ResolveRequest>();
            let Some(ref name) = resolve.name else {
                return done(crate::net::DENIED);
            };
            let max = crate::resolve::spare(&req.buffer);
            let normalized = name.text();
            return match sim_hooks::net_resolve(&normalized, max) {
                Ok(addrs) => {
                    let ips: Vec<std::net::IpAddr> = addrs
                        .into_iter()
                        .map(|a| SocketAddr::from(a).ip())
                        .collect();
                    done(crate::resolve::append(&mut req.buffer, &ips))
                }
                Err(err) => failed(err),
            };
        }

        let n = &mut *req.path.cast_mut().cast::<NetworkRequest>();
        let files = &mut *Files::from_handle(n.sockets);
        match req.operation {
            LISTEN => match sim_hooks::net_listen(to_sim_addr(n.address), n.backlog) {
                Ok((sim_id, bound)) => {
                    let key = alloc_sim_net_key(files);
                    files.sim_sockets.insert(key, sim_id);
                    n.address = from_sim_addr(bound);
                    done(Outcome {
                        value: key,
                        ..Outcome::default()
                    })
                }
                Err(err) => failed(err),
            },
            CONNECT => match sim_hooks::net_connect(to_sim_addr(n.address), n.public) {
                Ok((sim_id, remote)) => {
                    let key = alloc_sim_net_key(files);
                    files.sim_sockets.insert(key, sim_id);
                    n.address = from_sim_addr(remote);
                    done(Outcome {
                        value: key,
                        ..Outcome::default()
                    })
                }
                Err(err) => failed(err),
            },
            LOCAL_ADDR | PEER_ADDR => {
                let Some(&sim_id) = files.sim_sockets.get(&(req.handle & !3)) else {
                    return done(signal(5));
                };
                let res = if req.operation == LOCAL_ADDR {
                    sim_hooks::net_local_addr(sim_id)
                } else {
                    sim_hooks::net_peer_addr(sim_id)
                };
                match res {
                    Ok(addr) => {
                        n.address = from_sim_addr(addr);
                        done(Outcome::default())
                    }
                    Err(err) => failed(err),
                }
            }
            LISTEN_WITH => {
                let opt = &mut *req.path.cast_mut().cast::<TcpOptionRequest>();
                let Some((opts, _)) = opt.options.decode() else {
                    return done(other_code(libc::EINVAL as u32));
                };
                let stamp_clock = opt
                    .has_stamp_clock
                    .then_some(SimClockId(opt.stamp_clock_id));
                match sim_hooks::net_listen_with(
                    to_sim_addr(n.address),
                    n.backlog,
                    opts,
                    stamp_clock,
                ) {
                    Ok((sim_id, bound)) => {
                        let key = alloc_sim_net_key(files);
                        files.sim_sockets.insert(key, sim_id);
                        n.address = from_sim_addr(bound);
                        done(Outcome {
                            value: key,
                            ..Outcome::default()
                        })
                    }
                    Err(err) => failed(err),
                }
            }
            CONNECT_WITH => {
                let opt = &mut *req.path.cast_mut().cast::<TcpOptionRequest>();
                let Some((opts, _)) = opt.options.decode() else {
                    return done(other_code(libc::EINVAL as u32));
                };
                let stamp_clock = opt
                    .has_stamp_clock
                    .then_some(SimClockId(opt.stamp_clock_id));
                match sim_hooks::net_connect_with(
                    to_sim_addr(n.address),
                    n.public,
                    opts,
                    stamp_clock,
                ) {
                    Ok((sim_id, remote)) => {
                        let key = alloc_sim_net_key(files);
                        files.sim_sockets.insert(key, sim_id);
                        n.address = from_sim_addr(remote);
                        done(Outcome {
                            value: key,
                            ..Outcome::default()
                        })
                    }
                    Err(err) => failed(err),
                }
            }
            TCP_SET_OPTION => {
                let Some(&sim_id) = files.sim_sockets.get(&(req.handle & !3)) else {
                    return done(signal(5));
                };
                let opt = &*req.path.cast::<TcpOptionRequest>();
                let Some(update) = TcpOptionUpdate::decode_abi(
                    opt.update_kind,
                    opt.update_a0,
                    opt.update_a1,
                    opt.update_a2,
                ) else {
                    return done(other_code(libc::EINVAL as u32));
                };
                match sim_hooks::net_tcp_set_option(sim_id, update) {
                    Ok(()) => done(Outcome::default()),
                    Err(err) => failed(err),
                }
            }
            TCP_QUICK_ACK => {
                let Some(&sim_id) = files.sim_sockets.get(&(req.handle & !3)) else {
                    return done(signal(5));
                };
                match sim_hooks::net_tcp_quick_ack(sim_id) {
                    Ok(()) => done(Outcome::default()),
                    Err(err) => failed(err),
                }
            }
            TCP_OPTIONS => {
                let Some(&sim_id) = files.sim_sockets.get(&(req.handle & !3)) else {
                    return done(signal(5));
                };
                let opt = &*req.path.cast::<TcpOptionRequest>();
                match sim_hooks::net_tcp_options(sim_id) {
                    Ok(eff) => {
                        if !opt.effective_out.is_null() {
                            opt.effective_out
                                .write(TcpEffectiveOptionsAbi::encode(&eff));
                        }
                        done(Outcome::default())
                    }
                    Err(err) => failed(err),
                }
            }
            TCP_INFO | READ_INFO | WRITE_INFO => {
                let Some(&sim_id) = files.sim_sockets.get(&(req.handle & !3)) else {
                    return done(signal(5));
                };
                let opt = &*req.path.cast::<TcpOptionRequest>();
                match sim_hooks::net_tcp_info(sim_id) {
                    Ok(info) => {
                        if !opt.info_out.is_null() {
                            opt.info_out.write(TcpInfoAbi::encode(&info));
                        }
                        done(Outcome::default())
                    }
                    Err(err) => failed(err),
                }
            }
            ACCEPT | RECV_READY | RECV_BOUNDED | RECV_STAMPED | SEND_PAIR => {
                let Some(&sim_id) = files.sim_sockets.get(&(req.handle & !3)) else {
                    return done(signal(5));
                };
                sim_hooks::net_abort(sim_id, token);
                let due = DeadlineSite::Provider.query(n.until, token);
                let attempt = match req.operation {
                    ACCEPT => sim_hooks::net_accept(sim_id, token).map(|opt| {
                        opt.map(|(peer_id, peer_addr)| {
                            let key = alloc_sim_net_key(files);
                            files.sim_sockets.insert(key, peer_id);
                            n.address = from_sim_addr(peer_addr);
                            Outcome {
                                value: key,
                                ..Outcome::default()
                            }
                        })
                    }),
                    RECV_READY => sim_hooks::net_recv_ready(sim_id, token)
                        .map(|ready| ready.then(Outcome::default)),
                    RECV_BOUNDED => {
                        let b = &mut req.buffer;
                        let spare = b.capacity.saturating_sub(b.len);
                        let slice = if spare == 0 {
                            &mut [][..]
                        } else {
                            std::slice::from_raw_parts_mut(b.data.add(b.len), spare)
                        };
                        sim_hooks::net_recv(sim_id, slice, token).map(|opt| {
                            opt.map(|count| {
                                b.len += count;
                                Outcome {
                                    value: count as u64,
                                    ..Outcome::default()
                                }
                            })
                        })
                    }
                    RECV_STAMPED => {
                        let opt_req = &*req.path.cast::<TcpOptionRequest>();
                        let b = &mut req.buffer;
                        let spare = b.capacity.saturating_sub(b.len);
                        let slice = if spare == 0 {
                            &mut [][..]
                        } else {
                            std::slice::from_raw_parts_mut(b.data.add(b.len), spare)
                        };
                        sim_hooks::net_recv_stamped(sim_id, slice, token).map(|opt| {
                            opt.map(|(count, stamp)| {
                                b.len += count;
                                if !opt_req.rx_stamp_out.is_null() {
                                    opt_req.rx_stamp_out.write(RxStampAbi::encode(stamp));
                                }
                                Outcome {
                                    value: count as u64,
                                    ..Outcome::default()
                                }
                            })
                        })
                    }
                    SEND_PAIR => {
                        let prefix = crate::tls::bytes(&req.buffer);
                        let tail = if n.send_tail.is_null() {
                            &[][..]
                        } else {
                            crate::tls::bytes(&*n.send_tail)
                        };
                        sim_hooks::net_send(sim_id, prefix, tail, token).map(|opt| {
                            opt.map(|count| Outcome {
                                value: count as u64,
                                ..Outcome::default()
                            })
                        })
                    }
                    _ => unreachable!(),
                };
                match attempt {
                    Ok(Some(outcome)) => done(outcome),
                    Ok(None) => {
                        if due == Due::Passed {
                            sim_hooks::net_abort(sim_id, token);
                            done(signal(6))
                        } else {
                            Step {
                                kind: STEP_PENDING,
                                deadline_ns: due.host().unwrap_or(0),
                                ..Step::default()
                            }
                        }
                    }
                    Err(err) => failed(err),
                }
            }
            _ => done(crate::os_net::error(libc::EOPNOTSUPP)),
        }
    }
}

unsafe extern "C" fn sim_net_abort(
    _state: *mut u8,
    request: *mut Request,
    token: u64,
    reason: u8,
) -> Outcome {
    // SAFETY: pinned request contract on abort.
    unsafe {
        let req = &*request;
        if udp_operation(req.operation) {
            return crate::udp_net::abort(request, token, reason);
        }
        if matches!(
            req.operation,
            ACCEPT | RECV_READY | RECV_BOUNDED | RECV_STAMPED | SEND_PAIR
        ) {
            let n = &*req.path.cast::<NetworkRequest>();
            if !n.sockets.is_null() {
                let files = &*Files::from_handle(n.sockets);
                if let Some(&sim_id) = files.sim_sockets.get(&(req.handle & !3)) {
                    sim_hooks::net_abort(sim_id, token);
                }
            }
        }
        if reason == ABORT_DEADLINE {
            signal(6)
        } else {
            signal(7)
        }
    }
}

unsafe extern "C" fn sim_fs_issue(_state: *mut u8, request: *mut Request, token: u64) -> Step {
    sim_hooks::fs_request(request, token)
}

unsafe extern "C" fn sim_fs_abort(
    _state: *mut u8,
    request: *mut Request,
    token: u64,
    reason: u8,
) -> Outcome {
    sim_hooks::fs_abort(request, token, reason)
}

/// Report table mutations independently of WorldSimNet ownership transitions.
#[derive(Default)]
pub struct SimSocketTable(crate::host_file::LazyMap<SimObjectId>);

impl std::ops::Deref for SimSocketTable {
    type Target = crate::host_file::LazyMap<SimObjectId>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl SimSocketTable {
    pub fn insert(&mut self, key: u64, id: SimObjectId) -> Option<SimObjectId> {
        let old = self.0.insert(key, id);
        assert!(old.is_none());
        let _ = sim_hooks::handover(sim_hooks::SimHandoverOp::Bind(key, id));
        old
    }

    pub(crate) fn remove(&mut self, key: &u64) -> Option<SimObjectId> {
        let id = self.0.remove(key)?;
        let _ = sim_hooks::handover(sim_hooks::SimHandoverOp::Unbind(id));
        Some(id)
    }

    pub(crate) fn drain_values(&mut self) -> Vec<SimObjectId> {
        let ids = self.0.drain_values();
        for &id in &ids {
            let _ = sim_hooks::handover(sim_hooks::SimHandoverOp::Unbind(id));
        }
        ids
    }
}
