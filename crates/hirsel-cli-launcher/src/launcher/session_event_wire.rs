use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TailOutcome {
    Records {
        cursor: Vec<u8>,
        gap: bool,
        records: Vec<u8>,
    },
    Unavailable,
    Stopped,
}

impl Wire for TailOutcome {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Records {
                cursor,
                gap,
                records,
            } => {
                w.u32(0);
                w.bytes(cursor);
                w.bool(*gap);
                w.bytes(records);
            }
            Self::Unavailable => w.u32(1),
            Self::Stopped => w.u32(2),
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        match r.u32()? {
            0 => Ok(Self::Records {
                cursor: r.bytes()?,
                gap: r.bool()?,
                records: r.bytes()?,
            }),
            1 => Ok(Self::Unavailable),
            2 => Ok(Self::Stopped),
            _ => Err(malformed("tail outcome tag")),
        }
    }
}

/// A package dev service argument (`launcher.ServiceArg`): literal text, or a typed
/// endpoint of the checked App that the dev Catalog resolves to text before launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceArg {
    Text(String),
    Endpoint(EndpointValue),
}

/// `launcher.EndpointProtocol`, in its variant order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndpointProtocol {
    Http,
    Stream,
    Datagram,
    Runner,
    Turn,
}

/// `launcher.EndpointBinding`, in its variant order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndpointBinding {
    Absent,
    External,
    Session,
    Contract,
}

/// `launcher.EndpointValue`: `consumer` and `provider` are App member keys, each the name
/// of its dev group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointValue {
    pub consumer: String,
    pub slot: String,
    pub provider: String,
    pub export: String,
    pub address: String,
    pub protocol: EndpointProtocol,
    pub required: bool,
    pub source: EndpointBinding,
}

impl Wire for ServiceArg {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Text(text) => {
                w.u32(0);
                w.bytes(text.as_bytes());
            }
            Self::Endpoint(e) => {
                w.u32(1);
                for text in [&e.consumer, &e.slot, &e.provider, &e.export, &e.address] {
                    w.bytes(text.as_bytes());
                }
                w.u32(e.protocol as u32);
                w.bool(e.required);
                w.u32(e.source as u32);
            }
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        match r.u32()? {
            0 => Ok(Self::Text(r.string()?)),
            1 => Ok(Self::Endpoint(EndpointValue {
                consumer: r.string()?,
                slot: r.string()?,
                provider: r.string()?,
                export: r.string()?,
                address: r.string()?,
                protocol: match r.u32()? {
                    0 => EndpointProtocol::Http,
                    1 => EndpointProtocol::Stream,
                    2 => EndpointProtocol::Datagram,
                    3 => EndpointProtocol::Runner,
                    4 => EndpointProtocol::Turn,
                    _ => return Err(malformed("endpoint protocol")),
                },
                required: r.bool()?,
                source: match r.u32()? {
                    0 => EndpointBinding::Absent,
                    1 => EndpointBinding::External,
                    2 => EndpointBinding::Session,
                    3 => EndpointBinding::Contract,
                    _ => return Err(malformed("endpoint binding")),
                },
            })),
            _ => Err(malformed("service argument")),
        }
    }
}

/// One Bucket founder dispatch. Place 0 plans on the parent with read-only keys;
/// Place P founds the reserved child with a grant for exactly `keys`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BucketFounderRequest {
    pub source: Child,
    pub target: Group,
    pub attempt: Attempt,
    pub generation: u64,
    pub parent: u64,
    pub place: u64,
    pub tenant: String,
    pub image: Vec<u8>,
    pub keys: Vec<String>,
    pub job: Vec<u8>,
    pub pool: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CutFounderRequest {
    pub target: Group,
    pub attempt: Attempt,
    pub generation: u64,
    pub place: u64,
    pub tenant: String,
    pub image: Vec<u8>,
    pub keys: Vec<String>,
    pub job: Vec<u8>,
    pub pool: String,
    pub cut: String,
}

