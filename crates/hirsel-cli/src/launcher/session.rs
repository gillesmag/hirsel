//! The control session between the platform host and the launcher.
//!
//! Each frame carries one value from `core/programs/platform/launcher.hirsel`, prefixed by
//! its u32 little-endian byte length. The field widths and sum tags follow the Hirsel
//! value codec (core/std/api/codec.md).
use hirsel_core_driver::code_admission::ObjectKey;
use std::io;

pub(crate) use super::grants::Grants;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Attempt {
    pub(crate) hi: u64,
    pub(crate) lo: u64,
}

impl Attempt {
    pub(crate) fn bytes(self) -> [u8; 16] {
        let mut out = [0; 16];
        out[..8].copy_from_slice(&self.hi.to_le_bytes());
        out[8..].copy_from_slice(&self.lo.to_le_bytes());
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Group {
    pub(crate) name: String,
    pub(crate) incarnation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Role {
    Install(u64),
    Serving(u64),
    Describe(Attempt),
    Preview(Attempt),
    Prepare(Attempt),
    StoreControl(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Child {
    pub(crate) group: Group,
    pub(crate) role: Role,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Launch {
    pub(crate) group: Group,
    pub(crate) assembly: Vec<u8>,
    pub(crate) args: Vec<String>,
    pub(crate) mode: Mode,
    pub(crate) recording: Option<Recording>,
    /// The asset generation (`STATE/assets/generations/<digest>`) whose tree the launcher
    /// opens and hands the child, so its read-only grants open there before the group directory;
    /// `None` hands no tree.
    pub(crate) assets: Option<Vec<u8>>,
    /// The Fleet Place and its seat incarnation; `None` for a group with no Fleet seat.
    pub(crate) place: Option<(u64, u64)>,
    /// The Bucket the launch's Store opens on.
    pub(crate) seat: Option<Seat>,
}

impl Launch {
    fn valid_archive(&self) -> bool {
        let Mode::Serving(_, serve) = &self.mode else {
            return true;
        };
        let Some(open) = &serve.archive else {
            return true;
        };
        let binding = &open.binding;
        binding.id != 0
            && binding.fleet.len() == 32
            && binding.attachment_epoch != 0
            && binding.group_incarnation == self.group.incarnation
            && open.policy.revision != 0
            && open.policy.pitr_days != Some(0)
            && open.op_ms != 0
            && open.read.generation != 0
            && open.write.generation != 0
            && open.read.recipient.len() == 32
            && open.read.recipient == open.write.recipient
            && match (&binding.target, serve.store_id) {
                (crate::operator::ArchiveTarget::Existing(id), Some(store)) => {
                    (id.hi, id.lo) == store
                }
                (crate::operator::ArchiveTarget::Genesis, Some(_)) => false,
                (_, None) => true,
            }
    }

    pub(crate) fn child(&self) -> Child {
        Child {
            group: self.group.clone(),
            role: self.mode.role(),
        }
    }
}

/// runner's `HostCommand`, relayed to a serving child's private endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HostCommand {
    Export(Vec<u8>, bool),
    Import(Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>),
    Cutover(Vec<u8>, Vec<u8>, u64, bool),
    Abort(Vec<u8>, Option<Vec<u8>>),
    StoreAccepted,
    Backup(Vec<u8>),
    /// Stage the registration the host leased on the resident Execution.
    Stage {
        revision: Vec<u8>,
        digest: Vec<u8>,
        target: String,
        store: (u64, u64),
        activation: u64,
        predecessor: Vec<u8>,
        max_pause_ms: u64,
    },
    /// The host published the staged checkout and routes.
    Published,
    /// Take the catalog snapshot of the serving Store at its head.
    Snapshot,
    /// One Store desk read frame (RUNNER-SPEC §14.13): the ask number, who asked, the pin
    /// (0 for a new one) and the `store.desk_frame.Request` bytes.
    Desk(u64, DeskAsker, u64, Vec<u8>),
    /// Configures the `hirsel dev` Place's bounded session timeline byte budget.
    DeskTimeline(u64),
    /// One Store desk read frame targeting a specific timeline boundary when `pin == 0`.
    DeskAt(u64, DeskAsker, u64, DeskTarget, Vec<u8>),
    /// Stop a packed Place over its lifecycle stream when it lacks Process.
    Drain,
    /// Acknowledgement sent only on the private certs child stream.
    StoreAcceptedFront,
    Rows(Vec<u8>),
    ArchivePolicy(crate::operator::ArchivePolicyDecisionProof),
    /// Keep the serving head up for this deploy attempt (RUNNER-SPEC §14.4 "The deploy hold").
    Hold(Vec<u8>),
    /// Look up a class child by PlaceKey and the asking Catalog's 16-byte instance.
    Child(String, Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlaceReady {
    pub(crate) version: u64,
    pub(crate) store_hi: u64,
    pub(crate) store_lo: u64,
    pub(crate) release: Vec<u8>,
    pub(crate) ready_ns: u64,
    pub(crate) ingress_sockets: u64,
    pub(crate) read: Vec<u8>,
    /// The opened release's encoded Describe.
    pub(crate) describe: Vec<u8>,
    pub(crate) archive: Option<crate::operator::ArchiveActivationReceipt>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CutoverAnswer {
    Installed(u64, bool),
    Drift,
    Refused(String),
    Uncertain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Handed {
    First,
    Same,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChildFill {
    pub(crate) key: Vec<u8>,
    pub(crate) seed: Vec<u8>,
    pub(crate) digest: Vec<u8>,
    pub(crate) template: Option<Vec<u8>>,
    pub(crate) handed: Handed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ChildAnswer {
    Live(ChildFill),
    Gone,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AwakeWhy {
    Session,
    Worker,
    Run,
    ExportLease,
    TriggerDue,
    Control,
}

/// runner's `HostReply`, a serving child's answer or notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HostReply {
    Opened(PlaceReady),
    Current(u64, Vec<u8>),
    Refused(String),
    Exported(u64, String),
    /// The installed hash, then OLD's migration of the bound PREPARED: its digest and
    /// changed catalog keys.
    Imported(Vec<u8>, Vec<u8>, Vec<Vec<u8>>, Vec<u8>),
    Installed(u64, bool),
    Drift,
    Aborted,
    Uncertain,
    WriteAck(u64),
    StoreMismatch(u64, u64, u64, u64),
    InstallRefused(InstallRefusal),
    BackedUp(u64, u64, u64, String),
    /// The deposing head's pair and its ORIGIN (RUNNER-SPEC §14.6).
    Deposed(u64, Vec<u8>, Option<Origin>),
    WakeReport(Option<u64>),
    /// The codec bytes of the serving Store's catalog snapshot.
    Snapshot(Vec<u8>),
    /// A desk frame's answer: the ask number, the pin it was answered at, the
    /// `store.desk_frame.Reply` bytes and the note the host logs.
    Desk(u64, u64, Vec<u8>, DeskNote),
    /// The staged candidate is durable and waits for the host's publication; its
    /// encoded Describe.
    Staged(u64, Vec<u8>),
    Rows(Vec<u8>),
    Flight(super::flight::Sample),
    Cutover(Vec<u8>, CutoverAnswer),
    Drained,
    ArchivePolicy(Result<crate::operator::ArchivePolicyReceipt, String>),
    Published,
    /// The answer to `Hold`: true when held, false when the stop is decided and the End follows.
    Held(bool),
    /// Unasked: the codec of the serving Store's `List[store.Owed]`, sent on each change;
    /// the launcher keeps the last one and replays it after an inventory (RUNNER-SPEC §12.5).
    Owed(Vec<u8>),
    /// The Hub's answer to `Child` for this PlaceKey.
    Child(String, ChildAnswer),
    /// Why a Place stayed awake when its idle deadline expired (RUNNER-SPEC §14.4).
    Awake(AwakeWhy),
}

pub(crate) use super::places::InstallRefusal;

/// `store.ClaimClass`, as its codec tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClaimClass {
    Permit,
    Continue,
    Adopt,
}

/// `store.Origin`: how the head's epoch was claimed (STORE-SPEC §12.3 "ORIGIN").
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
    pub(crate) epoch: u64,
    pub(crate) attempt: Vec<u8>,
    pub(crate) class: ClaimClass,
    pub(crate) permit_epoch: u64,
    pub(crate) permit_attempt: Vec<u8>,
}

/// The largest encoded edge routing table accepted on the control session (launch.md "The edge feed").
pub(crate) const EDGE_ROUTES_MAX: usize = 262_144;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ManifestFile {
    pub(crate) path: String,
    pub(crate) digest: Vec<u8>,
    pub(crate) len: u64,
}

impl Wire for ManifestFile {
    fn put(&self, w: &mut Writer) {
        w.bytes(self.path.as_bytes());
        w.bytes(&self.digest);
        w.u64(self.len);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            path: r.string()?,
            digest: r.bytes()?,
            len: r.u64()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Hello,
    Bind(Group, String),
    Close(Group),
    Start(Launch),
    Stop(Child),
    Kill(Child),
    Acknowledge(Child),
    Command(Child, HostCommand),
    Retire(Group),
    Release(Attempt),
    CollectBegin,
    Collect(Vec<Vec<u8>>),
    Admit(Group, Attempt, Input, Approvals, u64),
    AdmitData(Attempt, Vec<u8>),
    AdmitEnd(Attempt),
    Assemble(Attempt),
    CutoverAck(Child, Attempt),
    CollectAbort,
    SelectServing(Child, u64),
    /// Delete the directory a `Delete` retirement owes for this group name; the launcher
    /// derives the directory from the name.
    DeleteStore(String),
    /// The reply body to the child's `places` request with this number.
    PlacesAnswered(Child, u64, Vec<u8>),
    /// The host's answer about a key the ingress sought.
    PlaceFound(String, Finding),
    /// Run the Fleet link helper on this listen address for this node and incarnation,
    /// with this roster row (fleet.md FLT-10). A helper of another incarnation is ended
    /// first; one of this incarnation is left running.
    StartLink(String, u64, u64, Vec<u8>),
    /// The whole edge routing table from the catalog (launch.md "The edge feed").
    EdgeRoutes(Vec<u8>),
    StartJournal(u64, String, String, String, String),
    JournalDecision(u64, Child, Option<String>),
    SuspendServing(Child),
    RestoreOperation(u64, Vec<u8>),
    EraseSeat(u64, u64, Seat, Vec<u8>),
    InstallWorkerBucket(u64, Vec<u8>),
    StageAssets(Group, Attempt, Vec<String>, Vec<ManifestFile>, u64),
    StageAssetsData(Attempt, Vec<u8>),
    StageAssetsEnd(Attempt),
    StartCapture(Launch, Attempt, Vec<u8>),
    ReadCapture(Attempt, u64, u64),
    DropCapture(Attempt),
    SampleResidents(u64, Vec<Child>),
    /// Remove the Place directory of Place P at seat incarnation I.
    DropPlace(u64, u64),
}

/// What the host says of a key under which no Place is live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finding {
    /// No Place is registered under the key: never registered, or removed.
    Unregistered,
    /// The Place is registered and the host does not wake it.
    Unwakeable,
    /// The host is waking the Place; it registers once it serves.
    Waking,
}

impl Finding {
    /// The word the ingress control record carries.
    pub(crate) fn word(self) -> u64 {
        match self {
            Self::Unregistered => 1,
            Self::Unwakeable => 2,
            Self::Waking => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(crate) activation: u64,
    pub(crate) assembly: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChildState {
    pub(crate) child: Child,
    pub(crate) phase: Phase,
    pub(crate) selection: Option<Selection>,
    pub(crate) answer: Option<HostReply>,
    pub(crate) store_accepted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Inventory(Vec<ChildState>, Vec<Group>, Vec<(Child, Attempt)>),
    Launched(Child, Phase),
    Refused(Child, Refusal),
    Ended(Child, End),
    Arrived(Group),
    Bound(Group, String),
    BindFailed(Group, String),
    Closed(Group),
    Retired(Group),
    Placed(Child, HostReply),
    Fenced,
    Collected(u64),
    Answered(Child, Vec<u8>),
    Need(Attempt, Vec<ObjectKey>, bool),
    Admitted(Attempt, Vec<u8>, Summary, String),
    Assembled(Attempt, Vec<u8>, Vec<u8>, u64, u64),
    AdmissionFailed(Attempt, Failure),
    CutoverResult(Child, Attempt, HostReply),
    RecoveredAssembly(Attempt, Vec<u8>, Vec<u8>, u64, u64, Vec<u8>),
    /// Nothing is left of the store `DeleteStore` named for this group.
    StoreDeleted(String),
    /// A Hub child's `places` request: its number on the child's stream, the name of the
    /// `Places` parameter at its position, and the request body as the child sent it.
    PlacesAsked(Child, u64, String, Vec<u8>),
    /// No Place is live under this key while a Front exchange waits on it.
    PlaceSought(String),
    /// The link helper started for this incarnation ended.
    LinkEnded(u64, End),
    JournalConnected(u64),
    JournalOffered(u64, Child),
    JournalEnded(u64, End),
    PublishAdmitted(Attempt, Vec<u8>, Summary, Vec<[u8; 32]>),
    PublishAssembled(Attempt, Vec<u8>, u64, u64, Vec<u8>),
    /// The Telemetry Unit exited 64 and will not be restarted.
    TelemetryRefusedSettings,
    OperatorOffer(u64, Vec<u8>, bool),
    RestoreResult(u64, Vec<u8>),
    SeatStoreDeleted(u64, u64, Vec<u8>),
    WorkerBucketInstalled(u64, bool),
    AssetsNeed(Attempt, Vec<Vec<u8>>, bool),
    /// The staged asset generation's digest: `Launch.assets` names it.
    AssetsStaged(Attempt, Vec<u8>),
    AssetsFailed(Attempt, String),
    CapturePart(Attempt, u64, Vec<u8>, bool),
    CaptureFailed(Attempt, String),
    ResidentsSampled(u64, Vec<(Child, u64, u64)>),
    /// The ingress's whole set of refused certificate rows (docs/spec/certs.md CERT-5).
    EdgeRowsRefused(Vec<EdgeRefused>),
    /// The sweep `Collect` started ended on an I/O error; the fence is released.
    CollectFailed,
    /// Nothing is left of the Place directory `DropPlace` named.
    PlaceDropped(u64, u64),
}

/// A certificate row the ingress did not install: its name, the certificate Place snapshot
/// version whose answer carried it, and the reason the host's status shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EdgeRefused {
    pub(crate) name: String,
    pub(crate) version: u64,
    pub(crate) reason: String,
}

pub(crate) fn malformed(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    pub(super) fn finished(&self) -> bool {
        self.at == self.bytes.len()
    }

    pub(super) fn slice(&mut self) -> io::Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| malformed("truncated session value"))?;
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }
    pub(crate) fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub(crate) fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub(crate) fn i32(&mut self) -> io::Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub(crate) fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub(crate) fn bool(&mut self) -> io::Result<bool> {
        match self.take(1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(malformed("session bool")),
        }
    }
    pub(crate) fn bytes(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.slice()?.to_vec())
    }
    pub(crate) fn string(&mut self) -> io::Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| malformed("session string"))
    }
    pub(crate) fn strings(&mut self) -> io::Result<Vec<String>> {
        (0..self.count(4)?).map(|_| self.string()).collect()
    }
    pub(crate) fn count(&mut self, least: usize) -> io::Result<usize> {
        // A count can claim no more elements than the bytes left can hold.
        let n = self.u32()? as usize;
        if n.saturating_mul(least) > self.bytes.len() - self.at {
            return Err(malformed("session count"));
        }
        Ok(n)
    }
    pub(crate) fn option<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> io::Result<T>,
    ) -> io::Result<Option<T>> {
        match self.u32()? {
            0 => Ok(None),
            1 => f(self).map(Some),
            _ => Err(malformed("session option tag")),
        }
    }
}

#[derive(Default)]
pub(crate) struct Writer(pub(crate) Vec<u8>);

impl Writer {
    pub(crate) fn u32(&mut self, x: u32) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    pub(crate) fn i32(&mut self, x: i32) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    pub(crate) fn u64(&mut self, x: u64) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    pub(crate) fn bool(&mut self, x: bool) {
        self.0.push(u8::from(x));
    }
    pub(crate) fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).expect("session count fits u32"));
    }
    pub(crate) fn bytes(&mut self, x: &[u8]) {
        self.len(x.len());
        self.0.extend_from_slice(x);
    }
    pub(crate) fn strings(&mut self, strings: &[String]) {
        self.len(strings.len());
        for text in strings {
            self.bytes(text.as_bytes());
        }
    }
    pub(crate) fn option<T>(&mut self, x: &Option<T>, f: impl FnOnce(&mut Self, &T)) {
        match x {
            None => self.u32(0),
            Some(value) => {
                self.u32(1);
                f(self, value);
            }
        }
    }
}

pub(crate) trait Wire: Sized {
    fn put(&self, w: &mut Writer);
    fn get(r: &mut Reader<'_>) -> io::Result<Self>;

    fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        self.put(&mut w);
        w.0
    }
    fn decode(bytes: &[u8]) -> io::Result<Self> {
        let mut r = Reader { bytes, at: 0 };
        let value = Self::get(&mut r)?;
        if r.at != bytes.len() {
            return Err(malformed("trailing session bytes"));
        }
        Ok(value)
    }
}

impl Wire for Attempt {
    fn put(&self, w: &mut Writer) {
        w.u64(self.hi);
        w.u64(self.lo);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            hi: r.u64()?,
            lo: r.u64()?,
        })
    }
}

