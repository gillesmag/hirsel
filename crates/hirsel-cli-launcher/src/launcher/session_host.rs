use super::mode::{get_horizon, get_recipe, put_horizon, put_recipe};
use super::{
    AwakeWhy, ChildAnswer, ChildFill, ClaimClass, CutoverAnswer, Handed, HostCommand, HostReply,
    InstallRefusal, Origin, PlaceReady, Reader, Wire, Writer, malformed,
};
use super::{ClassCountKey, HubCall, HubTicket};
use std::io;

impl Wire for HubTicket {
    fn put(&self, w: &mut Writer) {
        w.0.extend_from_slice(&self.session);
        w.u64(self.sequence);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            session: r.take(16)?.try_into().unwrap(),
            sequence: r.u64()?,
        })
    }
}

fn put_counts(w: &mut Writer, counts: &[u32]) {
    w.len(counts.len());
    for count in counts {
        w.u32(*count);
    }
}

fn get_counts(r: &mut Reader<'_>) -> io::Result<Vec<u32>> {
    (0..r.count(4)?).map(|_| r.u32()).collect()
}

const HUB_PAYLOAD_MAX: usize = 65_536;

pub(in crate::launcher) fn valid_hub_reply(reply: &[u8]) -> bool {
    match reply {
        [0, payload @ ..] => payload.len() <= HUB_PAYLOAD_MAX,
        [3 | 4 | 5 | 10 | 20..=24] => true,
        _ => false,
    }
}

impl Wire for HubCall {
    fn put(&self, w: &mut Writer) {
        self.ticket.put(w);
        w.bytes(self.caller.as_bytes());
        w.u64(self.group_inc);
        w.u64(self.generation);
        w.bytes(self.source_class.as_bytes());
        w.bytes(&self.source_fence);
        w.u64(self.store.0);
        w.u64(self.store.1);
        w.u64(self.activation);
        w.u32(self.binding);
        w.u64(self.end_ns);
        w.bytes(&self.arg);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            ticket: HubTicket::get(r)?,
            caller: r.string()?,
            group_inc: r.u64()?,
            generation: r.u64()?,
            source_class: r.string()?,
            source_fence: r.bytes()?,
            store: (r.u64()?, r.u64()?),
            activation: r.u64()?,
            binding: r.u32()?,
            end_ns: r.u64()?,
            arg: {
                let arg = r.slice()?;
                if arg.len() > HUB_PAYLOAD_MAX {
                    return Err(malformed("oversized Hub argument"));
                }
                arg.to_vec()
            },
        })
    }
}

/// `store.DeskBoundary`: one boundary of a two-boundary dev diff target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskBoundary {
    Latest,
    Version(u32, u64),
    At(u32, u64),
}

impl DeskBoundary {
    fn put(self, w: &mut Writer) {
        match self {
            Self::Latest => w.u32(0),
            Self::Version(branch, version) => {
                w.u32(1);
                w.u32(branch);
                w.u64(version);
            }
            Self::At(branch, ms) => {
                w.u32(2);
                w.u32(branch);
                w.u64(ms);
            }
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Latest,
            1 => Self::Version(r.u32()?, r.u64()?),
            2 => Self::At(r.u32()?, r.u64()?),
            _ => return Err(malformed("desk boundary tag")),
        })
    }
}

/// `store.DeskTarget`: snapshot target when taking a new served desk pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskTarget {
    Latest,
    Version(u32, u64),
    At(u32, u64),
    Diff(DeskBoundary, DeskBoundary),
    DiffLast,
    DiffBase,
}

/// `runner.DeskAsker`: the host's operator, or a Caller by issuer and subject.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeskAsker {
    Operator,
    Caller(u8, Vec<u8>),
}

/// `runner.DeskNote`: what the host logs of one desk frame. `plan` is the codec tag of
/// `runner.DeskPlan`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeskNote {
    pub collection: String,
    pub plan: u32,
    pub rows: u64,
    pub read_bytes: u64,
    pub refused: bool,
}

