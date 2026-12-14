//! NET-21 launcher escrow. All ids, scopes and faults belong to one SimWorld.
//! Dormant descriptors have keys but no Files entry until the activation fence.
use crate::{
    SimAllowances, SimClockId, SimNetOwner, SimObjectId, SimOsProfile, SimSocketId, SimTcpEndpoint,
    SimUnitId, SimWorld, WorldSimNet,
};
use hirsel_core_net::{AddressDirection, Rule, handover_wire::Origin, tcp_options::SocketCeiling};
use hirsel_rt_kernel::sim_hooks::{SimHandoverItem, SimHandoverReply};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    WarmOverlap,
    EscrowAcrossReap,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fault {
    #[default]
    None,
    KillOldInEscrow,
    HangOldAtCommit,
    KillNewBeforePrepared,
    DropBrokerBeforeCommit,
    DropBrokerBetweenFencedAndActivate,
    VersionSkew,
    ExhaustFdHeadroom,
    ForceForeignOld,
    KillOldDuringOffer,
    KillNewAfterCommit,
    LingerOld,
    ResetInEscrow,
    RejectMemory,
}

#[derive(Default)]
pub struct SimProcessScope {
    pub allowances: SimAllowances,
    pub rules: Vec<Rule>,
    pub ceiling: Option<SocketCeiling>,
    pub clock: Option<SimClockId>,
    pub foreign: bool,
    pub fd_headroom: usize,
}

impl SimProcessScope {
    fn admit(&mut self, net: &WorldSimNet, item: &SimHandoverItem) -> Result<(), u8> {
        let id = SimSocketId(item.socket);
        let meta = net.socket_meta(id).ok_or(4u8)?;
        let (direction, addr) = match item.origin {
            Origin::Connected(a) if item.peer == Some(a) => (AddressDirection::Connect, a),
            Origin::Accepted(p) | Origin::Listener(p) if p == item.local.port() => {
                (AddressDirection::Listen, item.local)
            }
            _ => return Err(7),
        };
        let a = crate::SimNetAddr::from(addr);
        let effective = net.tcp_options(id, &self.allowances).map_err(|_| 4u8)?;
        let scale = if self.allowances.os_profile == SimOsProfile::Linux {
            2
        } else {
            1
        };
        let verified = hirsel_core_net::tcp_options::TcpOptions {
            recv_bytes: meta
                .options
                .recv_bytes
                .max(effective.recv_bytes_actual.div_ceil(scale)),
            send_bytes: meta
                .options
                .send_bytes
                .max(effective.send_bytes_actual.div_ceil(scale)),
            ..meta.options
        };
        if !self
            .rules
            .iter()
            .any(|r| r.permits(direction, a.family, a.hi, a.lo, a.port))
            || (meta.options.stamps.is_some() && self.clock.is_none())
            || self.ceiling.is_some_and(|c| !c.permits_tcp(&verified))
        {
            return Err(7);
        }
        let charge =
            crate::net::options::check_tcp_open_allowances(&mut self.allowances, &meta.options)
                .map_err(|e| {
                    if e == crate::NET_ERR_OPTION_UNSUPPORTED {
                        9u8
                    } else {
                        8u8
                    }
                })?;
        assert_eq!(charge, meta.kernel_charge);
        Ok(())
    }
}

#[derive(Default, Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum Phase {
    #[default]
    Idle,
    Hello,
    Requested,
    Staging,
    Preflight,
    Escrow,
    Delivering,
    Prepared,
    Commit,
    Fenced,
    Reopen,
    Abort(u8),
    Lost,
    Active,
}

#[derive(Default)]
pub struct SimHandoverBroker {
    pub(super) id: u64,
    pub(super) mode: Mode,
    pub(super) fault: Fault,
    pub(super) phase: Phase,
    pub(super) old: SimUnitId,
    pub(super) new: Option<SimUnitId>,
    pub(super) old_reaped: bool,
    pub(super) claim_cancelled: bool,
    pub(super) candidate_limit: Option<u64>,
    pub(super) items: Vec<SimHandoverItem>,
    pub(super) adopted: Vec<u64>,
    pub(super) claimed: BTreeSet<SimUnitId>,
    // Processes whose ChildHello is current: a pending claim, or an export
    // opt-in by wait_request. Activation ends the claim's hello.
    pub(super) hello: BTreeSet<SimUnitId>,
    pub(super) waiting: BTreeSet<SimUnitId>,
    pub(super) scopes: BTreeMap<SimUnitId, SimProcessScope>,
    pub(super) roots: BTreeMap<SimUnitId, SimUnitId>,
    // Independent of endpoint.owner: a mutation log of the actual Files tables.
    pub(super) files: BTreeMap<SimObjectId, (SimUnitId, u64)>,
    // Charges follow a process across ordinary intra-process Unit crossings.
    pub(super) unfunded: BTreeSet<SimSocketId>,
    pub(super) payer: BTreeMap<SimSocketId, SimUnitId>,
}

