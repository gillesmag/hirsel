use super::session::{
    CleanupFailure, Group, HandoverDecision, HandoverRefusal as Refused, Launch, Mode,
};
use super::spawn::RunningChild;
use hirsel_config_schema::launch::HandoverLimits;
use hirsel_core_net::handover_wire::{Frame::*, *};
use std::collections::BTreeMap;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};

const VERSION: (u16, u16) = (HANDOVER_WIRE_V1, TCP_OPTION_LAYOUT_V1);
const OFFER_MS: u64 = 5000;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    BeforeCommit(Refused),
    Decided(HandoverDecision, Cleanup),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Cleanup {
    Pending,
    Completed,
    Failed(CleanupFailure),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Claim {
    Unavailable(Refused),
    Retained(Refused),
    Consumed(Activation),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Activation {
    Delivered(u32),
    Lost,
}

impl From<io::Error> for Refused {
    fn from(_: io::Error) -> Self {
        Self::Failed
    }
}
type Result<T> = std::result::Result<T, Refused>;

pub(super) trait Custody {
    fn reap(&mut self, grace: Duration, terminate: bool) -> io::Result<()>;
}

impl Custody for RunningChild {
    fn reap(&mut self, grace: Duration, terminate: bool) -> io::Result<()> {
        // Keep the leader unreaped until Darwin has signalled its entire
        // process group. Its PID cannot be reused during that interval.
        let wait = |duration| {
            let end = Instant::now() + duration;
            while !self.process.exited() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        wait(grace);
        if terminate && !self.process.exited() {
            self.signal(libc::SIGTERM)?;
            wait(Duration::from_millis(100));
        }
        if crate::host::KILL_INCLUDES_GROUP || !self.process.exited() {
            self.signal(libc::SIGKILL)?;
        }
        let deadline = super::cgroup::drain_deadline();
        self.wait_leader(Some(deadline))?;
        if let Some(group) = &self.group {
            self.oom_kills = group.oom_kills();
            group.kill_and_wait_empty(deadline)?;
        }
        Ok(())
    }
}

pub(super) struct Endpoint {
    pub wire: Channel,
    pub foreign: bool,
    pub claimant: bool,
    pub hello: bool,
}

impl Endpoint {
    pub fn compatible(&mut self, end: Instant) -> Result<()> {
        if !self.hello {
            match self.wire.receive(Channel::deadline(end))?.0 {
                ChildHello {
                    wire_version,
                    tcp_option_layout_version,
                    ..
                } if (wire_version, tcp_option_layout_version) == VERSION => self.hello = true,
                _ => return Err(Refused::VersionMismatch),
            }
        }
        Ok(())
    }

    /// An exporter consents only with a ChildHello already sent while serving.
    /// A claim's hello ended at activation, so silence refuses without waiting.
    pub fn participating(&mut self) -> Result<()> {
        if self.claimant {
            return Err(Refused::Failed);
        }
        if !self.hello {
            match self.wire.try_receive()? {
                Some((
                    ChildHello {
                        wire_version,
                        tcp_option_layout_version,
                        ..
                    },
                    None,
                )) if (wire_version, tcp_option_layout_version) == VERSION => self.hello = true,
                Some((ChildHello { .. }, None)) => return Err(Refused::VersionMismatch),
                _ => return Err(Refused::Failed),
            }
        }
        Ok(())
    }

    fn ready(&mut self, end: Instant) -> Result<u32> {
        if !self.claimant {
            return Err(Refused::Failed);
        }
        self.compatible(end)?;
        match self.wire.receive(Channel::deadline(end))?.0 {
            ClaimStart { fd_headroom } => Ok(fd_headroom),
            _ => Err(Refused::Failed),
        }
    }

    fn abort(&self, id: u64, reason: &Refused) {
        let (reason_tag, detail) = match reason {
            Refused::Rejected(message) => (1, message.clone()),
            Refused::VersionMismatch => (2, String::new()),
            Refused::HeadroomExhausted => (3, String::new()),
            _ => (0, String::new()),
        };
        let _ = self.wire.send(
            &HandoverAbort {
                id,
                reason_tag,
                detail,
            },
            None,
            Channel::deadline(Instant::now() + Duration::from_millis(500)),
        );
    }
}

struct Item {
    fd: OwnedFd,
    meta: HandoverSocketMeta,
    state: Vec<u8>,
}

struct LauncherEscrow {
    id: u64,
    expires: Instant,
    items: Vec<Item>,
    total: u64,
}

impl LauncherEscrow {
    fn collect(
        limits: HandoverLimits,
        old: &mut Endpoint,
        id: u64,
        headroom: u32,
        end: Instant,
    ) -> Result<Self> {
        if id == 0 || !old.hello {
            return Err(Refused::Failed);
        }
        let wire = &mut old.wire;
        wire.send(
            &HandoverRequest {
                id,
                deadline_ms: OFFER_MS,
                max_sockets: limits.max_sockets,
                max_socket_state_bytes: limits.max_socket_state_bytes,
                max_total_state_bytes: limits.max_total_state_bytes,
            },
            None,
            Channel::deadline(end),
        )?;
        let (count, total) = match wire.receive(Channel::deadline(end))?.0 {
            OfferBegin {
                id: i,
                count,
                total_state_bytes,
            } if i == id
                && count <= limits.max_sockets
                && total_state_bytes <= limits.max_total_state_bytes =>
            {
                (count, total_state_bytes)
            }
            OfferDecline { id: i, reason } if i == id => return Err(Refused::Rejected(reason)),
            _ => return Err(Refused::Failed),
        };
        if count > headroom.min(fd_headroom(256)) {
            return Err(Refused::HeadroomExhausted);
        }
        wire.send(&OfferGo { id }, None, Channel::deadline(end))?;
        let mut items = Vec::with_capacity(count as usize);
        let mut left = total;
        for expected in 0..count {
            let (
                OfferItem {
                    id: i,
                    seq,
                    meta,
                    state,
                },
                Some(fd),
            ) = wire.receive(Channel::deadline(end))?
            else {
                return Err(Refused::Failed);
            };
            if i != id || seq != expected || state.len() > limits.max_socket_state_bytes as usize {
                return Err(Refused::Failed);
            }
            left = left
                .checked_sub(state.len() as u64)
                .ok_or(Refused::Failed)?;
            items.push(Item { fd, meta, state });
        }
        if left != 0 || wire.receive(Channel::deadline(end))?.0 != (OfferEnd { id }) {
            return Err(Refused::Failed);
        }
        Ok(Self {
            id,
            expires: Instant::now(),
            items,
            total,
        })
    }

    fn deliver(&self, new: &mut Endpoint, headroom: u32, end: Instant) -> Result<()> {
        let wire = &mut new.wire;
        let id = self.id;
        let count = self.items.len() as u32;
        if count > headroom {
            return Err(Refused::HeadroomExhausted);
        }
        wire.send(
            &DeliverBegin {
                id,
                count,
                total_state_bytes: self.total,
            },
            None,
            Channel::deadline(end),
        )?;
        // A claimant can reject the first item while the launcher is still
        // sending the rest. Preserve that diagnostic even on a broken pipe.
        let sent = (|| -> io::Result<()> {
            for (seq, item) in self.items.iter().enumerate() {
                wire.send(
                    &DeliverItem {
                        id,
                        seq: seq as u32,
                        meta: item.meta,
                        state: item.state.clone(),
                    },
                    Some(item.fd.as_fd()),
                    Channel::deadline(end),
                )?;
            }
            wire.send(&DeliverEnd { id }, None, Channel::deadline(end))
        })();
        match wire.receive(Channel::deadline(end))?.0 {
            HandoverPrepared { id: i } if i == id && sent.is_ok() => Ok(()),
            HandoverReject { id: i, detail, .. } if i == id => Err(Refused::Rejected(detail)),
            _ => Err(Refused::Failed),
        }
    }

    fn activate(self, new: &mut Endpoint) -> Activation {
        let id = self.id;
        let count = self.items.len() as u32;
        drop(self);
        if new
            .wire
            .send(
                &HandoverActivate { id },
                None,
                Channel::deadline(Instant::now() + Duration::from_secs(1)),
            )
            .is_err()
        {
            return Activation::Lost;
        }
        new.claimant = false;
        new.hello = false;
        Activation::Delivered(count)
    }
}

pub(super) enum Schedule {
    WarmOverlap,
    EscrowAcrossReap,
}

#[derive(Default)]
pub(super) struct HandoverBroker {
    held: BTreeMap<Group, LauncherEscrow>,
    pub(super) limits: HandoverLimits,
}

pub(super) fn allowed(launch: &Launch) -> bool {
    launch.recording.is_none() && matches!(launch.mode, Mode::Serving(..))
}

impl HandoverBroker {
    pub fn next_expiry(&self) -> Option<Instant> {
        self.held.values().map(|e| e.expires).min()
    }
    pub fn expire(&mut self, now: Instant) {
        self.held.retain(|_, e| e.expires > now);
    }
    pub fn discard(&mut self, group: &Group) {
        self.held.remove(group);
    }

    fn fence(
        &self,
        old: &mut Endpoint,
        process: &mut impl Custody,
        id: u64,
        schedule: Schedule,
    ) -> io::Result<bool> {
        let end = Instant::now() + Duration::from_millis(self.limits.fence_timeout_ms);
        let sent = old
            .wire
            .send(&HandoverCommit { id }, None, Channel::deadline(end))
            .is_ok();
        if sent
            && !old.foreign
            && matches!(schedule, Schedule::WarmOverlap)
            && matches!(old.wire.receive(Channel::deadline(end)),Ok((HandoverFenced{id:i},None)) if i==id)
        {
            return Ok(false);
        }
        process.reap(end.saturating_duration_since(Instant::now()), false)?;
        Ok(true)
    }

    pub fn warm(
        &self,
        id: u64,
        old: &mut Endpoint,
        old_process: &mut impl Custody,
        new: &mut Endpoint,
        new_process: &mut impl Custody,
    ) -> Outcome {
        let escrow = match self.prepare_warm(id, old, new, new_process) {
            Ok(escrow) => escrow,
            Err(e) => return Outcome::BeforeCommit(e),
        };
        let reaped = match self.fence(old, old_process, id, Schedule::WarmOverlap) {
            Ok(reaped) => reaped,
            Err(_) => return Outcome::lost_at_fence(),
        };
        let decision = match escrow.activate(new) {
            Activation::Delivered(n) => HandoverDecision::Activated(n),
            Activation::Lost => HandoverDecision::ActivationLost,
        };
        let cleanup = if !reaped
            && old_process
                .reap(Duration::from_millis(self.limits.old_exit_timeout_ms), true)
                .is_err()
        {
            Cleanup::Failed(CleanupFailure::Reap)
        } else {
            Cleanup::Pending
        };
        Outcome::Decided(decision, cleanup)
    }

    fn prepare_warm(
        &self,
        id: u64,
        old: &mut Endpoint,
        new: &mut Endpoint,
        new_process: &mut impl Custody,
    ) -> Result<LauncherEscrow> {
        if id == 0 || !new.claimant {
            return Err(Refused::Failed);
        }
        let end = Instant::now() + Duration::from_millis(OFFER_MS);
        let room = match old.participating().and_then(|()| new.ready(end)) {
            Ok(room) => room,
            Err(e) => {
                new_process
                    .reap(Duration::ZERO, false)
                    .map_err(|_| Refused::Fence)?;
                return Err(e);
            }
        };
        let escrow = match LauncherEscrow::collect(self.limits, old, id, room, end) {
            Ok(escrow) => escrow,
            Err(e) => {
                new_process
                    .reap(Duration::ZERO, false)
                    .map_err(|_| Refused::Fence)?;
                if !matches!(e, Refused::Rejected(_)) {
                    old.abort(id, &e);
                }
                return Err(e);
            }
        };
        if let Err(e) = escrow.deliver(new, room, end) {
            new_process
                .reap(Duration::ZERO, false)
                .map_err(|_| Refused::Fence)?;
            drop(escrow);
            old.abort(id, &e);
            return Err(e);
        }
        Ok(escrow)
    }

    pub fn export(
        &mut self,
        group: Group,
        id: u64,
        target: (u16, u16),
        old: &mut Endpoint,
        process: &mut impl Custody,
    ) -> Outcome {
        let mut escrow = match self.prepare_export(&group, id, target, old) {
            Ok(escrow) => escrow,
            Err(e) => return Outcome::BeforeCommit(e),
        };
        if self
            .fence(old, process, id, Schedule::EscrowAcrossReap)
            .is_err()
        {
            return Outcome::lost_at_fence();
        }
        let count = escrow.items.len() as u32;
        escrow.expires = Instant::now() + Duration::from_millis(self.limits.escrow_ttl_ms);
        self.held.insert(group, escrow);
        Outcome::Decided(HandoverDecision::Held(count), Cleanup::Pending)
    }

    fn prepare_export(
        &self,
        group: &Group,
        id: u64,
        target: (u16, u16),
        old: &mut Endpoint,
    ) -> Result<LauncherEscrow> {
        if target != VERSION {
            return Err(Refused::VersionMismatch);
        }
        if id == 0 || self.held.contains_key(group) {
            return Err(Refused::Failed);
        }
        old.participating()?;
        let end = Instant::now() + Duration::from_millis(OFFER_MS);
        LauncherEscrow::collect(self.limits, old, id, u32::MAX, end).inspect_err(|e| {
            if !matches!(e, Refused::Rejected(_)) {
                old.abort(id, e);
            }
        })
    }

    pub fn refused_claim(&self, group: &Group, id: u64, reason: Refused) -> Claim {
        if self.held.get(group).is_some_and(|e| e.id == id) {
            Claim::Retained(reason)
        } else {
            Claim::Unavailable(reason)
        }
    }

    pub fn claim(
        &mut self,
        group: &Group,
        id: u64,
        new: &mut Endpoint,
        process: &mut impl Custody,
    ) -> Claim {
        self.claim_fenced(group, id, new, process, || Ok(()))
    }

    fn claim_fenced(
        &mut self,
        group: &Group,
        id: u64,
        new: &mut Endpoint,
        process: &mut impl Custody,
        release: impl FnOnce() -> io::Result<()>,
    ) -> Claim {
        self.expire(Instant::now());
        if !new.claimant {
            return self.refused_claim(group, id, Refused::Failed);
        }
        let Some(escrow) = self.held.get(group).filter(|e| e.id == id) else {
            return Claim::Unavailable(Refused::Failed);
        };
        let end = escrow
            .expires
            .min(Instant::now() + Duration::from_millis(OFFER_MS));
        if let Err(e) = new
            .ready(end)
            .and_then(|room| escrow.deliver(new, room, end))
        {
            let reason = match process.reap(Duration::ZERO, false) {
                Ok(()) => e,
                Err(_) => Refused::Fence,
            };
            return Claim::Retained(reason);
        }
        let escrow = self
            .held
            .remove(group)
            .expect("matched escrow under exclusive custody");
        if release().is_err() {
            new.wire.close();
            drop(escrow);
            let _ = process.reap(Duration::ZERO, false);
            return Claim::Consumed(Activation::Lost);
        }
        Claim::Consumed(escrow.activate(new))
    }
}

impl Outcome {
    fn lost_at_fence() -> Self {
        // Commit was attempted. Without proof of the fence we must drop the
        // batch without activating a claimant or making it available to claim.
        Self::Decided(
            HandoverDecision::ActivationLost,
            Cleanup::Failed(CleanupFailure::Reap),
        )
    }
}

#[cfg(test)]
mod laws;

#[path = "../host/linux/cross_kernel.rs"]
pub(super) mod cross_kernel;
