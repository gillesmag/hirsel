//! The control session between the platform host and the launcher.
//!
//! Each frame carries one value from `core/programs/platform/launcher.hirsel`, prefixed by
//! its u32 little-endian byte length. The field widths and sum tags follow the Hirsel
//! value codec (core/std/api/codec.md).
use hirsel_core_driver::code_admission::ObjectKey;
use std::io;

pub use super::grants::Grants;
pub use super::package_staging::PackageRoot;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Attempt {
    pub hi: u64,
    pub lo: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Group {
    pub name: String,
    pub incarnation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Install(u64),
    Serving(u64),
    Describe(Attempt),
    Preview(Attempt),
    Prepare(Attempt),
    StoreControl(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Child {
    pub group: Group,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub group: Group,
    pub assembly: Vec<u8>,
    pub args: Vec<String>,
    pub mode: Mode,
    pub recording: Option<Recording>,
    /// The asset generation (`STATE/assets/generations/<digest>`) whose tree the launcher
    /// opens and hands the child, so its read-only grants open there before the group directory;
    /// an all-zero digest hands no tree.
    pub generation: [u8; 32],
    /// The Fleet Place and its seat incarnation; `None` for a group with no Fleet seat.
    pub place: Option<(u64, u64)>,
    /// The Bucket the launch's Store opens on.
    pub seat: Option<(Seat, String)>,
    /// The group's memory ceiling, including any workspace widen.
    pub memory: Option<u64>,
    pub core_allowances: Option<crate::operator::CoreAllowances>,
    /// Approved `NetAllowances` propagated into child network settings.
    pub net_allowances: Option<crate::operator::NetAllowances>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassCountKey {
    pub tag: Vec<u8>,
    pub fence: Vec<u8>,
}

/// runner's `RegistryCount`, live/owed/partition counts for one class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegistryCount {
    pub live: u32,
    pub owed: u32,
    pub pools: u32,
}

/// runner's `CountWant`, what a class decision requires before fencing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountWant {
    Children(u32),
    Vacant,
    PoolsAtMost(u32),
}

/// runner's `HostCommand`, relayed to a serving child's private endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostCommand {
    Export(Vec<u8>, bool),
    Import(Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>),
    Cutover(
        Vec<u8>,
        Vec<u8>,
        u64,
        bool,
        Vec<SignedHorizonPolicy>,
        Option<[u8; 32]>,
        [u8; 32],
    ),
    Abort(Vec<u8>, Option<Vec<u8>>),
    StoreAccepted,
    Backup(Vec<u8>),
    /// Stage the registration the host leased on the resident Execution.
    Stage {
        generation: [u8; 32],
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
    /// Keep the serving head up for this deploy attempt (RUNNER-SPEC §14.4 "The deploy hold").
    Hold(Vec<u8>),
    /// Look up a class child by PlaceKey, the attempt number its answer echoes, and the
    /// asking Catalog's 16-byte instance.
    Child(String, u64, Vec<u8>),
    /// Answer to `HostReply::HorizonTimeAsk` with the same ask number (9431 §4.2).
    HorizonTime(u64, HorizonTimeAnswer),
    SettleForFork(u64, u64, [u8; 16], u64),
    CaptureForkDirectory(u64, u64, [u8; 16], u64),
    RegistryCounts(Vec<u8>, Vec<ClassCountKey>, Option<Vec<CountWant>>),
    RegistryCountsRelease(Vec<u8>),
    HubCall(HubCall),
    CallCancel(HubTicket),
    FenceForkCapture(u64, u64, [u8; 16]),
    ForkStatus(String, u64, Vec<u8>, u64, u64),
    PinOwned(HubTicket, OwnerStamp, u64),
    ChildCall(ChildCall),
    FinishOwned(HubTicket, bool),
    HubLink(HubLink),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaceReady {
    pub version: u64,
    pub store_hi: u64,
    pub store_lo: u64,
    pub release: Vec<u8>,
    pub ready_ns: u64,
    pub ingress_sockets: u64,
    pub read: Vec<u8>,
    /// The opened release's encoded Describe.
    pub describe: Vec<u8>,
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
    pub key: Vec<u8>,
    pub seed: Vec<u8>,
    pub digest: Vec<u8>,
    pub template: Option<Vec<u8>>,
    pub handed: Handed,
    pub room: ResolvedRoom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ChildAnswer {
    Live(ChildFill),
    None,
    /// The Hub did not answer the lookup; the host asks again at the next arrival.
    Unavailable,
    Seated(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AwakeWhy {
    Session,
    Worker,
    Run,
    ExportLease,
    TriggerDue,
    Control,
    DeployHold,
}

/// runner's `HostReply`, a serving child's answer or notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostReply {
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
    Published,
    /// The answer to `Hold`: true when held, false when the stop is decided and the End follows.
    Held(bool),
    /// Unasked: the codec of the serving Store's `List[store.Owed]`, sent on each change;
    /// the launcher keeps the last one and replays it after an inventory (RUNNER-SPEC §12.5).
    Owed(Vec<u8>),
    /// The Hub's answer to `Child` for this PlaceKey and attempt number.
    Child(String, u64, ChildAnswer),
    /// Why a Place stayed awake when its idle deadline expired (RUNNER-SPEC §14.4).
    Awake(AwakeWhy),
    /// Ask the host for a fresh Fleet HorizonTime proof for this Place's scope (9431 §4.2).
    HorizonTimeAsk(u64),
    /// Exact Store witness from the holder's completed settle barrier.
    ForkSettled([u8; 16], u64, Result<Vec<u8>, Vec<u8>>),
    RegistryCounts(Vec<u8>, Option<(Vec<RegistryCount>, bool)>),
    CallAnswer(HubTicket, Vec<u8>),
    MailboxDepth(u64, u64),
    ForkCaptured([u8; 16], u64, u64, u64),
    ForkRefused([u8; 16], Vec<u8>),
    ForkFenced([u8; 16], u64, u64),
    OwnedPin(HubTicket, PinResult),
    OwnedClosing(HubTicket),
    OwnedFinished(HubTicket, bool),
}

pub use super::places::InstallRefusal;

/// `store.ClaimClass`, as its codec tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClaimClass {
    Permit,
    Continue,
    Adopt,
}

/// `store.Origin`: how the head's epoch was claimed (STORE-SPEC §12.3 "ORIGIN").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub epoch: u64,
    pub attempt: Vec<u8>,
    pub class: ClaimClass,
    pub(crate) permit_epoch: u64,
    pub(crate) permit_attempt: Vec<u8>,
}

/// The largest encoded edge routing table accepted on the control session (launch.md "The edge feed").
pub(crate) const EDGE_ROUTES_MAX: usize = 262_144;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassAssetReuse {
    pub byte_limit: u64,
    /// Generations the authorizing Catalog retains for this class.
    pub generations: Vec<[u8; 32]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestFile {
    pub path: String,
    pub digest: Vec<u8>,
    pub len: u64,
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
pub struct ForkPointRequest {
    pub source: Child,
    pub target: Group,
    pub attempt: Attempt,
    pub generation: u64,
    pub place: u64,
    pub tenant: String,
    pub image: Vec<u8>,
    pub selection: Vec<u8>,
    /// The pool root the reader's `place` link reads (G-124 v1.3 §5.2); empty reads none.
    pub pool: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Hello,
    Bind(Group, String),
    Close(Group),
    Start(Launch),
    StartClaim(Launch),
    WarmOverlap(Child, Child, u64),
    ExportToEscrow(Child, u64, [u8; 32]),
    ClaimEscrow(Child, u64),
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
    Assemble(Attempt, Option<CodePrefix>),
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
    /// Run the Fleet link helper for this node and incarnation (fleet.md FLT-10).
    StartLink(String, u64, u64, Vec<u8>),
    /// The whole edge routing table from the catalog (launch.md "The edge feed").
    EdgeRoutes(Vec<u8>),
    StartJournal(u64, String, String, String, String),
    JournalDecision(u64, Child, Option<String>),
    SuspendServing(Child),
    RestoreOperation(u64, Vec<u8>),
    EraseSeat(u64, u64, Seat, Vec<u8>),
    StageAssets(
        Group,
        Attempt,
        Vec<String>,
        Vec<ManifestFile>,
        u64,
        Option<ClassAssetReuse>,
    ),
    StageAssetsData(Attempt, Vec<u8>),
    StageAssetsEnd(Attempt),
    StartCapture(Launch, Attempt, Vec<u8>),
    ReadCapture(Attempt, u64, u64),
    DropCapture(Attempt),
    SampleWorkloads(u64, Vec<Child>),
    /// Remove the Place directory of Place P at seat incarnation I.
    DropPlace(u64, u64),
    RunFork(Group, Group, Attempt, u64, Vec<u8>),
    ReapFork(Child, Group, Attempt, u64, u64, u64, bool, bool),
    DevResult(u64, Option<Child>, String),
    ReadHubBindings(Child),
    ReadForkPoint(ForkPointRequest),
    DrainForkReader(Option<Child>, Group, Attempt, u64),
    FoundBucketFork(BucketFounderRequest),
    FoundCutFork(CutFounderRequest),
    StagePackages(Attempt, Vec<PackageRoot>, Vec<[u8; 32]>),
    TailTelemetry(u64, Child, Vec<u8>, u64),
    /// The Catalog's decision on fork transfer T for (attempt, generation): `None` starts
    /// the fork worker on its links; `Some` drops every socket of T and answers empty.
    ForkLinkDecision(u64, Attempt, u64, Option<String>),
    /// Hold a verified publication while its operator decision is pending.
    HoldAdmission(Attempt),
    AssembleDescribe(Attempt, Option<CodePrefix>),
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
    pub fn word(self) -> u64 {
        match self {
            Self::Unregistered => 1,
            Self::Unwakeable => 2,
            Self::Waking => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub generation: [u8; 32],
    pub activation: u64,
    pub assembly: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChildState {
    pub child: Child,
    pub phase: Phase,
    pub selection: Option<Selection>,
    pub answer: Option<HostReply>,
    pub(crate) store_accepted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkloadSample {
    pub child: Child,
    pub rss: Option<(u64, u64)>,
    pub mailbox_depth: Option<(u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Inventory(Vec<ChildState>, Vec<Group>, Vec<(Child, Attempt)>),
    Launched(Child, Phase),
    Refused(Child, Refusal),
    Ended(Child, End),
    /// Old process exit and the socket decision form one supervisor report.
    HandoverEnded(Child, End, u64, HandoverDecision),
    HandoverCleanupFailed(Child, u64, HandoverDecision, CleanupFailure),
    HandoverClaimed(Child, u64, u32),
    HandoverRefused(Child, u64, HandoverRefusal),
    HandoverClaimRetained(Child, u64, HandoverRefusal),
    HandoverClaimLost(Child, u64),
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
    DescribedAssembly(Attempt, Vec<u8>, Vec<u8>, u64, u64, Vec<u8>),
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
    /// A Hub template's recipe and summary, with the compiler's receipt for every lock pin.
    PublishAdmitted(
        Attempt,
        Vec<u8>,
        Summary,
        hirsel_pkg::root_evidence::RootEvidence,
    ),
    PublishAssembled(Attempt, Vec<u8>, u64, u64, Vec<u8>),
    /// The Telemetry Unit exited 64 and will not be restarted.
    TelemetryRefusedSettings,
    OperatorOffer(u64, Vec<u8>, bool),
    RestoreResult(u64, Vec<u8>),
    SeatStoreDeleted(u64, u64, Vec<u8>),
    AssetsNeed(Attempt, Vec<Vec<u8>>, bool),
    /// The staged asset generation's digest: `Launch.generation` names it.
    AssetsStaged(Attempt, Vec<u8>),
    AssetsFailed(Attempt, String),
    CapturePart(Attempt, u64, Vec<u8>, bool),
    CaptureFailed(Attempt, String),
    WorkloadsSampled(u64, Vec<WorkloadSample>),
    /// The ingress's whole set of refused certificate rows (docs/spec/certs.md CERT-5).
    EdgeRowsRefused(Vec<EdgeRefused>),
    /// The sweep `Collect` started ended on an I/O error; the fence is released.
    CollectFailed,
    /// Nothing is left of the Place directory `DropPlace` named.
    PlaceDropped(u64, u64),
    ForkRan(Attempt, u64, Vec<u8>),
    ForkReaped(Option<Child>, Group, Attempt, u64),
    DevRegister(u64, String),
    DevLaunch(u64, Vec<u8>, Vec<String>, Mode),
    DevAccept(u64, Child, PlaceReady),
    DevEdit(u64, Child, HostCommand),
    InstalledHubBindings(Child, Vec<u8>),
    ForkPointRead(Attempt, u64, Vec<u8>),
    /// A founder's answer for (attempt, generation, Place): the job digest, then the
    /// encoded `runner.BucketFoundation`; only the digest when the founder failed.
    BucketForkFounded(Attempt, u64, u64, Vec<u8>),
    /// The child cancelled the numbered call it sent as `PlacesAsked` request `n`.
    PlacesCancelled(Child, u64),
    TelemetryTailed(u64, TailOutcome),
    AssetsAccepted(Attempt),
    PackagesStaged(Attempt),
    /// Fork transfer T's helper ends went to the journal helper for (attempt, generation,
    /// Place); the launcher holds the worker's ends. The closure names the assembly's code
    /// objects, empty for a found.
    ForkLinkOffered(u64, Attempt, u64, u64, Vec<String>),
}

/// A certificate row the ingress did not install: its name, the certificate Place snapshot
/// version whose answer carried it, and the reason the host's status shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EdgeRefused {
    pub name: String,
    pub version: u64,
    pub reason: String,
}

pub fn malformed(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

pub struct Reader<'a> {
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
    pub fn fixed<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("exact width"))
    }
    pub fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn i32(&mut self) -> io::Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub fn bool(&mut self) -> io::Result<bool> {
        match self.take(1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(malformed("session bool")),
        }
    }
    pub fn bytes(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.slice()?.to_vec())
    }
    pub fn string(&mut self) -> io::Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| malformed("session string"))
    }
    pub fn strings(&mut self) -> io::Result<Vec<String>> {
        (0..self.count(4)?).map(|_| self.string()).collect()
    }
    pub fn count(&mut self, least: usize) -> io::Result<usize> {
        // A count can claim no more elements than the bytes left can hold.
        let n = self.u32()? as usize;
        if n.saturating_mul(least) > self.bytes.len() - self.at {
            return Err(malformed("session count"));
        }
        Ok(n)
    }
    pub fn option<T>(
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
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u32(&mut self, x: u32) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    pub fn i32(&mut self, x: i32) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    pub fn u64(&mut self, x: u64) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    pub fn bool(&mut self, x: bool) {
        self.0.push(u8::from(x));
    }
    pub fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).expect("session count fits u32"));
    }
    pub fn bytes(&mut self, x: &[u8]) {
        self.len(x.len());
        self.0.extend_from_slice(x);
    }
    pub fn strings(&mut self, strings: &[String]) {
        self.len(strings.len());
        for text in strings {
            self.bytes(text.as_bytes());
        }
    }
    pub fn option<T>(&mut self, x: &Option<T>, f: impl FnOnce(&mut Self, &T)) {
        match x {
            None => self.u32(0),
            Some(value) => {
                self.u32(1);
                f(self, value);
            }
        }
    }
}

pub trait Wire: Sized {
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

#[path = "session_child_wire.rs"]
mod child_wire;

#[path = "session_calls.rs"]
mod session_calls;
pub use session_calls::{
    CallExecution, CallScope, ChildCall, HubCall, HubLink, HubTicket, OwnerStamp, PinResult,
};

#[path = "session_host.rs"]
mod session_host;
pub(in crate::launcher) use session_host::valid_hub_reply;
pub use session_host::{
    DeskAsker, DeskBoundary, DeskNote, DeskTarget, HorizonTime, HorizonTimeAnswer,
    SignedHorizonTime,
};

#[path = "admission.rs"]
mod admission;
pub use admission::{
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
    50 => StartClaim(launch) { launch.put(w); } => Self::StartClaim(Launch::get(r)?),
    51 => WarmOverlap(old,new,id) { old.put(w);new.put(w);w.u64(*id); } => Self::WarmOverlap(Child::get(r)?,Child::get(r)?,r.u64()?),
    52 => ExportToEscrow(old,id,target) { old.put(w);w.u64(*id);w.0.extend_from_slice(target); } => Self::ExportToEscrow(Child::get(r)?,r.u64()?,r.fixed::<32>()?),
    53 => ClaimEscrow(new,id) { new.put(w);w.u64(*id); } => Self::ClaimEscrow(Child::get(r)?,r.u64()?),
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
        w.option(&approvals.room, |w, room| room.put(w));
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
            room: r.option(crate::operator::ClassRoom::get)?,
        },
        r.u64()?,
    ),
    13 => AdmitData(a, bytes) {
        a.put(w);
        w.bytes(bytes);
    } => Self::AdmitData(Attempt::get(r)?, r.bytes()?),
    14 => AdmitEnd(a) { a.put(w); } => Self::AdmitEnd(Attempt::get(r)?),
    15 => Assemble(a, prefix) {
        a.put(w);
        w.option(prefix, |w, p| p.put(w));
    } => Self::Assemble(Attempt::get(r)?, r.option(CodePrefix::get)?),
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
    29 => StageAssets(g, a, roots, files, deadline_ms, reuse) {
        g.put(w);
        a.put(w);
        w.strings(roots);
        w.len(files.len());
        for f in files {
            f.put(w);
        }
        w.u64(*deadline_ms);
        w.option(reuse, |w, scope| {
            w.u64(scope.byte_limit);
            w.len(scope.generations.len());
            for digest in &scope.generations { w.0.extend_from_slice(digest); }
        });
    } => {
        let g = Group::get(r)?;
        let a = Attempt::get(r)?;
        let roots = r.strings()?;
        let n = r.count(16)?;
        let files = (0..n).map(|_| ManifestFile::get(r)).collect::<io::Result<_>>()?;
        let deadline = r.u64()?;
        let reuse = r.option(|r| {
            let byte_limit = r.u64()?;
            let n = r.count(32)?;
            let generations = (0..n).map(|_| r.fixed()).collect::<io::Result<_>>()?;
            Ok(ClassAssetReuse { byte_limit, generations })
        })?;
        Self::StageAssets(g, a, roots, files, deadline, reuse)
    },
    30 => StageAssetsData(a, bytes) {
        a.put(w);
        w.bytes(bytes);
    } => Self::StageAssetsData(Attempt::get(r)?, r.bytes()?),
    31 => StageAssetsEnd(a) { a.put(w); } => Self::StageAssetsEnd(Attempt::get(r)?),
    32 => StartCapture(l, a, ordinary) { l.put(w); a.put(w); w.bytes(ordinary); }
        => Self::StartCapture(Launch::get(r)?, Attempt::get(r)?, r.bytes()?),
    33 => ReadCapture(a, offset, room) { a.put(w); w.u64(*offset); w.u64(*room); } => Self::ReadCapture(Attempt::get(r)?, r.u64()?, r.u64()?),
    35 => SampleWorkloads(conn, children) {
        w.u64(*conn);
        w.len(children.len());
        for child in children { child.put(w); }
    } => {
        let conn = r.u64()?;
        let n = r.count(16)?;
        Self::SampleWorkloads(conn, (0..n).map(|_| Child::get(r)).collect::<io::Result<_>>()?)
    },
    34 => DropCapture(a) { a.put(w); } => Self::DropCapture(Attempt::get(r)?),
    39 => ReapFork(s, t, a, g, hi, lo, fenced, discard) { s.put(w); t.put(w); a.put(w); w.u64(*g); w.u64(*hi); w.u64(*lo); w.bool(*fenced); w.bool(*discard); }
        => Self::ReapFork(Child::get(r)?, Group::get(r)?, Attempt::get(r)?, r.u64()?, r.u64()?, r.u64()?, r.bool()?, r.bool()?),
    37 => RunFork(s, d, a, g, j) { s.put(w); d.put(w); a.put(w); w.u64(*g); w.bytes(j); }
        => Self::RunFork(Group::get(r)?, Group::get(r)?, Attempt::get(r)?, r.u64()?, r.bytes()?),
    36 => DropPlace(place, incarnation) { w.u64(*place); w.u64(*incarnation); }
        => Self::DropPlace(r.u64()?, r.u64()?),
    38 => DevResult(sequence, child, error) {
        w.u64(*sequence);
        w.option(child, |w, child| child.put(w));
        w.bytes(error.as_bytes());
    } => Self::DevResult(r.u64()?, r.option(Child::get)?, r.string()?),
    42 => DrainForkReader(s, t, a, g) { w.option(s, |w, v| v.put(w)); t.put(w); a.put(w); w.u64(*g); }
        => Self::DrainForkReader(r.option(Child::get)?, Group::get(r)?, Attempt::get(r)?, r.u64()?),
    41 => ReadForkPoint(job) { job.put(w); } => Self::ReadForkPoint(ForkPointRequest::get(r)?),
    49 => StagePackages(a, manifest, held) {
        a.put(w);
        w.len(manifest.len());
        for entry in manifest {
            w.0.extend_from_slice(&entry.root);
            w.u64(entry.len);
        }
        w.len(held.len());
        for root in held {
            w.0.extend_from_slice(root);
        }
    } => {
        let a = Attempt::get(r)?;
        let count = r.count(40)?;
        let manifest = (0..count).map(|_| Ok(PackageRoot {
            root: r.fixed::<32>()?,
            len: r.u64()?,
        })).collect::<io::Result<_>>()?;
        let count = r.count(32)?;
        let held = (0..count).map(|_| r.fixed::<32>()).collect::<io::Result<_>>()?;
        Self::StagePackages(a, manifest, held)
    },
    46 => FoundCutFork(job) { job.put(w); } => Self::FoundCutFork(CutFounderRequest::get(r)?),
    43 => FoundBucketFork(job) { job.put(w); } => Self::FoundBucketFork(BucketFounderRequest::get(r)?),
    44 => TailTelemetry(conn, child, cursor, max_bytes) { w.u64(*conn); child.put(w); w.bytes(cursor); w.u64(*max_bytes); }
        => Self::TailTelemetry(r.u64()?, Child::get(r)?, r.bytes()?, r.u64()?),
    40 => ReadHubBindings(child) { child.put(w); } => Self::ReadHubBindings(Child::get(r)?),
    45 => ForkLinkDecision(transfer, a, g, reason) {
        w.u64(*transfer);
        a.put(w);
        w.u64(*g);
        w.option(reason, |w, why| w.bytes(why.as_bytes()));
    } => Self::ForkLinkDecision(r.u64()?, Attempt::get(r)?, r.u64()?, r.option(Reader::string)?),
    47 => HoldAdmission(a) { a.put(w); } => Self::HoldAdmission(Attempt::get(r)?),
    48 => AssembleDescribe(a, prefix) { a.put(w); w.option(prefix, |w, prefix| prefix.put(w)); }
        => Self::AssembleDescribe(Attempt::get(r)?, r.option(CodePrefix::get)?),
);

#[path = "session_event_wire.rs"]
mod event_wire;
pub use event_wire::{
    BucketFounderRequest, CleanupFailure, CutFounderRequest, HandoverDecision, HandoverRefusal,
    TailOutcome,
};

#[path = "session_room.rs"]
mod room;
pub use room::{OwnerBirth, OwnerSpace, Partition, PoolId, ResolvedRoom};

#[path = "session_mode.rs"]
mod mode;
#[cfg(test)]
use mode::MoveEnvelopeTooLarge;
#[cfg(test)]
pub(super) use mode::StoreControl;
pub use mode::{
    ClassBound, CodePrefix, End, HorizonPolicy, InstallKind, Mode, Phase, Recording, Refusal, Seat,
    Serve, ServingRoom, SignedHorizonPolicy, Status,
};

#[path = "frame.rs"]
mod frame;
pub use frame::{MAX_FRAME, write_frame};

#[cfg(test)]
#[path = "session_laws.rs"]
pub(super) mod tests;