impl SimHandoverBroker {
    pub(super) fn root(&self, unit: SimUnitId) -> SimUnitId {
        self.roots.get(&unit).copied().unwrap_or(unit)
    }

    pub(super) fn across(&self) -> bool {
        self.mode == Mode::EscrowAcrossReap || self.fault == Fault::KillOldInEscrow
    }

    pub(super) fn control(
        &mut self,
        unit: SimUnitId,
        args: &[&str],
        defaults: &mut SimAllowances,
    ) -> bool {
        if !matches!(
            self.phase,
            Phase::Idle | Phase::Active | Phase::Lost | Phase::Abort(_)
        ) {
            return false;
        }
        match args {
            ["os", profile] => {
                defaults.os_profile = match *profile {
                    "linux" => SimOsProfile::Linux,
                    "darwin" => SimOsProfile::Darwin,
                    _ => return false,
                }
            }
            ["allow", limit] => {
                let Ok(n) = limit.parse() else { return false };
                self.candidate_limit = Some(n);
            }
            ["start", mode, fault] => {
                let mode = match *mode {
                    "warm" => Mode::WarmOverlap,
                    "reap" => Mode::EscrowAcrossReap,
                    _ => return false,
                };
                let fault = match *fault {
                    "none" => Fault::None,
                    "kill-old" => Fault::KillOldInEscrow,
                    "hang" => Fault::HangOldAtCommit,
                    "kill-new" => Fault::KillNewBeforePrepared,
                    "drop-before" => Fault::DropBrokerBeforeCommit,
                    "drop-after" => Fault::DropBrokerBetweenFencedAndActivate,
                    "skew" => Fault::VersionSkew,
                    "fds" => Fault::ExhaustFdHeadroom,
                    "foreign" => Fault::ForceForeignOld,
                    "partial" => Fault::KillOldDuringOffer,
                    "late" => Fault::KillNewAfterCommit,
                    "linger" => Fault::LingerOld,
                    "reset" => Fault::ResetInEscrow,
                    "memory" => Fault::RejectMemory,
                    _ => return false,
                };
                self.id += 1;
                self.mode = mode;
                self.fault = fault;
                self.phase = Phase::Hello;
                self.old = unit;
                self.new = None;
                self.old_reaped = false;
                self.claim_cancelled = false;
                self.roots.insert(unit, unit);
                self.items.clear();
                self.adopted.clear();
                self.claimed.clear();
                let scope = self.scopes.entry(unit).or_insert_with(|| SimProcessScope {
                    allowances: SimAllowances {
                        tcp_reserved_bytes: 0,
                        ..*defaults
                    },
                    ..Default::default()
                });
                scope.foreign = fault == Fault::ForceForeignOld;
                scope.fd_headroom = if fault == Fault::ExhaustFdHeadroom {
                    0
                } else {
                    4096
                };
                scope.allowances.os_profile = defaults.os_profile;
            }
            _ => return false,
        }
        true
    }