impl Wire for CutFounderRequest {
    fn put(&self, w: &mut Writer) {
        self.target.put(w);
        self.attempt.put(w);
        w.u64(self.generation);
        w.u64(self.place);
        w.bytes(self.tenant.as_bytes());
        w.bytes(&self.image);
        w.strings(&self.keys);
        w.bytes(&self.job);
        w.bytes(self.pool.as_bytes());
        w.bytes(self.cut.as_bytes());
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            target: Group::get(r)?,
            attempt: Attempt::get(r)?,
            generation: r.u64()?,
            place: r.u64()?,
            tenant: r.string()?,
            image: r.bytes()?,
            keys: r.strings()?,
            job: r.bytes()?,
            pool: r.string()?,
            cut: r.string()?,
        })
    }
}

impl Wire for ForkPointRequest {
    fn put(&self, w: &mut Writer) {
        self.source.put(w);
        self.target.put(w);
        self.attempt.put(w);
        w.u64(self.generation);
        w.u64(self.place);
        w.bytes(self.tenant.as_bytes());
        w.bytes(&self.image);
        w.bytes(&self.selection);
        w.bytes(self.pool.as_bytes());
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            source: Child::get(r)?,
            target: Group::get(r)?,
            attempt: Attempt::get(r)?,
            generation: r.u64()?,
            place: r.u64()?,
            tenant: r.string()?,
            image: r.bytes()?,
            selection: r.bytes()?,
            pool: r.string()?,
        })
    }
}

impl Wire for BucketFounderRequest {
    fn put(&self, w: &mut Writer) {
        self.source.put(w);
        self.target.put(w);
        self.attempt.put(w);
        w.u64(self.generation);
        w.u64(self.parent);
        w.u64(self.place);
        w.bytes(self.tenant.as_bytes());
        w.bytes(&self.image);
        w.strings(&self.keys);
        w.bytes(&self.job);
        w.bytes(self.pool.as_bytes());
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            source: Child::get(r)?,
            target: Group::get(r)?,
            attempt: Attempt::get(r)?,
            generation: r.u64()?,
            parent: r.u64()?,
            place: r.u64()?,
            tenant: r.string()?,
            image: r.bytes()?,
            keys: r.strings()?,
            job: r.bytes()?,
            pool: r.string()?,
        })
    }
}

impl Wire for Selection {
    fn put(&self, w: &mut Writer) {
        w.u64(self.activation);
        w.bytes(&self.assembly);
        w.0.extend_from_slice(&self.generation);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            activation: r.u64()?,
            assembly: r.bytes()?,
            generation: r.fixed()?,
        })
    }
}

