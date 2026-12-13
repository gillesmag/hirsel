//! Private host entry points. No launch setting enables these operations.
//! The caller owns exclusive group custody, traffic isolation, a protected
//! transfer directory and Store selection under its recovery lock.
#![cfg(target_os = "linux")]
use super::*;
use hirsel_core_net::external_wire::{
    self as wire, Assignment, Client, Digest, Facts, Identity, Peer, Plan, Profile, Transfer,
};
use hirsel_durable_publish::durable_publish_new;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::launcher) struct Policy {
    pub deployment: Digest,
    pub revision: Digest,
    pub images: Vec<Digest>,
    pub checkpoint_bytes: u64,
}

#[derive(Serialize, Deserialize)]
struct Row {
    kernel: Facts,
    state_digest: Digest,
    // Use the canonical V1 representation, including origin and abandoned.
    item: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    transfer: Transfer,
    id: u64,
    group: String,
    incarnation: u64,
    source: Digest,
    boot: String,
    created: u64,
    expires: u64,
    policy: Policy,
    versions: (u16, u16),
    limits: (u32, u32, u64),
    rows: Vec<Row>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    manifest: Manifest,
    manifest_id: Digest,
    held: Option<Digest>,
    sessions: Vec<Option<Vec<u8>>>,
}

fn require(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

struct Epoch {
    boot: String,
    ms: u64,
}
fn epoch() -> io::Result<Epoch> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    require(boot.trim().len() == 36)?;
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_millis();
    Ok(Epoch {
        boot,
        ms: ms.try_into().map_err(io::Error::other)?,
    })
}
fn limits(l: HandoverLimits) -> (u32, u32, u64) {
    (
        l.max_sockets,
        l.max_socket_state_bytes,
        l.max_total_state_bytes,
    )
}

impl Record {
    fn capture(
        escrow: &LauncherEscrow,
        launch: &Launch,
        custody: &Recovery<'_>,
        l: HandoverLimits,
    ) -> io::Result<Self> {
        let now = (custody.clock)()?;
        let mut rows = Vec::new();
        let mut tuples = std::collections::BTreeSet::new();
        let mut queues = 0u64;
        require(!escrow.items.is_empty() && !custody.policy.images.is_empty())?;
        for (index, item) in escrow.items.iter().enumerate() {
            let kernel = Facts::read(item.fd.as_fd())?;
            kernel.verify(item.meta)?;
            require(tuples.insert((kernel.local, kernel.peer)))?;
            queues += u64::from(kernel.receive) + u64::from(kernel.send);
            require(queues <= custody.policy.checkpoint_bytes)?;
            let frame = DeliverItem {
                id: escrow.id,
                seq: index as u32,
                meta: item.meta,
                state: item.state.clone(),
            };
            rows.push(Row {
                kernel,
                item: frame.encode()?,
                state_digest: wire::hash(&item.state),
            });
        }
        let manifest = Manifest {
            transfer: custody.transfer,
            id: escrow.id,
            group: launch.group.name.clone(),
            incarnation: launch.group.incarnation,
            source: launch
                .assembly
                .as_slice()
                .try_into()
                .map_err(io::Error::other)?,
            boot: now.boot,
            created: now.ms,
            expires: now
                .ms
                .checked_add(l.escrow_ttl_ms)
                .ok_or(io::ErrorKind::InvalidInput)?,
            policy: custody.policy.clone(),
            versions: VERSION,
            limits: limits(l),
            rows,
        };
        let manifest_id = wire::hash(&serde_json::to_vec(&manifest)?);
        let sessions = vec![None; manifest.rows.len()];
        Ok(Self {
            manifest,
            manifest_id,
            held: None,
            sessions,
        })
    }
    fn plan(&self) -> Plan {
        let m = &self.manifest;
        Plan {
            transfer: m.transfer,
            manifest_id: self.manifest_id,
            id: m.id,
            count: m.rows.len() as u32,
            checkpoint_bytes: m.policy.checkpoint_bytes,
        }
    }
    fn validate(
        &self,
        custody: &Recovery<'_>,
        launch: &Launch,
        l: HandoverLimits,
    ) -> io::Result<Instant> {
        let now = (custody.clock)()?;
        let m = &self.manifest;
        require(
            self.held.is_some()
                && self.manifest_id == wire::hash(&serde_json::to_vec(m)?)
                && m.transfer == custody.transfer
                && m.versions == VERSION
                && m.policy == *custody.policy
                && m.group == launch.group.name
                && m.incarnation == launch.group.incarnation
                && m.policy
                    .images
                    .iter()
                    .any(|a| a.as_slice() == launch.assembly)
                && m.limits == limits(l)
                && m.rows.len() == self.sessions.len()
                && !m.rows.is_empty()
                && m.rows.len() <= l.max_sockets as usize
                && m.boot != now.boot
                && m.created <= now.ms
                && now.ms < m.expires,
        )?;
        Ok(Instant::now() + Duration::from_millis((m.expires - now.ms).min(OFFER_MS)))
    }