impl Wire for Group {
    fn put(&self, w: &mut Writer) {
        w.bytes(self.name.as_bytes());
        w.u64(self.incarnation);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            name: r.string()?,
            incarnation: r.u64()?,
        })
    }
}

impl Wire for Role {
    fn put(&self, w: &mut Writer) {
        match *self {
            Self::Install(g) => (w.u32(0), w.u64(g)).1,
            Self::Serving(g) => (w.u32(1), w.u64(g)).1,
            Self::Describe(a) => (w.u32(2), a.put(w)).1,
            Self::Preview(a) => (w.u32(3), a.put(w)).1,
            Self::Prepare(a) => (w.u32(4), a.put(w)).1,
            Self::StoreControl(g) => (w.u32(5), w.u64(g)).1,
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Install(r.u64()?),
            1 => Self::Serving(r.u64()?),
            2 => Self::Describe(Attempt::get(r)?),
            3 => Self::Preview(Attempt::get(r)?),
            4 => Self::Prepare(Attempt::get(r)?),
            5 => Self::StoreControl(r.u64()?),
            _ => return Err(malformed("role tag")),
        })
    }
}

impl Wire for Child {
    fn put(&self, w: &mut Writer) {
        self.group.put(w);
        self.role.put(w);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            group: Group::get(r)?,
            role: Role::get(r)?,
        })
    }
}