/// `store.format.HorizonTime` (STORE-SPEC §12.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HorizonTime {
    pub fleet: Vec<u8>,
    pub scope: Vec<u8>,
    pub revision: u64,
    pub retired: bool,
    pub(crate) time_ms: u64,
}

impl Wire for HorizonTime {
    fn put(&self, w: &mut Writer) {
        w.bytes(&self.fleet);
        w.bytes(&self.scope);
        w.u64(self.revision);
        w.bool(self.retired);
        w.u64(self.time_ms);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            fleet: r.bytes()?,
            scope: r.bytes()?,
            revision: r.u64()?,
            retired: r.bool()?,
            time_ms: r.u64()?,
        })
    }
}

/// `store.format.SignedHorizonTime` (STORE-SPEC §12.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedHorizonTime {
    pub time: HorizonTime,
    pub signature: Vec<u8>,
}

impl Wire for SignedHorizonTime {
    fn put(&self, w: &mut Writer) {
        self.time.put(w);
        w.bytes(&self.signature);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            time: HorizonTime::get(r)?,
            signature: r.bytes()?,
        })
    }
}

/// `runner.HorizonTimeAnswer` (9431 §4.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HorizonTimeAnswer {
    Proof(SignedHorizonTime),
    NoPolicy,
    Unavailable,
}

impl Wire for HorizonTimeAnswer {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Proof(proof) => {
                w.u32(0);
                proof.put(w);
            }
            Self::NoPolicy => w.u32(1),
            Self::Unavailable => w.u32(2),
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Proof(SignedHorizonTime::get(r)?),
            1 => Self::NoPolicy,
            2 => Self::Unavailable,
            _ => return Err(malformed("horizon time answer tag")),
        })
    }
}

fn fork_attempt(reader: &mut Reader<'_>) -> io::Result<[u8; 16]> {
    reader
        .slice()?
        .try_into()
        .map_err(|_| malformed("fork attempt"))
}

impl HostCommand {
    pub(in crate::launcher) fn missing_endpoint(&self) -> HostReply {
        match self {
            Self::SettleForFork(_, _, attempt)
            | Self::CaptureForkDirectory(_, _, attempt, _)
            | Self::FenceForkCapture(_, _, attempt) => HostReply::ForkRefused(*attempt, vec![5]),
            _ => HostReply::Refused("the child has no live endpoint".into()),
        }
    }
}