    fn match_batch(&self, fds: Vec<OwnedFd>, expires: Instant) -> io::Result<LauncherEscrow> {
        let m = &self.manifest;
        require(m.rows.len() == fds.len())?;
        let mut items = Vec::new();
        let mut total = 0;
        for (index, (row, fd)) in m.rows.iter().zip(fds).enumerate() {
            require(row.kernel == Facts::read(fd.as_fd())?)?;
            let DeliverItem {
                id,
                seq,
                meta,
                state,
            } = Frame::decode(row.item.get(4..).ok_or(io::ErrorKind::InvalidData)?)?
            else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            row.kernel.verify(meta)?;
            total += state.len() as u64;
            require(
                id == m.id
                    && seq as usize == index
                    && wire::hash(&state) == row.state_digest
                    && state.len() <= m.limits.1 as usize
                    && total <= m.limits.2,
            )?;
            items.push(Item { fd, meta, state });
        }
        Ok(LauncherEscrow {
            id: m.id,
            items,
            total,
            expires,
        })
    }
}

/// A dedicated supervisor pairs both endpoints and pins the same assignment
/// for the helper. Pairing never exposes the control channel to a child.
pub(in crate::launcher) trait Supervisor {
    fn available(&mut self, policy: &Policy) -> io::Result<()>;
    fn pair(&mut self, job: Assignment) -> io::Result<(UnixStream, Peer)>;
}

pub(in crate::launcher) struct Recovery<'a> {
    root: &'a Path,
    key: &'a Digest,
    transfer: Transfer,
    policy: &'a Policy,
    incarnation: Transfer,
    generation: u64,
    clock: fn() -> io::Result<Epoch>,
}