    pub(super) fn check(&self, net: &WorldSimNet, defaults: &SimAllowances) {
        if self.id == 0 {
            return;
        }
        net.check_streams();
        for (&id, &(unit, _)) in &self.files {
            if let Some(ep) = net.endpoint(SimSocketId(id)) {
                assert_eq!(
                    ep.owner(),
                    SimNetOwner::Unit(unit),
                    "socket {id:?} has a stale Files binding"
                );
            }
        }
        let mut totals = BTreeMap::<Option<SimUnitId>, u64>::new();
        for (&id, ep) in net.sockets() {
            if let SimNetOwner::Escrowed(request) = ep.owner() {
                assert_eq!(request, self.id);
                assert!(!self.files.contains_key(&id.0));
            }
            let charge = match ep {
                SimTcpEndpoint::Listener(l) => l.kernel_charge,
                SimTcpEndpoint::Stream(s) => {
                    if let Some(SimTcpEndpoint::Stream(peer)) = net.endpoint(s.peer) {
                        assert_eq!(
                            s.bytes_sent,
                            peer.bytes_received + s.outgoing.len() as u64 + s.black_holed_bytes,
                            "stream {id:?} lost or duplicated bytes"
                        );
                    }
                    assert_eq!(
                        s.landed,
                        s.landed_stamps.iter().map(|(n, _)| n).sum::<usize>()
                    );
                    assert!(s.landed <= s.outgoing.len());
                    s.kernel_charge
                }
            };
            if self.unfunded.contains(&id) {
                assert_eq!(ep.owner(), SimNetOwner::Escrowed(self.id));
                continue;
            }
            *totals.entry(self.payer.get(&id).copied()).or_default() += charge;
        }
        assert_eq!(
            totals.remove(&None).unwrap_or_default(),
            defaults.tcp_reserved_bytes
        );
        for (&root, scope) in &self.scopes {
            let mut expected = totals.remove(&Some(root)).unwrap_or_default();
            if self.new == Some(root)
                && matches!(
                    self.phase,
                    Phase::Delivering | Phase::Prepared | Phase::Commit | Phase::Fenced
                )
            {
                expected += self
                    .items
                    .iter()
                    .map(|item| {
                        net.socket_meta(SimSocketId(item.socket))
                            .unwrap()
                            .kernel_charge
                    })
                    .sum::<u64>();
            }
            assert_eq!(
                expected, scope.allowances.tcp_reserved_bytes,
                "process {root:?} TCP reservation"
            );
        }
        assert!(totals.is_empty());
    }
}

impl SimWorld {
    pub(super) fn tcp_scope(
        &mut self,
        unit: Option<SimUnitId>,
    ) -> (&mut WorldSimNet, &mut SimAllowances) {
        let scope = unit
            .map(|u| self.handover.root(u))
            .and_then(|u| self.handover.scopes.get_mut(&u));
        (
            &mut self.net,
            scope.map_or(&mut self.allowances, |s| &mut s.allowances),
        )
    }

    pub(super) fn remember_charge(&mut self, id: SimSocketId, unit: Option<SimUnitId>) {
        if let Some(root) = unit.map(|u| self.handover.root(u))
            && self.handover.scopes.contains_key(&root)
        {
            self.handover.payer.insert(id, root);
        }
    }

    pub(super) fn reserve_claim(
        &mut self,
        unit: SimUnitId,
        rules: Vec<Rule>,
        ceiling: Option<SocketCeiling>,
        clock: Option<SimClockId>,
    ) -> Result<(), u8> {
        let b = &mut self.handover;
        let reopening = b.phase == Phase::Reopen;
        let mut scope = SimProcessScope {
            rules,
            ceiling,
            clock,
            fd_headroom: 4096,
            foreign: false,
            allowances: SimAllowances {
                tcp_reserved_bytes: 0,
                ..self.allowances
            },
        };
        if !reopening {
            if let Some(n) = b.candidate_limit {
                scope.allowances.tcp_kernel_bytes = n;
            }
            if b.fault == Fault::KillNewBeforePrepared {
                return Err(13);
            }
        }
        if b.items.len() > scope.fd_headroom {
            return Err(8);
        }
        // Validate and reserve in a private copy. Publish only after every item passed.
        for item in &b.items {
            scope.admit(&self.net, item)?;
        }
        if !reopening && b.fault == Fault::RejectMemory {
            return Err(8);
        }
        b.roots.insert(unit, unit);
        b.scopes.insert(unit, scope);
        b.hello.insert(unit);
        b.new = Some(unit);
        b.phase = Phase::Delivering;
        b.adopted.clear();
        Ok(())
    }

    // After OLD's fence only the launcher holds descriptors. NEW has either
    // reserved its own copy already, or will do so on a later reopen claim.
    pub(super) fn refund_fenced(&mut self) {
        let b = &mut self.handover;
        for item in &b.items {
            let id = SimSocketId(item.socket);
            let charge = self.net.socket_meta(id).unwrap().kernel_charge;
            let payer = b.payer.remove(&id);
            let old = payer
                .and_then(|p| b.scopes.get_mut(&p))
                .map_or(&mut self.allowances, |s| &mut s.allowances);
            assert!(old.tcp_reserved_bytes >= charge);
            old.release_tcp(charge);
            assert!(b.unfunded.insert(id));
        }
    }