impl Wire for ChildState {
    fn put(&self, w: &mut Writer) {
        self.child.put(w);
        self.phase.put(w);
        w.option(&self.selection, |w, v| v.put(w));
        w.option(&self.answer, |w, v| v.put(w));
        w.bool(self.store_accepted);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            child: Child::get(r)?,
            phase: Phase::get(r)?,
            selection: r.option(Selection::get)?,
            answer: r.option(HostReply::get)?,
            store_accepted: r.bool()?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoverDecision {
    Activated(u32),
    Held(u32),
    ActivationLost,
}

session_wire!(HandoverDecision, "handover decision tag", w, r;
    0 => Activated(n) { w.u32(*n); } => Self::Activated(r.u32()?),
    1 => Held(n) { w.u32(*n); } => Self::Held(r.u32()?),
    2 => ActivationLost => Self::ActivationLost,
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CleanupFailure {
    Reap,
    ExitCollection,
    MissingExit,
}

session_wire!(CleanupFailure, "handover cleanup failure tag", w, r;
    0 => Reap => Self::Reap,
    1 => ExitCollection => Self::ExitCollection,
    2 => MissingExit => Self::MissingExit,
);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoverRefusal {
    Failed,
    Rejected(String),
    VersionMismatch,
    HeadroomExhausted,
    Fence,
}

session_wire!(HandoverRefusal, "handover refusal tag", w, r;
    0 => Failed => Self::Failed,
    1 => Rejected(reason) { w.bytes(reason.as_bytes()); } => Self::Rejected(r.string()?),
    2 => VersionMismatch => Self::VersionMismatch,
    3 => HeadroomExhausted => Self::HeadroomExhausted,
    4 => Fence => Self::Fence,
);

session_wire!(Event, "event tag", w, r;
    0 => Inventory(children, readable, cutovers) {
        w.len(children.len());
        for state in children {
            state.put(w);
        }
        w.len(readable.len());
        for g in readable {
            g.put(w);
        }
        w.len(cutovers.len());
        for (c, a) in cutovers {
            c.put(w);
            a.put(w);
        }
    } => {
        let n = r.count(4)?;
        let children = (0..n)
            .map(|_| ChildState::get(r))
            .collect::<io::Result<_>>()?;
        let n = r.count(4)?;
        let readable = (0..n).map(|_| Group::get(r)).collect::<io::Result<_>>()?;
        let n = r.count(4)?;
        let cutovers = (0..n)
            .map(|_| Ok((Child::get(r)?, Attempt::get(r)?)))
            .collect::<io::Result<_>>()?;
        Self::Inventory(children, readable, cutovers)
    },
    1 => Launched(c, phase) {
        c.put(w);
        phase.put(w);
    } => Self::Launched(Child::get(r)?, Phase::get(r)?),
    2 => Refused(c, why) {
        c.put(w);
        why.put(w);
    } => Self::Refused(Child::get(r)?, Refusal::get(r)?),
    56 => HandoverEnded(c, end, id, decision) {
        c.put(w);
        end.put(w);
        w.u64(*id);
        decision.put(w);
    } => Self::HandoverEnded(Child::get(r)?, End::get(r)?, r.u64()?, HandoverDecision::get(r)?),
    57 => HandoverClaimed(c, id, count) { c.put(w); w.u64(*id); w.u32(*count); }
        => Self::HandoverClaimed(Child::get(r)?, r.u64()?, r.u32()?),
    58 => HandoverRefused(c, id, reason) { c.put(w); w.u64(*id); reason.put(w); }
        => Self::HandoverRefused(Child::get(r)?, r.u64()?, HandoverRefusal::get(r)?),
    59 => HandoverCleanupFailed(c, id, decision, failure) {
        c.put(w);
        w.u64(*id);
        decision.put(w);
        failure.put(w);
    } => Self::HandoverCleanupFailed(
        Child::get(r)?, r.u64()?, HandoverDecision::get(r)?, CleanupFailure::get(r)?,
    ),
    60 => HandoverClaimRetained(c, id, reason) { c.put(w); w.u64(*id); reason.put(w); }
        => Self::HandoverClaimRetained(Child::get(r)?, r.u64()?, HandoverRefusal::get(r)?),
    61 => HandoverClaimLost(c, id) { c.put(w); w.u64(*id); }
        => Self::HandoverClaimLost(Child::get(r)?, r.u64()?),
    3 => Ended(c, end) {
        c.put(w);
        end.put(w);
    } => Self::Ended(Child::get(r)?, End::get(r)?),
    4 => Arrived(g) { g.put(w); } => Self::Arrived(Group::get(r)?),
    5 => Bound(g, address) { g.put(w); w.bytes(address.as_bytes()); } => Self::Bound(Group::get(r)?, r.string()?),
    6 => BindFailed(g, why) {
        g.put(w);
        w.bytes(why.as_bytes());
    } => Self::BindFailed(Group::get(r)?, r.string()?),
    7 => Closed(g) { g.put(w); } => Self::Closed(Group::get(r)?),
    8 => Retired(g) { g.put(w); } => Self::Retired(Group::get(r)?),
    9 => Placed(c, reply) {
        c.put(w);
        reply.put(w);
    } => Self::Placed(Child::get(r)?, HostReply::get(r)?),
    10 => Fenced => Self::Fenced,
    11 => Collected(n) { w.u64(*n); } => Self::Collected(r.u64()?),
    12 => Answered(c, answer) {
        c.put(w);
        w.bytes(answer);
    } => Self::Answered(Child::get(r)?, r.bytes()?),
    13 => Need(a, keys, last) {
        a.put(w);
        put_wanted(w, keys);
        w.bool(*last);
    } => Self::Need(Attempt::get(r)?, get_wanted(r)?, r.bool()?),
    14 => Admitted(a, root, summary, display) {
        a.put(w);
        w.bytes(root);
        summary.put(w);
        w.bytes(display.as_bytes());
    } => Self::Admitted(
        Attempt::get(r)?,
        r.bytes()?,
        Summary::get(r)?,
        r.string()?,
    ),
    15 => Assembled(a, key, digest, fetch, assembly) {
        a.put(w);
        w.bytes(key);
        w.bytes(digest);
        w.u64(*fetch);
        w.u64(*assembly);
    } => Self::Assembled(Attempt::get(r)?, r.bytes()?, r.bytes()?, r.u64()?, r.u64()?),
    16 => AdmissionFailed(a, failure) {
        a.put(w);
        let (tag, why) = match failure {
            Failure::ImageFull(bound) => { w.u32(8); w.u64(*bound); return; },
            Failure::AdmissionBusy => { w.u32(9); return; },
            Failure::MissingRecipe(root) => { w.u32(10); w.bytes(root); return; },
            Failure::CodeMissing(root, why) => { w.u32(11); w.bytes(root); w.bytes(why.as_bytes()); return; },
            Failure::Denied(why) => (0, why),
            Failure::Invalid(why) => (1, why),
            Failure::Unassembled(why) => (2, why),
            Failure::Uncompiled(why) => (3, why),
            Failure::Limited(child, limit, detail) => {
                w.u32(4);
                child.put(w);
                limit.put(w);
                w.bytes(detail.as_bytes());
                return;
            }
            Failure::Red(rows) => {
                w.u32(5);
                w.strings(rows);
                return;
            }
            Failure::GateLost(why) => (6, why),
            Failure::Pack7 { row, symbol, class } => {
                w.u32(7);
                w.u32(*row);
                w.bytes(symbol.as_bytes());
                w.bytes(class.as_bytes());
                return;
            }
        };
        w.u32(tag);
        w.bytes(why.as_bytes());
    } => Self::AdmissionFailed(
        Attempt::get(r)?,
        match r.u32()? {
            0 => Failure::Denied(r.string()?),
            1 => Failure::Invalid(r.string()?),
            2 => Failure::Unassembled(r.string()?),
            3 => Failure::Uncompiled(r.string()?),
            4 => Failure::Limited(PublishChild::get(r)?, PublishLimit::get(r)?, r.string()?),
            5 => Failure::Red(r.strings()?),
            6 => Failure::GateLost(r.string()?),
            7 => Failure::Pack7 {
                row: r.u32()?,
                symbol: r.string()?,
                class: r.string()?,
            },
            8 => Failure::ImageFull(r.u64()?),
            9 => Failure::AdmissionBusy,
            10 => Failure::MissingRecipe(r.bytes()?),
            11 => Failure::CodeMissing(r.bytes()?, r.string()?),
            _ => return Err(malformed("admission failure tag")),
        },
    ),
    17 => CutoverResult(c, a, reply) {
        c.put(w);
        a.put(w);
        reply.put(w);
    } => Self::CutoverResult(Child::get(r)?, Attempt::get(r)?, HostReply::get(r)?),
    18 => RecoveredAssembly(a,k,d,f,b,proof) {
        a.put(w); w.bytes(k); w.bytes(d); w.u64(*f); w.u64(*b); w.bytes(proof);
    } => Self::RecoveredAssembly(Attempt::get(r)?,r.bytes()?,r.bytes()?,r.u64()?,r.u64()?,r.bytes()?),
    19 => StoreDeleted(name) { w.bytes(name.as_bytes()); } => Self::StoreDeleted(r.string()?),
    20 => PlacesAsked(child, n, param, frame) {
        child.put(w);
        w.u64(*n);
        w.bytes(param.as_bytes());
        w.bytes(frame);
    } => Self::PlacesAsked(Child::get(r)?, r.u64()?, r.string()?, r.bytes()?),
    21 => PlaceSought(key) { w.bytes(key.as_bytes()); } => Self::PlaceSought(r.string()?),
    22 => LinkEnded(incarnation, end) {
        w.u64(*incarnation);
        end.put(w);
    } => Self::LinkEnded(r.u64()?, End::get(r)?),
    23 => JournalConnected(session) { w.u64(*session); } => Self::JournalConnected(r.u64()?),
    24 => JournalOffered(transfer, child) {
        w.u64(*transfer);
        child.put(w);
    } => Self::JournalOffered(r.u64()?, Child::get(r)?),
    25 => JournalEnded(incarnation, end) {
        w.u64(*incarnation);
        end.put(w);
    } => Self::JournalEnded(r.u64()?, End::get(r)?),
    26 => PublishAdmitted(a, root, summary, evidence) {
        a.put(w); w.bytes(root); summary.put(w);
        w.0.extend(evidence.encode().expect("an admitted receipt encodes"));
    } => Self::PublishAdmitted(
        Attempt::get(r)?,
        r.bytes()?,
        Summary::get(r)?,
        hirsel_pkg::root_evidence::RootEvidence::decode(r.take(r.bytes.len() - r.at)?)
            .map_err(malformed)?,
    ),
    27 => PublishAssembled(a, key, image_bytes, recipe_bytes, describe) {
        a.put(w); w.bytes(key); w.u64(*image_bytes); w.u64(*recipe_bytes); w.bytes(describe);
    } => Self::PublishAssembled(Attempt::get(r)?, r.bytes()?, r.u64()?, r.u64()?, r.bytes()?),
    28 => TelemetryRefusedSettings => Self::TelemetryRefusedSettings,
    29 => OperatorOffer(slot, key, pairing) { w.u64(*slot); w.bytes(key); w.bool(*pairing); } => Self::OperatorOffer(r.u64()?, r.bytes()?, r.bool()?),
    30 => RestoreResult(conn, answer) { w.u64(*conn); w.bytes(answer); } => Self::RestoreResult(r.u64()?, r.bytes()?),
    31 => SeatStoreDeleted(place, generation, claim) { w.u64(*place); w.u64(*generation); w.bytes(claim); } => Self::SeatStoreDeleted(r.u64()?, r.u64()?, r.bytes()?),
    32 => AssetsNeed(a, digests, last) {
        a.put(w);
        w.len(digests.len());
        for d in digests {
            w.bytes(d);
        }
        w.bool(*last);
    } => {
        let a = Attempt::get(r)?;
        let n = r.count(4)?;
        let digests = (0..n).map(|_| r.bytes()).collect::<io::Result<_>>()?;
        Self::AssetsNeed(a, digests, r.bool()?)
    },
    33 => AssetsStaged(a, digest) { a.put(w); w.bytes(digest); }
        => Self::AssetsStaged(Attempt::get(r)?, r.bytes()?),
    35 => CapturePart(a, offset, part, last) { a.put(w); w.u64(*offset); w.bytes(part); w.bool(*last); }
        => Self::CapturePart(Attempt::get(r)?, r.u64()?, r.bytes()?, r.bool()?),
    36 => CaptureFailed(a, why) { a.put(w); w.bytes(why.as_bytes()); } => Self::CaptureFailed(Attempt::get(r)?, r.string()?),
    37 => WorkloadsSampled(conn, samples) {
        w.u64(*conn);
        w.len(samples.len());
        for sample in samples {
            sample.child.put(w);
            for value in [&sample.rss, &sample.mailbox_depth] {
                w.option(value, |w, (at, count)| {
                    w.u64(*at);
                    w.u64(*count);
                });
            }
        }
    } => {
        let conn = r.u64()?;
        let n = r.count(32)?;
        let sample_value = |r: &mut Reader<'_>| Ok((r.u64()?, r.u64()?));
        let samples = (0..n).map(|_| Ok(WorkloadSample {
            child: Child::get(r)?,
            rss: r.option(sample_value)?,
            mailbox_depth: r.option(sample_value)?,
        })).collect::<io::Result<_>>()?;
        Self::WorkloadsSampled(conn, samples)
    },
    34 => AssetsFailed(a, why) { a.put(w); w.bytes(why.as_bytes()); } => Self::AssetsFailed(Attempt::get(r)?, r.string()?),
    38 => EdgeRowsRefused(rows) {
        w.len(rows.len());
        for row in rows {
            w.bytes(row.name.as_bytes());
            w.u64(row.version);
            w.bytes(row.reason.as_bytes());
        }
    } => {
        let n = r.count(16)?;
        let rows = (0..n)
            .map(|_| Ok(EdgeRefused { name: r.string()?, version: r.u64()?, reason: r.string()? }))
            .collect::<io::Result<_>>()?;
        Self::EdgeRowsRefused(rows)
    },
    39 => CollectFailed => Self::CollectFailed,
    46 => ForkReaped(s, t, a, g) { w.option(s, |w, v| v.put(w)); t.put(w); a.put(w); w.u64(*g); }
        => Self::ForkReaped(r.option(Child::get)?, Group::get(r)?, Attempt::get(r)?, r.u64()?),
    41 => ForkRan(a, g, j) { a.put(w); w.u64(*g); w.bytes(j); }
        => Self::ForkRan(Attempt::get(r)?, r.u64()?, r.bytes()?),
    40 => PlaceDropped(place, incarnation) { w.u64(*place); w.u64(*incarnation); }
        => Self::PlaceDropped(r.u64()?, r.u64()?),
    42 => DevRegister(sequence, member, listen) {
        w.u64(*sequence); w.bytes(member.as_bytes()); w.bytes(listen.as_bytes());
    } => Self::DevRegister(r.u64()?, r.string()?, r.string()?),
    43 => DevLaunch(sequence, member, assembly, args, mode) {
        w.u64(*sequence); w.bytes(member.as_bytes()); w.bytes(assembly);
        w.len(args.len());
        for arg in args { arg.put(w); }
        mode.put(w);
    } => {
        let (sequence, member, assembly) = (r.u64()?, r.string()?, r.bytes()?);
        let n = r.count(8)?;
        let args = (0..n).map(|_| ServiceArg::get(r)).collect::<io::Result<_>>()?;
        Self::DevLaunch(sequence, member, assembly, args, Mode::get(r)?)
    },
    44 => DevAccept(sequence, child, ready) {
        w.u64(*sequence); child.put(w); ready.put(w);
    } => Self::DevAccept(r.u64()?, Child::get(r)?, PlaceReady::get(r)?),
    45 => DevEdit(sequence, child, command) {
        w.u64(*sequence); child.put(w); command.put(w);
    } => Self::DevEdit(r.u64()?, Child::get(r)?, HostCommand::get(r)?),
    48 => ForkPointRead(a, g, raw) { a.put(w); w.u64(*g); w.bytes(raw); }
        => Self::ForkPointRead(Attempt::get(r)?, r.u64()?, r.bytes()?),
    49 => BucketForkFounded(a, g, p, raw) { a.put(w); w.u64(*g); w.u64(*p); w.bytes(raw); }
        => Self::BucketForkFounded(Attempt::get(r)?, r.u64()?, r.u64()?, r.bytes()?),
    50 => PlacesCancelled(child, n) { child.put(w); w.u64(*n); }
        => Self::PlacesCancelled(Child::get(r)?, r.u64()?),
    53 => AssetsAccepted(a) { a.put(w); } => Self::AssetsAccepted(Attempt::get(r)?),
    54 => DescribedAssembly(a, key, digest, fetch, assembly, description) {
        a.put(w); w.bytes(key); w.bytes(digest); w.u64(*fetch); w.u64(*assembly); w.bytes(description);
    } => Self::DescribedAssembly(Attempt::get(r)?, r.bytes()?, r.bytes()?, r.u64()?, r.u64()?, r.bytes()?),
    55 => PackagesStaged(a) { a.put(w); } => Self::PackagesStaged(Attempt::get(r)?),
    51 => TelemetryTailed(conn, outcome) { w.u64(*conn); outcome.put(w); }
        => Self::TelemetryTailed(r.u64()?, TailOutcome::get(r)?),
    52 => ForkLinkOffered(transfer, a, g, p, closure) {
        w.u64(*transfer); a.put(w); w.u64(*g); w.u64(*p); w.strings(closure);
    } => Self::ForkLinkOffered(r.u64()?, Attempt::get(r)?, r.u64()?, r.u64()?, r.strings()?),
    47 => InstalledHubBindings(child, table) { child.put(w); w.bytes(table); }
        => Self::InstalledHubBindings(Child::get(r)?, super::mode::binding_bytes(r)?),
);