impl<'a> Recovery<'a> {
    pub(in crate::launcher) fn new(
        root: &'a Path,
        key: &'a Digest,
        transfer: Transfer,
        policy: &'a Policy,
    ) -> io::Result<Self> {
        require(transfer != [0; 16])?;
        Ok(Self {
            root,
            key,
            transfer,
            policy,
            incarnation: wire::nonce()?,
            generation: 0,
            clock: epoch,
        })
    }
    fn lock(&self) -> io::Result<File> {
        let lock = File::open(self.root)?;
        lock.try_lock().map_err(io::Error::from)?;
        require(!self.root.join("spent").try_exists()?)?;
        Ok(lock)
    }
    fn context(&self) -> Vec<u8> {
        let mut aad = b"HBC1/manifest".to_vec();
        aad.extend(self.transfer);
        aad
    }
    fn write(&self, record: &Record) -> io::Result<()> {
        let name = if record.held.is_some() {
            "held"
        } else {
            "pending"
        };
        let sealed = wire::seal(self.key, &self.context(), serde_json::to_vec(record)?)?;
        require(sealed.len() <= 128 * 1024 * 1024)?;
        let mut file = tempfile::NamedTempFile::new_in(self.root)?;
        file.write_all(&sealed)?;
        durable_publish_new(file.path(), &self.root.join(name))
    }
    fn read(&self) -> io::Result<Record> {
        let mut bytes = Zeroizing::new(Vec::new());
        File::open(self.root.join("held"))?
            .take(128 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        require(bytes.len() <= 128 * 1024 * 1024)?;
        Ok(serde_json::from_slice(wire::open(
            self.key,
            &self.context(),
            &mut bytes,
        )?)?)
    }
    fn begin(
        &mut self,
        record: &Record,
        supervisor: &mut impl Supervisor,
        end: Instant,
    ) -> io::Result<Client> {
        let profile = if record.held.is_some() {
            Profile::TcpRestore
        } else {
            Profile::TcpExport
        };
        let plan = record.plan();
        let binding = wire::hash(&serde_json::to_vec(&(
            "HBC1",
            profile,
            "launcher",
            self.incarnation,
            plan,
            self.policy,
        ))?);
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let identity = Identity {
            profile,
            binding,
            attempt: wire::nonce()?,
            generation: self.generation,
        };
        let (stream, peer) = supervisor.pair(Assignment {
            identity,
            plan,
            held: record.held,
            sessions: record.sessions.clone(),
        })?;
        Client::begin(stream, peer, identity, plan, end)
    }

    pub(in crate::launcher) fn export(
        &mut self,
        broker: &HandoverBroker,
        launch: &Launch,
        id: u64,
        old: &mut Endpoint,
        process: &mut impl Custody,
        supervisor: &mut impl Supervisor,
    ) -> Outcome {
        let prepared = (|| -> Result<_> {
            if !allowed(launch) {
                return Err(Refused::Failed);
            }
            let lock = self.lock()?;
            supervisor.available(self.policy)?;
            let escrow = broker.prepare_export(&launch.group, id, VERSION, old)?;
            let setup = (|| -> io::Result<_> {
                let record = Record::capture(&escrow, launch, self, broker.limits)?;
                self.write(&record)?;
                let end = Instant::now()
                    + Duration::from_millis(OFFER_MS.min(broker.limits.escrow_ttl_ms));
                let client = self.begin(&record, supervisor, end)?;
                let now = (self.clock)()?;
                require(
                    now.boot == record.manifest.boot
                        && (record.manifest.created..record.manifest.expires).contains(&now.ms),
                )?;
                Ok((record, client))
            })();
            let (record, client) = setup.inspect_err(|_| old.abort(id, &Refused::Failed))?;
            Ok((lock, escrow, record, client))
        })();
        let (_lock, escrow, mut record, client) = match prepared {
            Ok(p) => p,
            Err(e) => return Outcome::BeforeCommit(e),
        };
        if broker
            .fence(old, process, id, Schedule::EscrowAcrossReap)
            .is_err()
        {
            return Outcome::lost_at_fence();
        }
        let result = (|| -> io::Result<()> {
            let fds = escrow.items.into_iter().map(|item| item.fd).collect();
            record.held = Some(client.export(fds)?);
            let now = (self.clock)()?;
            require(
                now.boot == record.manifest.boot
                    && (record.manifest.created..record.manifest.expires).contains(&now.ms),
            )?;
            self.write(&record)
        })();
        Outcome::Decided(
            if result.is_ok() {
                HandoverDecision::Held(record.plan().count)
            } else {
                HandoverDecision::ActivationLost
            },
            Cleanup::Pending,
        )
    }

    pub(in crate::launcher) fn restore(
        &mut self,
        broker: &mut HandoverBroker,
        launch: &Launch,
        id: u64,
        new: &mut Endpoint,
        process: &mut impl Custody,
        supervisor: &mut impl Supervisor,
    ) -> Claim {
        let group = &launch.group;
        if !allowed(launch) || !new.claimant || broker.held.contains_key(group) {
            return Claim::Unavailable(Refused::Failed);
        }
        let prepared = (|| -> io::Result<_> {
            let lock = self.lock()?;
            let record = self.read()?;
            require(record.manifest.id == id)?;
            let end = record.validate(self, launch, broker.limits)?;
            supervisor.available(self.policy)?;
            // Admission errors above leave the single-use manifest untouched.
            durable_publish_new(&self.root.join("held"), &self.root.join("spent"))?;
            Ok((lock, record, end))
        })();
        let Ok((_lock, record, end)) = prepared else {
            return Claim::Unavailable(Refused::Failed);
        };
        let restored = (|| -> io::Result<_> {
            let (fds, pending) = self.begin(&record, supervisor, end)?.restore()?;
            let escrow = record.match_batch(fds, end)?;
            Ok((escrow, pending))
        })();
        let Ok((escrow, pending)) = restored else {
            new.wire.close();
            let _ = process.reap(Duration::ZERO, false);
            return Claim::Consumed(Activation::Lost);
        };
        broker.held.insert(group.clone(), escrow);
        let current = broker.limits;
        let result = broker.claim_fenced(group, id, new, process, || {
            record.validate(self, launch, current)?;
            pending.release()
        });
        if matches!(result, Claim::Consumed(_)) {
            result
        } else {
            new.wire.close();
            if matches!(result, Claim::Unavailable(_)) {
                let _ = process.reap(Duration::ZERO, false);
            }
            broker.discard(group);
            Claim::Consumed(Activation::Lost)
        }
    }
}

#[cfg(test)]
#[path = "cross_kernel_laws.rs"]
mod laws;