    pub(super) fn attach_batch(
        &mut self,
        unit: SimUnitId,
        rollback: Option<u8>,
    ) -> SimHandoverReply {
        let b = &mut self.handover;
        let mut attached = Vec::new();
        for (i, item) in b.items.iter().enumerate() {
            let id = SimSocketId(item.socket);
            let key = if rollback.is_some() {
                item.key
            } else {
                b.adopted[i]
            };
            if rollback.is_none() {
                assert!(b.unfunded.remove(&id));
                b.payer.insert(id, unit);
            }
            let edge = self.net.leave_escrow(id, b.id, unit, key);
            attached.push((key, item.socket, edge));
        }
        if rollback.is_none() {
            b.hello.remove(&unit);
            b.phase = Phase::Active;
        }
        SimHandoverReply::Attach(attached, rollback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SimClockConfig, SimCoordinator, SimEventSeq, SimNetConfig};
    use hirsel_core_net::tcp_options::{
        TcpOptions, TimestampConfig, TimestampDomain, TimestampMask,
    };

    #[test]
    fn escrow_keeps_fifo_edges_and_exact_stamps_through_partial_reads() {
        for destination in [SimUnitId(1), SimUnitId(2)] {
            let mut c = SimCoordinator::new(9577);
            let cid = c.create_clock(SimClockConfig {
                start_mono_ns: 42,
                start_wall_ms: 9,
                rate_ppm: 1000,
                auto_advance: true,
            });
            let w = &mut c.world;
            let old = SimUnitId(1);
            let peer = SimUnitId(3);
            let [listener, client, server, next, queued] =
                [1, 2, 3, 4, 5].map(|n| SimSocketId(SimObjectId(n)));
            let opts = TcpOptions {
                recv_bytes: 4096,
                stamps: Some(TimestampConfig {
                    domain: TimestampDomain::Software,
                    mask: TimestampMask {
                        rx: true,
                        tx_sched: false,
                        tx_sw: false,
                        tx_hw: false,
                        tx_ack: false,
                    },
                }),
                ..TcpOptions::defaults()
            };
            let n = &mut w.net;
            n.set_config(SimNetConfig {
                latency_ns: 1000,
                ..Default::default()
            });
            let addr = n
                .listen_with(
                    listener,
                    SimNetOwner::Unit(old),
                    "127.0.0.1:0".parse().unwrap(),
                    4,
                    opts,
                    Some(cid),
                    Some(&mut w.allowances),
                )
                .unwrap();
            n.connect(client, server, SimNetOwner::Unit(peer), addr, false)
                .unwrap();
            n.accept_with(
                listener,
                SimNetOwner::Unit(old),
                0,
                Some(old),
                Some(&mut w.allowances),
            )
            .unwrap()
            .unwrap();
            n.send(client, b"ab", b"c", 1000, SimEventSeq(1), 0, Some(peer))
                .unwrap();
            n.escrow(listener, 7, old);
            n.escrow(server, 7, old);
            assert!(n.recv(server, &mut [0; 1], 0, Some(old)).is_err());
            assert!(
                n.send(
                    server,
                    b"x",
                    &[],
                    1500,
                    SimEventSeq(2),
                    0,
                    Some(destination)
                )
                .is_err()
            );
            assert!(n.land_flight(2000, SimEventSeq(1)).is_empty());
            n.send(client, b"d", b"ef", 2500, SimEventSeq(3), 0, Some(peer))
                .unwrap();
            assert!(n.land_flight(3500, SimEventSeq(3)).is_empty());
            n.release(client, 2);
            n.connect(next, queued, SimNetOwner::Unit(peer), addr, false)
                .unwrap();
            assert!(
                n.accept(listener, SimNetOwner::Unit(old), 0, Some(old))
                    .is_err()
            );
            n.check_streams();
            assert!(n.leave_escrow(listener, 7, destination, 4).is_readable());
            assert!(n.leave_escrow(server, 7, destination, 8).is_readable());
            assert_eq!(
                n.accept(
                    listener,
                    SimNetOwner::Unit(destination),
                    0,
                    Some(destination)
                )
                .unwrap()
                .unwrap()
                .0,
                queued
            );
            let mut buf = [0; 2];
            for (bytes, at) in [(b"ab", 2000), (b"cd", 3500), (b"ef", 3500)] {
                let (count, stamp) = n
                    .recv_stamped(
                        server,
                        &mut buf,
                        0,
                        Some(destination),
                        &w.clock,
                        &w.allowances,
                    )
                    .unwrap()
                    .0
                    .unwrap();
                assert_eq!(count, 2);
                assert_eq!(&buf, bytes);
                assert_eq!(stamp.unwrap().ns, w.clock.read_stamp_ns(cid, at));
                n.check_streams();
            }
            assert_eq!(
                n.recv(server, &mut buf, 0, Some(destination)).unwrap().0,
                Some(0)
            );
        }
    }
}