impl Wire for HostCommand {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Export(a, retry) => {
                w.u32(0);
                w.bytes(a);
                w.bool(*retry);
            }
            Self::Import(d, release, digest, fates) => {
                w.u32(1);
                w.bytes(d);
                w.bytes(release);
                w.bytes(digest);
                w.bytes(fates);
            }
            Self::Cutover(a, digest, pause, retry, horizon, recipe) => {
                w.u32(2);
                w.bytes(a);
                w.bytes(digest);
                w.u64(*pause);
                w.bool(*retry);
                put_horizon(w, horizon);
                put_recipe(w, recipe);
            }
            Self::Abort(a, previous) => {
                w.u32(3);
                w.bytes(a);
                w.option(previous, |w, previous| w.bytes(previous));
            }
            Self::StoreAccepted => w.u32(4),
            Self::StoreAcceptedFront => w.u32(13),
            Self::Backup(a) => {
                w.u32(5);
                w.bytes(a);
            }
            Self::Stage {
                revision,
                digest,
                target,
                store,
                activation,
                predecessor,
                max_pause_ms,
            } => {
                w.u32(6);
                w.bytes(revision);
                w.bytes(digest);
                w.bytes(target.as_bytes());
                w.u64(store.0);
                w.u64(store.1);
                w.u64(*activation);
                w.bytes(predecessor);
                w.u64(*max_pause_ms);
            }
            Self::Published => w.u32(7),
            Self::Snapshot => w.u32(8),
            Self::Desk(ask, asker, pin, frame) => {
                w.u32(9);
                w.u64(*ask);
                match asker {
                    DeskAsker::Operator => w.u32(0),
                    DeskAsker::Caller(issuer, subject) => {
                        w.u32(1);
                        w.0.push(*issuer);
                        w.bytes(subject);
                    }
                }
                w.u64(*pin);
                w.bytes(frame);
            }
            Self::DeskTimeline(budget) => {
                w.u32(10);
                w.u64(*budget);
            }
            Self::DeskAt(ask, asker, pin, target, frame) => {
                w.u32(11);
                w.u64(*ask);
                match asker {
                    DeskAsker::Operator => w.u32(0),
                    DeskAsker::Caller(issuer, subject) => {
                        w.u32(1);
                        w.0.push(*issuer);
                        w.bytes(subject);
                    }
                }
                w.u64(*pin);
                match target {
                    DeskTarget::Latest => w.u32(0),
                    DeskTarget::Version(branch, version) => {
                        w.u32(1);
                        w.u32(*branch);
                        w.u64(*version);
                    }
                    DeskTarget::At(branch, ms) => {
                        w.u32(2);
                        w.u32(*branch);
                        w.u64(*ms);
                    }
                    DeskTarget::Diff(from, to) => {
                        w.u32(3);
                        from.put(w);
                        to.put(w);
                    }
                    DeskTarget::DiffLast => w.u32(4),
                    DeskTarget::DiffBase => w.u32(5),
                }
                w.bytes(frame);
            }
            Self::Drain => w.u32(12),
            Self::Rows(body) => {
                w.u32(14);
                w.bytes(body);
            }
            Self::Hold(attempt) => {
                w.u32(15);
                w.bytes(attempt);
            }
            Self::Child(place_key, ask, instance) => {
                w.u32(16);
                w.bytes(place_key.as_bytes());
                w.u64(*ask);
                w.bytes(instance);
            }
            Self::HorizonTime(ask, answer) => {
                w.u32(17);
                w.u64(*ask);
                answer.put(w);
            }
            Self::SettleForFork(hi, lo, attempt) => {
                w.u32(18);
                w.u64(*hi);
                w.u64(*lo);
                w.bytes(attempt);
            }
            Self::RegistryCounts(ask, keys, expected) => {
                w.u32(20);
                w.bytes(ask);
                w.len(keys.len());
                for key in keys {
                    w.bytes(&key.tag);
                    w.bytes(&key.fence);
                }
                w.option(expected, |w, v| put_counts(w, v));
            }
            Self::RegistryCountsRelease(ask) => {
                w.u32(21);
                w.bytes(ask);
            }
            Self::HubCall(call) => {
                w.u32(22);
                call.put(w);
            }
            Self::HubCancel(ticket) => {
                w.u32(23);
                ticket.put(w);
            }
            Self::ForkStatus(key, ask, owner, hi, lo) => {
                w.u32(25);
                w.bytes(key.as_bytes());
                w.u64(*ask);
                w.bytes(owner);
                w.u64(*hi);
                w.u64(*lo);
            }
            Self::FenceForkCapture(hi, lo, attempt) => {
                w.u32(24);
                w.u64(*hi);
                w.u64(*lo);
                w.bytes(attempt);
            }
            Self::CaptureForkDirectory(hi, lo, attempt, allowance) => {
                w.u32(19);
                w.u64(*hi);
                w.u64(*lo);
                w.bytes(attempt);
                w.u64(*allowance);
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Export(r.bytes()?, r.bool()?),
            1 => Self::Import(r.bytes()?, r.bytes()?, r.bytes()?, r.bytes()?),
            2 => Self::Cutover(
                r.bytes()?,
                r.bytes()?,
                r.u64()?,
                r.bool()?,
                get_horizon(r)?,
                get_recipe(r)?,
            ),
            3 => Self::Abort(r.bytes()?, r.option(Reader::bytes)?),
            4 => Self::StoreAccepted,
            5 => Self::Backup(r.bytes()?),
            6 => Self::Stage {
                revision: r.bytes()?,
                digest: r.bytes()?,
                target: r.string()?,
                store: (r.u64()?, r.u64()?),
                activation: r.u64()?,
                predecessor: r.bytes()?,
                max_pause_ms: r.u64()?,
            },
            7 => Self::Published,
            8 => Self::Snapshot,
            9 => Self::Desk(
                r.u64()?,
                match r.u32()? {
                    0 => DeskAsker::Operator,
                    1 => DeskAsker::Caller(r.u8()?, r.bytes()?),
                    _ => return Err(malformed("desk asker tag")),
                },
                r.u64()?,
                r.bytes()?,
            ),
            10 => Self::DeskTimeline(r.u64()?),
            11 => Self::DeskAt(
                r.u64()?,
                match r.u32()? {
                    0 => DeskAsker::Operator,
                    1 => DeskAsker::Caller(r.u8()?, r.bytes()?),
                    _ => return Err(malformed("desk asker tag")),
                },
                r.u64()?,
                match r.u32()? {
                    0 => DeskTarget::Latest,
                    1 => DeskTarget::Version(r.u32()?, r.u64()?),
                    2 => DeskTarget::At(r.u32()?, r.u64()?),
                    3 => DeskTarget::Diff(DeskBoundary::get(r)?, DeskBoundary::get(r)?),
                    4 => DeskTarget::DiffLast,
                    5 => DeskTarget::DiffBase,
                    _ => return Err(malformed("desk target tag")),
                },
                r.bytes()?,
            ),
            12 => Self::Drain,
            14 => Self::Rows(r.bytes()?),
            15 => Self::Hold(r.bytes()?),
            16 => Self::Child(r.string()?, r.u64()?, r.bytes()?),
            17 => Self::HorizonTime(r.u64()?, HorizonTimeAnswer::get(r)?),
            18 => Self::SettleForFork(r.u64()?, r.u64()?, fork_attempt(r)?),
            19 => Self::CaptureForkDirectory(r.u64()?, r.u64()?, fork_attempt(r)?, r.u64()?),
            20 => {
                let ask = r.bytes()?;
                let keys = (0..r.count(8)?)
                    .map(|_| {
                        Ok(ClassCountKey {
                            tag: r.bytes()?,
                            fence: r.bytes()?,
                        })
                    })
                    .collect::<io::Result<_>>()?;
                Self::RegistryCounts(ask, keys, r.option(get_counts)?)
            }
            21 => Self::RegistryCountsRelease(r.bytes()?),
            22 => Self::HubCall(HubCall::get(r)?),
            23 => Self::HubCancel(HubTicket::get(r)?),
            25 => Self::ForkStatus(r.string()?, r.u64()?, r.bytes()?, r.u64()?, r.u64()?),
            24 => Self::FenceForkCapture(r.u64()?, r.u64()?, fork_attempt(r)?),
            _ => return Err(malformed("host command tag")),
        })
    }
}

