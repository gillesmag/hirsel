//! Typed arguments shared by commands with the same interpreter.

use hirsel_core_ids::replay_output::Limits;
use std::path::PathBuf;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReplayExport {
    pub directory: PathBuf,
    pub limits: Limits,
}

impl ReplayExport {
    pub fn take(options: &mut Vec<CompilerOption>) -> Result<Option<Self>, String> {
        use CompilerOption::*;
        let mut directory = None;
        let mut bytes = None;
        let mut files = None;
        for option in options.extract_if(.., |option| {
            matches!(
                option,
                ReplayOutputs(_) | ReplayOutputsMaxBytes(_) | ReplayOutputsMaxFiles(_)
            )
        }) {
            match option {
                ReplayOutputs(value) => directory = Some(PathBuf::from(value)),
                ReplayOutputsMaxBytes(value) => bytes = Some(value),
                ReplayOutputsMaxFiles(value) => files = Some(value),
                _ => unreachable!("only export options were extracted"),
            }
        }
        let limit = |flag, text: Option<String>, default| {
            text.map_or(Ok(default), |text| {
                text.parse::<u64>()
                    .map_err(|_| format!("{flag} requires a nonnegative integer that fits in u64"))
            })
        };
        let Some(directory) = directory else {
            if bytes.is_some() || files.is_some() {
                return Err(
                    "--outputs-max-bytes and --outputs-max-files require --outputs DIR".into(),
                );
            }
            return Ok(None);
        };
        let defaults = Limits::default();
        let limits = Limits {
            bytes: limit("--outputs-max-bytes", bytes, defaults.bytes)?,
            files: limit("--outputs-max-files", files, defaults.files)?,
        };
        Ok(Some(Self { directory, limits }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VersionOption {
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpgradeOption {
    UpgradeCheck,
    UpgradeDryRun,
    UpgradeVersion(String),
    UpgradeChannel(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolchainOption {
    PinUpdate,
    ExpectCommit(String),
    GcDryRun,
    SetupVersion(String),
    SetupCheckoutRoot(String),
    SetupTargets(String),
    SetupRecord(String),
    SetupChecksum(String),
    SetupVerify(String),
    SetupArchive(String),
    SetupExportArchive(String),
    SetupCatalog(String),
    Offline,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelpOption {
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpGetOption {
    Wait(Option<std::time::Duration>),
    Context(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryKeygenOption {
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishOption {
    RegistryDryRun,
    RegistryYes,
    Json,
    PublishWorkspace,
    SignerKey(String),
    SignerAgentKey(String),
    PublishSourceCommit(String),
    PackageStore(String),
    Libraries(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryAdminOption {
    RegistryExpect(String),
    RegistryRetireUnexpected,
    Json,
    RegistryOwner(String),
    RegistryPublisher(String),
    RegistryCi(String),
    RegistryWait(String),
    RegistrySelfCertified,
    RegistryGenerateOwner,
    RegistryGenerateRecovery,
    RegistryResume(String),
    RegistryAgent(String),
    RegistryRole(String),
    RegistryLabels(String),
    RegistryAdvise,
    RegistryForge(String),
    RegistryEnvironment(String),
    RegistryCodeFile(String),
    RegistryRevoke(String),
    RegistryYes,
    RegistryDryRun,
    SignerKey(String),
    SignerAgentKey(String),
    RegistryReason(String),
    RegistryMessage(String),
    RegistryOsv(String),
    RegistryWithdraw(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddOption {
    Setting(String),
    PackagePlan,
    AddRoot(String),
    AddAs(String),
    AddAllow(String),
    AddWorkspace,
    Frozen,
    Json,
    Locked,
    Offline,
    PackageStore(String),
    Libraries(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateOption {
    Setting(String),
    PackagePlan,
    Frozen,
    Json,
    Locked,
    Offline,
    PackageStore(String),
    Libraries(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoveOption {
    Setting(String),
    PackagePlan,
    Json,
    Offline,
    PackageStore(String),
    Libraries(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetsOption {
    AssetFrom(String),
    Output(String),
    PackageStore(String),
    Libraries(String),
    Frozen,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VendorOption {
    Output(String),
    VendorArchive(String),
    PackageStore(String),
    Libraries(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditOption {
    Setting(String),
    AuditSince(String),
    AuditRelease,
    Frozen,
    Locked,
    Offline,
    Json,
    PackageStore(String),
    Libraries(String),
}

#[derive(Clone, Debug)]
pub enum CacheOption {
    MaxBytes(String),
    GcMaxBytes(String),
    GcCapacity(String),
    GcTestReports,
    OlderThan(String),
    WorkingDirectory(String),
    Target(String),
    Release,
    OptGoal(String),
    Backend(String),
    Setting(String),
    VerdictDomain(String),
    VerdictKey(String),
    VerdictConfig(String),
    VerdictOutcome(String),
    VerdictWallMs(String),
    VerdictStdout(String),
    VerdictStderr(String),
    VerdictTier(String),
    SignedOnly,
    TestCache(String),
    Offline,
    NoCacheWrite,
    Json,
}

#[derive(Clone, Debug)]
pub enum PrepareClosureOption {
    Output(String),
    MaxBytes(String),
    ClosureMaxPackages(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachOption {
    Setting(String),
    ProfDebug(String),
    ProfDuration(String),
    ProfKernel,
    ProfOut(String),
    ProfPmu(String),
    ProfSourceRoot(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileQueryOption {
    Json,
    ProfBy(String),
    ProfDepth(String),
    ProfEvent(String),
    ProfFilter(String),
    ProfGroup(String),
    ProfMinDeltaPct(String),
    ProfRows(String),
    ProfTimeout(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileExportOption {
    ProfFormat(String),
    ProfOut(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoverageOption {
    CoverageMap(String),
    CoverageTest(String),
    Json,
    MergeBase(String),
    MergeTargets(String),
    Output(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeanOption {
    CoreIr,
    Inputs(String),
    Output(String),
    Store(String),
    Target(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FleetOption {
    FleetState(String),
    FleetListen(String),
    FleetFounder,
    FleetExpiry(String),
    FleetFailureDomain(String),
    FleetPlace(String),
    FleetNodes(String),
    FleetStoreShareBytes(String),
    FleetHandlerBytes(String),
    FleetMaxConnections(String),
    FleetPort(String),
    FleetNoFsync,
    Wait(Option<std::time::Duration>),
    /// `--wait=erased`: wait for `Removed` past a retention window.
    WaitErased,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginOption {
    Invitation(String),
    LocalOperator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperatorKeysOption {
    Context(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuotaOption {
    Context(String),
    Json,
    QuotaGroups(String),
    QuotaLive(String),
    QuotaTemplateBytes(String),
    ForkCaptureBytes(String),
    ForkResealBytes(String),
    ForkWorkers(String),
    ForkJobCaptureBytes(String),
    ForkJobResealBytes(String),
    QuotaDeployCalls(String),
    QuotaWindowMs(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostPairOption {
    Context(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpOption {
    HostState(String),
    UpUnits(String),
    UpPorts(String),
    UpFleetListen(String),
    Invitation(String),
    Join(String),
    HostRole(String),
    RunnerProfile(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostOption {
    HostState(String),
    UpPorts(String),
    Joined,
    ExternalController,
    Setting(String),
    SettingsFile(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostReadyOption {
    HostState(String),
    FleetOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LauncherOption {
    Joined,
    ExternalController,
    UpPorts(String),
    Setting(String),
    SettingsFile(String),
    Control(String),
    HostState(String),
    OperatorListen(String),
    PlatformHost(String),
    WakePhases,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StackBindOption {
    MemberRecipe(String),
    Output(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeployOption {
    Recipe(String),
    SourceDir(String),
    CodeStore(String),
    Setting(String),
    Plan,
    PlanOut(String),
    DeployApprove(String),
    Offline,
    Wait(Option<std::time::Duration>),
    Revision(String),
    RequestId(String),
    Context(String),
    GroupName(String),
    Json,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ObserveOption {
    Context(String),
    GroupName(String),
    After(String),
    Ready,
    Follow,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdoptOption {
    Setting(String),
    AdoptSpec(String),
    AdoptAssembly(String),
    AdoptCodeSource(String),
    Context(String),
    RequestId(String),
    Plan,
    Wait(Option<std::time::Duration>),
    Json,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetireOption {
    GroupName(String),
    DeleteStore,
    Context(String),
    RequestId(String),
    Plan,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectOption {
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecideOption {
    Approve(String),
    DecisionFile(String),
    Wait(Option<std::time::Duration>),
    Context(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallOption {
    CallList,
    Setting(String),
    CallStream(String),
    CallEach(String),
    Url(String),
    CredentialEnv(String),
    Follow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpOption {
    Url(String),
    CredentialEnv(String),
    DriveAllow(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevOption {
    DevPort(String),
    DevMember(String),
    SettingsFile(String),
    Setting(String),
    Json,
    Backend(String),
    Dir(String),
    DevRecord,
    NoReload,
    Fresh,
    Grant(String),
    Libraries(String),
    Link,
    PlatformHost(String),
    Runtime(String),
    SourceCore,
    SourceStd,
    Store(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum DevControlOption {
    Follow,
    DevWatch,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevTokenOption {
    TokenSubject(String),
    TokenLifetime(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreOption {
    RestoreFrom(String),
    RestoreTarget(String),
    RestoreTo(String),
    StoreCustody(String),
    StorePointer(String),
    CustodyDeployment(String),
    CustodyTenant(String),
    CustodyEpoch(String),
    CustodyRecipient(String),
    Plan,
    Json,
    GroupName(String),
    HostState(String),
    Context(String),
    StoreRelease(String),
    RepairFrom(String),
    StoreSnapshot(String),
    Output(String),
    DeskAt(String),
    DeskKey(String),
    DeskLo(String),
    DeskHi(String),
    DeskLimit(String),
    DeskSchema,
    DeskMemory(String),
    DeskValues,
    DeskFrom(String),
    DeskTo(String),
    DeskLast,
    DeskKind(String),
    DeskExplain,
    DeskFormat(String),
    DeskOut(String),
    DeskSince(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServeOption {
    SettingsFile(String),
    Setting(String),
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComputeParityOption {
    ComputeExport(String),
    ComputeInput(String),
    ComputeInputs(String),
    ComputeState(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SdkOption {
    BrowserOnly,
    Setting(String),
    Backend(String),
    Cc(String),
    ComputeState(String),
    CoreProduct(String),
    DebugLines(String),
    Emit(String),
    Entry(String),
    Frozen,
    Inputs(String),
    Libraries(String),
    Locked,
    Offline,
    Output(String),
    Package(String),
    PackageStore(String),
    Release,
    OptGoal(String),
    Runtime(String),
    SourceCore,
    SourceStd,
    Store(String),
    Target(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TapeOption {
    HostState(String),
    TapeOut(String),
    TapeDropUnit(String),
    TapeKeepLastEpochs(String),
    IncludeCredentials,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TapeCaptureOption {
    CaptureFor(String),
    Context(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewOption {
    Lib,
    Place,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FmtOption {
    FmtCheck,
    FmtStdin,
    FmtData,
    Signatures,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplainOption {
    Json,
    ListRules,
    ExplainShape(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchOption {
    DiscoveryLocal,
    DiscoveryRegistry,
    DiscoverySymbol,
    DiscoveryCode,
    DiscoveryPure,
    DiscoveryKind(String),
    DiscoveryAllow(String),
    DiscoveryScope(String),
    DiscoveryLimit(String),
    DiscoveryOrigin(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InfoOption {
    Interface,
    InfoModule(String),
    InfoAuthority,
    InfoDeps,
    InfoSource(String),
    DiscoveryOrigin(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocsOption {
    DocsLimit(String),
    DocsSection(String),
    PackageStore(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompilerOption {
    SettingsFile(String),
    Setting(String),
    ShowSettings,
    Watch,
    Backend(String),
    Cc(String),
    CheckAgainst(String),
    CodeStore(String),
    CoreProduct(String),
    Coverage,
    CoverageBase(String),
    CoverageOut(String),
    CoverageRuns,
    CoverageTargets(String),
    DebugLines(String),
    NoDebugBundle,
    DebugOut(String),
    Dependents(String),
    Diagnose,
    Dir(String),
    Emulator(String),
    EmbedRuntime(String),
    ExecHelper(String),
    Emit(String),
    Entry(String),
    ComputeState(String),
    ExpectVerdict(String),
    Filter(String),
    FixMaybe,
    FixPlaceholder,
    FleetHosts(String),
    FleetPartitions(String),
    FleetPlacement,
    FleetPlaces(String),
    FleetRounds(String),
    FleetScript(String),
    ForeignAbi(String),
    ForeignHeader(String),
    Frozen,
    Grant(String),
    HostState(String),
    Image(String),
    Inputs(String),
    InspectCore,
    InspectFilter(String),
    InspectLibrary,
    InspectModule(String),
    InspectStd,
    Install(String),
    Interface,
    Json,
    Laws,
    TestDoc,
    Libraries(String),
    LinkKit(String),
    ConsumerCompiler(String),
    ConsumerLlvm(String),
    LinkOnly,
    Locked,
    Offline,
    LogicalChargeReport(String),
    Metrics(String),
    Name(String),
    ObservedRecordingRuntime(String),
    ObservedRuntime(String),
    Output(String),
    PackageStore(String),
    ProfKernel,
    ProfMem(hirsel_core_ids::prof_settings::MemMode),
    ProfOut(String),
    ProfPmu(String),
    ProfRecordingRuntime(String),
    ProfRuntime(String),
    ProfTasks,
    ProfileFront,
    PropertyCorpus(String),
    Recipe(String),
    Record(String),
    RecordingRuntime(String),
    Release,
    OptGoal(String),
    ReleaseManifest(String),
    Replay,
    Candidate(String),
    ReplayOutputs(String),
    ReplayOutputsMaxBytes(String),
    ReplayOutputsMaxFiles(String),
    ReplayTelemetry,
    ReplayUnit(String),
    ReplayAt(String),
    ReplayEntry(String),
    ReplayRelease(String),
    ReplayCandidate(String),
    Rerun,
    TestFailed,
    TestRemote(String),
    TestFixture(String),
    FailFast,
    FailEach(String),
    ListTests,
    Workspace,
    Runtime(String),
    SeedBase(String),
    Sim,
    SimSeed(String),
    SimSeeds(String),
    SimSkew(String),
    SimStrategy(String),
    SimMinimize,
    NoSimMinimize,
    SimReplay(String),
    AllowBuildDrift,
    AllowHostGrants,
    SourceCore,
    SourceStd,
    TestDebug,
    DebugReportBytes(String),
    Store(String),
    Sysroot(String),
    Tape(String),
    Target(String),
    ExplainTests,
    TestSince(String),
    TestBackend(String),
    TestCache(String),
    NoCacheWrite,
    TestOutputs(String),
    RebindDir(String),
    TestExact(String),
    TestJobs(String),
    TestTimeout(String),
    Transitive,
    Unused,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigExportOption {
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataCheckOption {
    DataSchema(String),
    DataPackage(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretOption {
    HostState(String),
    Context(String),
    SecretManifest(String),
    SettingsFile(String),
    Json,
    RecoveryRecipient(String),
    Recipient(String),
    SecretGeneration(String),
    Encrypted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrontOption {
    FrontAddress(String),
    FrontTtl(String),
    FrontProxied,
    FrontProvider(String),
    FrontManifest(String),
    SettingsFile(String),
    HostState(String),
    Context(String),
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EvalOption {
    EvalDev,
    InPackage(String),
    EvalStore(String),
    DeskAt(String),
    StepLimit(String),
    ByteLimit(String),
    RowLimit(String),
    ReadLimit(String),
    EvalTrace,
    EvalWhatIf,
    Libraries(String),
    Json,
}