impl Wire for Launch {
    fn put(&self, w: &mut Writer) {
        self.group.put(w);
        w.bytes(&self.assembly);
        w.strings(&self.args);
        self.mode.put(w);
        w.option(&self.recording, |w, recording| {
            w.bytes(&recording.id);
            w.bytes(recording.destination.as_bytes());
        });
        w.option(&self.assets, |w, assets| w.bytes(assets));
        w.option(&self.place, |w, &(place, incarnation)| {
            w.u64(place);
            w.u64(incarnation);
        });
        w.option(&self.seat, |w, seat| seat.put(w));
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        let group = Group::get(r)?;
        let assembly = r.bytes()?;
        let args = r.strings()?;
        let launch = Self {
            group,
            assembly,
            args,
            mode: Mode::get(r)?,
            recording: r.option(|r| {
                Ok(Recording {
                    id: r.bytes()?,
                    destination: r.string()?,
                })
            })?,
            assets: r.option(|r| r.bytes())?,
            place: r.option(|r| Ok((r.u64()?, r.u64()?)))?,
            seat: r.option(Seat::get)?,
        };
        if !launch.valid_archive() {
            return Err(malformed("invalid archive open"));
        }
        Ok(launch)
    }
}

#[path = "session_host.rs"]
mod session_host;
pub(crate) use session_host::{DeskAsker, DeskBoundary, DeskNote, DeskTarget};