impl Wire for PlaceReady {
    fn put(&self, w: &mut Writer) {
        w.u64(self.version);
        w.u64(self.store_hi);
        w.u64(self.store_lo);
        w.bytes(&self.release);
        w.u64(self.ready_ns);
        w.u64(self.ingress_sockets);
        w.bytes(&self.read);
        w.bytes(&self.describe);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            version: r.u64()?,
            store_hi: r.u64()?,
            store_lo: r.u64()?,
            release: r.bytes()?,
            ready_ns: r.u64()?,
            ingress_sockets: r.u64()?,
            read: r.bytes()?,
            describe: r.bytes()?,
        })
    }
}

impl Wire for CutoverAnswer {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Installed(version, waiting) => {
                w.u32(0);
                w.u64(*version);
                w.bool(*waiting);
            }
            Self::Drift => w.u32(1),
            Self::Refused(reason) => {
                w.u32(2);
                w.bytes(reason.as_bytes());
            }
            Self::Uncertain => w.u32(3),
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Installed(r.u64()?, r.bool()?),
            1 => Self::Drift,
            2 => Self::Refused(r.string()?),
            3 => Self::Uncertain,
            _ => return Err(malformed("cutover answer tag")),
        })
    }
}

impl Wire for Handed {
    fn put(&self, w: &mut Writer) {
        w.u32(match self {
            Self::First => 0,
            Self::Same => 1,
            Self::Other => 2,
        });
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::First,
            1 => Self::Same,
            2 => Self::Other,
            _ => return Err(malformed("handed tag")),
        })
    }
}

impl Wire for ChildFill {
    fn put(&self, w: &mut Writer) {
        w.bytes(&self.key);
        w.bytes(&self.seed);
        w.bytes(&self.digest);
        w.option(&self.template, |w, template| w.bytes(template));
        self.handed.put(w);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            key: r.bytes()?,
            seed: r.bytes()?,
            digest: r.bytes()?,
            template: r.option(Reader::bytes)?,
            handed: Handed::get(r)?,
        })
    }
}

impl Wire for ChildAnswer {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Live(fill) => {
                w.u32(0);
                fill.put(w);
            }
            Self::None => w.u32(1),
            Self::Unavailable => w.u32(2),
            Self::Seated(digest) => {
                w.u32(3);
                w.bytes(digest);
            }
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Live(ChildFill::get(r)?),
            1 => Self::None,
            2 => Self::Unavailable,
            3 => Self::Seated(r.bytes()?),
            _ => return Err(malformed("child answer tag")),
        })
    }
}

impl Wire for AwakeWhy {
    fn put(&self, w: &mut Writer) {
        w.u32(match self {
            Self::Session => 0,
            Self::Worker => 1,
            Self::Run => 2,
            Self::ExportLease => 3,
            Self::TriggerDue => 4,
            Self::Control => 5,
            Self::DeployHold => 6,
        });
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Session,
            1 => Self::Worker,
            2 => Self::Run,
            3 => Self::ExportLease,
            4 => Self::TriggerDue,
            5 => Self::Control,
            6 => Self::DeployHold,
            _ => return Err(malformed("awake why tag")),
        })
    }
}