#[path = "admission.rs"]
mod admission;
pub(crate) use admission::{
    Approvals, Failure, Green, Input, PublishChild, PublishLimit, PublishLimits, Summary,
};

#[path = "wanted.rs"]
mod wanted;
pub(crate) use wanted::*;

// Each row supplies the tag to both directions of the codec.
macro_rules! session_wire {
    ($ty:ty, $error:literal, $w:ident, $r:ident;
        $($tag:literal => $variant:ident $(($($field:ident),+))? $($put:block)? => $get:expr),+ $(,)?
    ) => {
        impl Wire for $ty {
            fn put(&self, $w: &mut Writer) {
                #[repr(u32)]
                enum Tag {
                    $($variant = $tag),+
                }

                match self {
                    $(Self::$variant $(($($field),+))? => {
                        $w.u32(Tag::$variant as u32);
                        $($put)?
                    }),+
                }
            }

            fn get($r: &mut Reader<'_>) -> io::Result<Self> {
                Ok(match $r.u32()? {
                    $($tag => $get,)+
                    _ => return Err(malformed($error)),
                })
            }
        }
    };
}

session_wire!(Request, "request tag", w, r;
    0 => Hello => Self::Hello,
    1 => Bind(g, address) {
        g.put(w);
        w.bytes(address.as_bytes());
    } => Self::Bind(Group::get(r)?, r.string()?),
    2 => Close(g) { g.put(w); } => Self::Close(Group::get(r)?),
    3 => Start(launch) { launch.put(w); } => Self::Start(Launch::get(r)?),
    4 => Stop(c) { c.put(w); } => Self::Stop(Child::get(r)?),
    5 => Kill(c) { c.put(w); } => Self::Kill(Child::get(r)?),
    6 => Acknowledge(c) { c.put(w); } => Self::Acknowledge(Child::get(r)?),
    7 => Command(c, command) {
        c.put(w);
        command.put(w);
    } => Self::Command(Child::get(r)?, HostCommand::get(r)?),
    8 => Retire(g) { g.put(w); } => Self::Retire(Group::get(r)?),
    9 => Release(a) { a.put(w); } => Self::Release(Attempt::get(r)?),
    10 => CollectBegin => Self::CollectBegin,
    11 => Collect(roots) {
        w.len(roots.len());
        for root in roots {
            w.bytes(root);
        }
    } => {
        let n = r.count(4)?;
        Self::Collect((0..n).map(|_| r.bytes()).collect::<io::Result<_>>()?)
    },
    12 => Admit(g, a, input, approvals, deadline_ms) {
        g.put(w);
        a.put(w);
        input.put(w);
        w.bool(approvals.recording);
        w.strings(&approvals.foreign);
        w.strings(&approvals.exec);
        w.option(&approvals.old, |w, old| w.bytes(old));
        put_roots(w, &approvals.packages);
        w.option(&approvals.publish, |w, publish| publish.put(w));
        w.u64(*deadline_ms);
    } => Self::Admit(
        Group::get(r)?,
        Attempt::get(r)?,
        Input::get(r)?,
        Approvals {
            recording: r.bool()?,
            foreign: r.strings()?,
            exec: r.strings()?,
            old: r.option(Reader::bytes)?,
            packages: get_roots(r)?,
            publish: r.option(PublishLimits::get)?,
        },
        r.u64()?,
    ),
    13 => AdmitData(a, bytes) {
        a.put(w);
        w.bytes(bytes);
    } => Self::AdmitData(Attempt::get(r)?, r.bytes()?),
    14 => AdmitEnd(a) { a.put(w); } => Self::AdmitEnd(Attempt::get(r)?),
    15 => Assemble(a) { a.put(w); } => Self::Assemble(Attempt::get(r)?),
    16 => CutoverAck(c, a) {
        c.put(w);
        a.put(w);
    } => Self::CutoverAck(Child::get(r)?, Attempt::get(r)?),
    17 => CollectAbort => Self::CollectAbort,
    18 => SelectServing(child, cut) {
        child.put(w);
        w.u64(*cut);
    } => Self::SelectServing(Child::get(r)?, r.u64()?),
    19 => DeleteStore(name) {
        w.bytes(name.as_bytes());
    } => Self::DeleteStore(r.string()?),
    20 => PlacesAnswered(child, n, reply) {
        child.put(w);
        w.u64(*n);
        w.bytes(reply);
    } => Self::PlacesAnswered(Child::get(r)?, r.u64()?, r.bytes()?),
    21 => PlaceFound(key, finding) {
        w.bytes(key.as_bytes());
        w.u32(finding.word() as u32 - 1);
    } => Self::PlaceFound(r.string()?, match r.u32()? {
        0 => Finding::Unregistered,
        1 => Finding::Unwakeable,
        2 => Finding::Waking,
        _ => return Err(malformed("finding tag")),
    }),
    22 => StartLink(listen, node, incarnation, roster) {
        w.bytes(listen.as_bytes());
        w.u64(*node);
        w.u64(*incarnation);
        w.bytes(roster);
    } => Self::StartLink(r.string()?, r.u64()?, r.u64()?, r.bytes()?),
    23 => EdgeRoutes(table) {
        w.bytes(table);
    } => {
        let table = r.bytes()?;
        if table.len() > EDGE_ROUTES_MAX {
            return Err(malformed("edge routes table too large"));
        }
        Self::EdgeRoutes(table)
    },
    24 => StartJournal(incarnation, endpoint, region, bucket, prefix) {
        w.u64(*incarnation);
        w.bytes(endpoint.as_bytes());
        w.bytes(region.as_bytes());
        w.bytes(bucket.as_bytes());
        w.bytes(prefix.as_bytes());
    } => Self::StartJournal(r.u64()?, r.string()?, r.string()?, r.string()?, r.string()?),
    25 => JournalDecision(transfer, child, reason) {
        w.u64(*transfer);
        child.put(w);
        w.option(reason, |w, why| w.bytes(why.as_bytes()));
    } => Self::JournalDecision(r.u64()?, Child::get(r)?, r.option(Reader::string)?),
    26 => SuspendServing(child) { child.put(w); } => Self::SuspendServing(Child::get(r)?),
    27 => RestoreOperation(conn, ask) { w.u64(*conn); w.bytes(ask); } => Self::RestoreOperation(r.u64()?, r.bytes()?),
    28 => EraseSeat(place, generation, seat, claim) { w.u64(*place); w.u64(*generation); seat.put(w); w.bytes(claim); } => Self::EraseSeat(r.u64()?, r.u64()?, Seat::get(r)?, r.bytes()?),
    29 => InstallWorkerBucket(conn, envelope) { w.u64(*conn); w.bytes(envelope); } => Self::InstallWorkerBucket(r.u64()?, r.bytes()?),
    30 => StageAssets(g, a, roots, files, deadline_ms) {
        g.put(w);
        a.put(w);
        w.strings(roots);
        w.len(files.len());
        for f in files {
            f.put(w);
        }
        w.u64(*deadline_ms);
    } => {
        let g = Group::get(r)?;
        let a = Attempt::get(r)?;
        let roots = r.strings()?;
        let n = r.count(16)?;
        let files = (0..n).map(|_| ManifestFile::get(r)).collect::<io::Result<_>>()?;
        Self::StageAssets(g, a, roots, files, r.u64()?)
    },
    31 => StageAssetsData(a, bytes) {
        a.put(w);
        w.bytes(bytes);
    } => Self::StageAssetsData(Attempt::get(r)?, r.bytes()?),
    32 => StageAssetsEnd(a) { a.put(w); } => Self::StageAssetsEnd(Attempt::get(r)?),
    33 => StartCapture(l, a, ordinary) { l.put(w); a.put(w); w.bytes(ordinary); }
        => Self::StartCapture(Launch::get(r)?, Attempt::get(r)?, r.bytes()?),
    34 => ReadCapture(a, offset, room) { a.put(w); w.u64(*offset); w.u64(*room); } => Self::ReadCapture(Attempt::get(r)?, r.u64()?, r.u64()?),
    36 => SampleResidents(conn, children) {
        w.u64(*conn);
        w.len(children.len());
        for child in children { child.put(w); }
    } => {
        let conn = r.u64()?;
        let n = r.count(16)?;
        Self::SampleResidents(conn, (0..n).map(|_| Child::get(r)).collect::<io::Result<_>>()?)
    },
    35 => DropCapture(a) { a.put(w); } => Self::DropCapture(Attempt::get(r)?),
    37 => DropPlace(place, incarnation) { w.u64(*place); w.u64(*incarnation); }
        => Self::DropPlace(r.u64()?, r.u64()?),
);

#[path = "session_event_wire.rs"]
mod event_wire;

#[path = "session_mode.rs"]
mod mode;
#[cfg(test)]
use mode::MoveEnvelopeTooLarge;
#[cfg(test)]
pub(super) use mode::StoreControl;
pub(crate) use mode::{
    ClassBound, End, InstallKind, Mode, Phase, Recording, Refusal, Seat, Serve, Status,
};

#[path = "frame.rs"]
mod frame;
pub(crate) use frame::{MAX_FRAME, write_frame};

#[cfg(test)]
#[path = "session_laws.rs"]
pub(super) mod tests;