impl Wire for HostReply {
    fn put(&self, w: &mut Writer) {
        match self {
            Self::Opened(ready) => {
                w.u32(0);
                ready.put(w);
            }
            Self::Current(version, release) => {
                w.u32(1);
                w.u64(*version);
                w.bytes(release);
            }
            Self::Refused(why) => (w.u32(2), w.bytes(why.as_bytes())).1,
            Self::Exported(version, name) => {
                w.u32(3);
                w.u64(*version);
                w.bytes(name.as_bytes());
            }
            Self::Imported(hash, digest, changes, plan_digest) => {
                w.u32(4);
                w.bytes(hash);
                w.bytes(digest);
                w.len(changes.len());
                changes.iter().for_each(|change| w.bytes(change));
                w.bytes(plan_digest);
            }
            Self::Installed(version, waiting) => {
                w.u32(5);
                w.u64(*version);
                w.bool(*waiting);
            }
            Self::Drift => w.u32(6),
            Self::Aborted => w.u32(7),
            Self::Uncertain => w.u32(8),
            Self::WriteAck(at) => (w.u32(9), w.u64(*at)).1,
            Self::StoreMismatch(ehi, elo, ahi, alo) => {
                w.u32(10);
                w.u64(*ehi);
                w.u64(*elo);
                w.u64(*ahi);
                w.u64(*alo);
            }
            Self::InstallRefused(why) => {
                w.u32(11);
                why.put(w);
            }
            Self::BackedUp(store_hi, store_lo, head, name) => {
                w.u32(12);
                w.u64(*store_hi);
                w.u64(*store_lo);
                w.u64(*head);
                w.bytes(name.as_bytes());
            }
            Self::WakeReport(due) => {
                w.u32(14);
                w.option(due, |w, value| w.u64(*value));
            }
            Self::Deposed(epoch, holder, origin) => {
                w.u32(13);
                w.u64(*epoch);
                w.bytes(holder);
                w.option(origin, |w, origin| origin.put(w));
            }
            Self::Snapshot(bytes) => (w.u32(15), w.bytes(bytes)).1,
            Self::Desk(ask, pin, reply, note) => {
                w.u32(16);
                w.u64(*ask);
                w.u64(*pin);
                w.bytes(reply);
                w.bytes(note.collection.as_bytes());
                w.u32(note.plan);
                w.u64(note.rows);
                w.u64(note.read_bytes);
                w.bool(note.refused);
            }
            Self::Rows(body) => {
                w.u32(18);
                w.bytes(body);
            }
            Self::Staged(version, describe) => (w.u32(17), w.u64(*version), w.bytes(describe)).2,
            Self::Cutover(attempt, answer) => {
                w.u32(20);
                w.bytes(attempt);
                answer.put(w);
            }
            Self::Drained => w.u32(21),
            Self::Published => w.u32(22),
            Self::Held(held) => {
                w.u32(23);
                w.bool(*held);
            }
            Self::Owed(bytes) => (w.u32(24), w.bytes(bytes)).1,
            Self::Child(place_key, ask, answer) => {
                w.u32(25);
                w.bytes(place_key.as_bytes());
                w.u64(*ask);
                answer.put(w);
            }
            Self::Awake(why) => {
                w.u32(26);
                why.put(w);
            }
            Self::HorizonTimeAsk(ask) => {
                w.u32(27);
                w.u64(*ask);
            }
            Self::RegistryCounts(ask, found) => {
                w.u32(29);
                w.bytes(ask);
                w.option(found, |w, (counts, fenced)| {
                    put_counts(w, counts);
                    w.bool(*fenced);
                });
            }
            Self::HubAnswer(ticket, reply) => {
                w.u32(30);
                ticket.put(w);
                w.bytes(reply);
            }
            Self::MailboxDepth(at, depth) => {
                w.u32(31);
                w.u64(*at);
                w.u64(*depth);
            }
            Self::ForkCaptured(attempt, hi, lo, head) => {
                w.u32(32);
                w.bytes(attempt);
                w.u64(*hi);
                w.u64(*lo);
                w.u64(*head);
            }
            Self::ForkFenced(attempt, hi, lo) => {
                w.u32(34);
                w.bytes(attempt);
                w.u64(*hi);
                w.u64(*lo);
            }
            Self::ForkRefused(attempt, reason) => {
                w.u32(33);
                w.bytes(attempt);
                w.bytes(reason);
            }
            Self::ForkSettled(attempt, witness) => {
                w.u32(28);
                w.bytes(attempt);
                w.bytes(witness);
            }
            Self::Flight(sample) => {
                w.u32(19);
                w.bool(sample.deadline_miss);
                w.option(&sample.worker_ns, |w, at| w.u64(*at));
                w.option(&sample.store_reply_ns, |w, at| w.u64(*at));
                w.u64(sample.total_ns);
                w.u64(sample.observed);
                w.u64(sample.suppressed);
                w.u64(sample.lost);
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Opened(PlaceReady::get(r)?),
            1 => Self::Current(r.u64()?, r.bytes()?),
            2 => Self::Refused(r.string()?),
            3 => Self::Exported(r.u64()?, r.string()?),
            4 => Self::Imported(
                r.bytes()?,
                r.bytes()?,
                {
                    let n = r.count(4)?;
                    (0..n).map(|_| r.bytes()).collect::<io::Result<_>>()?
                },
                r.bytes()?,
            ),
            5 => Self::Installed(r.u64()?, r.bool()?),
            6 => Self::Drift,
            7 => Self::Aborted,
            8 => Self::Uncertain,
            9 => Self::WriteAck(r.u64()?),
            10 => Self::StoreMismatch(r.u64()?, r.u64()?, r.u64()?, r.u64()?),
            11 => Self::InstallRefused(InstallRefusal::get(r)?),
            12 => Self::BackedUp(r.u64()?, r.u64()?, r.u64()?, r.string()?),
            13 => Self::Deposed(r.u64()?, r.bytes()?, r.option(Origin::get)?),
            14 => Self::WakeReport(r.option(Reader::u64)?),
            15 => Self::Snapshot(r.bytes()?),
            16 => Self::Desk(
                r.u64()?,
                r.u64()?,
                r.bytes()?,
                DeskNote {
                    collection: r.string()?,
                    plan: match r.u32()? {
                        plan @ 0..=6 => plan,
                        _ => return Err(malformed("desk plan tag")),
                    },
                    rows: r.u64()?,
                    read_bytes: r.u64()?,
                    refused: r.bool()?,
                },
            ),
            17 => Self::Staged(r.u64()?, r.bytes()?),
            18 => Self::Rows(r.bytes()?),
            19 => Self::Flight(super::super::flight::Sample {
                deadline_miss: r.bool()?,
                worker_ns: r.option(Reader::u64)?,
                store_reply_ns: r.option(Reader::u64)?,
                total_ns: r.u64()?,
                observed: r.u64()?,
                suppressed: r.u64()?,
                lost: r.u64()?,
            }),
            20 => Self::Cutover(r.bytes()?, CutoverAnswer::get(r)?),
            21 => Self::Drained,
            22 => Self::Published,
            23 => Self::Held(r.bool()?),
            24 => Self::Owed(r.bytes()?),
            25 => Self::Child(r.string()?, r.u64()?, ChildAnswer::get(r)?),
            26 => Self::Awake(AwakeWhy::get(r)?),
            27 => Self::HorizonTimeAsk(r.u64()?),
            28 => {
                let attempt = fork_attempt(r)?;
                let witness = r.slice()?;
                if witness.len() != 152 {
                    return Err(malformed("fork observation"));
                }
                Self::ForkSettled(attempt, witness.to_vec())
            }
            29 => Self::RegistryCounts(r.bytes()?, r.option(|r| Ok((get_counts(r)?, r.bool()?)))?),
            30 => {
                let ticket = HubTicket::get(r)?;
                let reply = r.slice()?;
                if !valid_hub_reply(reply) {
                    return Err(malformed("Hub answer"));
                }
                Self::HubAnswer(ticket, reply.to_vec())
            }
            31 => Self::MailboxDepth(r.u64()?, r.u64()?),
            34 => Self::ForkFenced(fork_attempt(r)?, r.u64()?, r.u64()?),
            32 => Self::ForkCaptured(fork_attempt(r)?, r.u64()?, r.u64()?, r.u64()?),
            33 => {
                let attempt = fork_attempt(r)?;
                let reason = r.slice()?;
                if !matches!(reason, [2..=6 | 10 | 13..=14 | 16..=19] | [15, 0..=5]) {
                    return Err(malformed("fork holder refusal"));
                }
                Self::ForkRefused(attempt, reason.to_vec())
            }
            _ => return Err(malformed("host reply tag")),
        })
    }
}

impl Wire for Origin {
    fn put(&self, w: &mut Writer) {
        w.u64(self.epoch);
        w.bytes(&self.attempt);
        w.u32(match self.class {
            ClaimClass::Permit => 0,
            ClaimClass::Continue => 1,
            ClaimClass::Adopt => 2,
        });
        w.u64(self.permit_epoch);
        w.bytes(&self.permit_attempt);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            epoch: r.u64()?,
            attempt: r.bytes()?,
            class: match r.u32()? {
                0 => ClaimClass::Permit,
                1 => ClaimClass::Continue,
                2 => ClaimClass::Adopt,
                _ => return Err(malformed("claim class tag")),
            },
            permit_epoch: r.u64()?,
            permit_attempt: r.bytes()?,
        })
    }
}
