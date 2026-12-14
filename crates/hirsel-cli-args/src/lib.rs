// Shadow std's print macros so request output routes through `hirsel_guard::output`.
macro_rules! println {
    () => {
        ::hirsel_guard::output::write(false, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(false, format_args!("{}\n", format_args!($($arg)*)))
    };
}
macro_rules! eprintln {
    () => {
        ::hirsel_guard::output::write(true, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

mod requests;
pub use requests::*;
pub mod exits;
pub mod render;
pub use exits::{Exit, ExitClass, Exits};
mod types;
use types::{
    Argument, CommandSchema, Flag, Kind, Multiplicity, NoOption, Positionals, Schema, Switch, Value,
};
pub use types::{CommandLine, CommandSpec, Invocation, Request};

macro_rules! flags {
    ($($name:ident [$($spelling:literal),+] $($value:literal)? => $description:literal;)*) => {
        $(flags!(@flag $name [$($spelling),+] $($value)? => $description);)*
    };
    (@flag $name:ident [$($spelling:literal),+] => $description:literal) => {
        #[allow(non_upper_case_globals)]
        pub(super) const $name: Switch = Switch(Flag {
            names: &[$($spelling),+], description: $description,
        });
    };
    (@flag $name:ident [$($spelling:literal),+] $value:literal => $description:literal) => {
        #[allow(non_upper_case_globals)]
        pub(super) const $name: Value = Value(Flag {
            names: &[$($spelling),+], description: $description,
        }, $value);
    };
}
mod flags;

macro_rules! argument {
    ($ty:ident, HELP, $multiplicity:expr) => {
        Argument {
            flag: HELP,
            kind: Kind::Help,
            multiplicity: $multiplicity,
        }
    };
    ($ty:ident, REFUSE_MEM, $multiplicity:expr) => {
        Argument {
            flag: flags::ProfMem.0,
            kind: Kind::Refuse(
                "attach cannot see earlier allocations; use 'hirsel prof run --mem'",
            ),
            multiplicity: $multiplicity,
        }
    };
    ($ty:ident, REFUSE_SEED, $multiplicity:expr) => {
        Argument {
            flag: flags::SimSeed.0,
            kind: Kind::Refuse(
                "fleet sim draws from a Script; for seed N use --script 'Script(N, [])'",
            ),
            multiplicity: $multiplicity,
        }
    };
    ($ty:ident, Wait, $multiplicity:expr) => {
        Argument {
            flag: flags::Wait.0,
            kind: Kind::OptionalWait($ty::Wait, None),
            multiplicity: $multiplicity,
        }
    };
    ($ty:ident, WaitErased, $multiplicity:expr) => {
        Argument {
            flag: flags::Wait.0,
            kind: Kind::OptionalWait($ty::Wait, Some(|| $ty::WaitErased)),
            multiplicity: $multiplicity,
        }
    };
    ($ty:ident, ProfMem, $multiplicity:expr) => {
        Argument {
            flag: flags::ProfMem.0,
            kind: Kind::OptionalMem(flags::ProfMem.1, $ty::ProfMem),
            multiplicity: $multiplicity,
        }
    };
    ($ty:ident, $flag:ident, $multiplicity:expr) => {
        flags::$flag.bind($ty::$flag, $multiplicity)
    };
}

const HELP: Flag = Flag {
    names: &["--help", "-h"],
    description: "Show this help.",
};

macro_rules! multiplicity {
    ($flag:ident, $rule:ident) => {
        Multiplicity::$rule
    };
    (HELP) => {
        Multiplicity::Repeatable
    };
    ($flag:ident) => {
        Multiplicity::LastWins
    };
}

macro_rules! commands {
    ($($(#[$group:ident])? $name:literal, $usage:literal, $description:literal;
        $([$contract:ident])? $request:ident($ty:ident), $positionals:ident: $($option:ident $(as $rule:ident)?),*;
        $(exits $base:ident [$($exit:ident),*] $($forwards:ident)?;)?)*) => {
        pub static COMMANDS: &[CommandSpec] = &[$(CommandSpec {
            name: $name,
            usage: $usage,
            description: $description,
            first_day: commands!(@first_day $($group)?),
            contract: commands!(@contract $($contract)?),
            exits: commands!(@exits $($base [$($exit),*] $($forwards)?)?),
            schema: &Schema::<$ty> {
                positionals: Positionals::$positionals,
                options: &[$(argument!($ty, $option, multiplicity!($option $(, $rule)?))),*],
                wrap: Invocation::$request,
            },
        }),*];
    };
    (@first_day first_day) => { true };
    (@first_day) => { false };
    (@contract $name:ident) => { Some(types::ReadContract::$name) };
    (@contract) => { None };
    (@exits) => { commands!(@exits Finite []) };
    (@exits $base:ident [$($exit:ident),*]) => {
        Exits { base: exits::Base::$base, more: &[$(Exit::$exit),*], forwards: false }
    };
    (@exits $base:ident [$($exit:ident),*] forwards) => {
        Exits { base: exits::Base::$base, more: &[$(Exit::$exit),*], forwards: true }
    };
}

commands! {
    #[first_day]
    "new", "new <directory | scoped-package-name> [--lib | --place]", "Create a runnable application, library, or Runner Place.";
        New(NewOption), One: HELP, Lib, Place;
    #[first_day]
    "check", "check [package-dir | --workspace [DIR]] [options]", "Check a package, workspace, or explicit input manifest.";
        [Check] Compiler(CompilerOption), One: Setting as Repeatable, ShowSettings, Watch as Once,
            PackageStore, Locked, Offline, Frozen, HELP, Workspace, Json, SourceCore, SourceStd, CoreProduct, Entry, Libraries,
            Store, Inputs, Metrics, ProfileFront, Image, CheckAgainst as Once;
        exits Finite [NotAPlace, Interrupted] forwards;
    #[first_day]
    "test", "test [package-dir | --workspace [DIR]] [options]", "Run each discovered @test in an independent process. When hirsel.hcfg declares tests, set limit, dirs and grants there.";
        [Test] Compiler(CompilerOption), One: Setting as Repeatable, ShowSettings, Watch as Once,
            PackageStore, Locked, Offline, Frozen, Replay, Tape, ExpectVerdict, Laws, TestDoc, TestDebug, DebugReportBytes as Once, HELP,
            Workspace, Json, SourceCore, SourceStd, CoreProduct, Dir as Repeatable, RebindDir as Repeatable, Grant as Repeatable, Filter, TestExact as Repeatable, Entry as Repeatable, TestJobs,
            LinkOnly, TestTimeout, Rerun, TestFailed, TestRemote as Once, TestFixture as Repeatable, FailFast, FailEach, ListTests, TestCache, NoCacheWrite, TestOutputs, ExplainTests, TestSince, PropertyCorpus, Sim, SimSeeds, SimSeed, SimSkew as Once, SimStrategy as Once, SimMinimize as Once, NoSimMinimize as Once, SimReplay as Once, AllowBuildDrift as Once, AllowHostGrants as Once, Release, OptGoal as Once,
            DebugLines, TestBackend, Runtime, LogicalChargeReport, Cc, Target, Emulator, Sysroot, Output,
            Libraries, Store, Inputs, Metrics, Image, Coverage, CoverageOut, CoverageBase, CoverageTargets,
            CoverageRuns, SeedBase, Emit;
        exits Finite [Interrupted];
    #[first_day]
    "run", "run [package-dir] [options] [-- arguments...]", "Build and run a native executable.";
        [Execute] Compiler(CompilerOption), Tail: Setting as Repeatable, SettingsFile as Once, ShowSettings,
            PackageStore, Locked, Offline, Frozen, Record, HELP, Json, SourceCore, SourceStd, CoreProduct,
            Dir as Repeatable, RebindDir as Repeatable, Grant as Repeatable, Release, OptGoal as Once, DebugLines, Backend, Runtime, LogicalChargeReport, Cc, Target, Emulator,
            Sysroot, Output, Entry, Libraries, Store, Inputs, Metrics, ProfileFront, Image, Emit;
        exits Finite [] forwards;
    #[first_day]
    "add", "add SOURCE... [--as ALIAS] [--allow KIND,...] [--root sha256:HEX] [--workspace] [--plan] [--offline] [--package-store DIR] [--libraries ROOT] [--json]", "Bind verified libraries in the current package.";
        [PackageEdit] Add(AddOption), Many: Setting as Repeatable, AddAs, AddAllow, AddRoot, AddWorkspace, PackagePlan, PackageStore, Libraries, Locked, Offline, Frozen, HELP, Json;
        exits Finite [NeedsFlag];
    #[first_day]
    "dev", "dev [DIR] [--member NAME] [--port PORT] [--link] [--no-reload] [--json] [options] [-- arguments...]", "Serve local Places, rebuild on edits and restore open subscriptions.";
        [DevStream] Dev(DevOption), Tail: DevMember as Repeatable, DevPort as Once, Setting as Repeatable, SettingsFile as Once,
            HELP, SourceCore, SourceStd, Dir as Repeatable, Grant as Repeatable, Backend, Runtime, Libraries, Fresh,
            Store, Link, DevRecord, NoReload, PlatformHost, Json;
        exits Finite [Interrupted] forwards;
    #[first_day]
    "deploy", "deploy [DIR|FILE] [--source ROOT | --recipe R] [--plan [--offline]] [--plan-out FILE] [--approve held|all|@FILE] [--wait[=DURATION]] [--request-id D]", "Submit a release to a pinned group, or propose its creation.";
        [Deploy] Deploy(DeployOption), One: HELP, Recipe as Once, SourceDir as Once, CodeStore as Once, Setting as Repeatable, Plan as Once, PlanOut as Once, DeployApprove as Once, Offline as Once, Wait as Once, RequestId as Once, Context as Once, GroupName as Once, Json as Once;
        exits Finite [NeedsFlag];
    #[first_day]
    "publish", "publish [DIR] [--workspace] [--key PATH | --agent-key FINGERPRINT] [--json] [--dry-run]", "Check, sign and publish a library under an enrolled registry scope.";
        [RegistrySubmit] Publish(PublishOption), One:
            PublishWorkspace, SignerKey as Once, SignerAgentKey as Once, PublishSourceCommit as Once, PackageStore, Libraries, HELP,
            Json as Once, RegistryDryRun as Once, RegistryYes as Once;
        exits Registry [];

    "stack", "stack <bind>", "Prepare a stack manifest.";
        Simple(NoOption), Namespace: HELP;
    "stack bind", "stack bind FILE --recipe MEMBER=HASH... [-o FILE]", "Bind every declared stack recipe and print the formatted manifest.";
        StackBind(StackBindOption), One: HELP, MemberRecipe as Repeatable, Output as Once;
    "version", "version [--json]", "Show the running Hirsel installation.";
        [Version] Version(VersionOption), None: HELP, Json as Once;
    "upgrade", "upgrade [--check | --dry-run] [--version <ver> | --channel <name>] [--json]", "Check or plan a toolchain upgrade.";
        [Upgrade] Upgrade(UpgradeOption), None: HELP, UpgradeCheck as Once, UpgradeDryRun as Once, UpgradeVersion as Once, UpgradeChannel as Once, Json as Once;
    "toolchain", "toolchain COMMAND", "Select and manage a Hirsel compiler.";
        Simple(NoOption), Namespace: HELP;
    "toolchain install", "toolchain install SPEC [--offline]", "Install a verified generation alongside the default.";
        Toolchain(ToolchainOption), One: HELP, Offline as Once;
    "toolchain default", "toolchain default SPEC [--offline]", "Record an exact user default.";
        Toolchain(ToolchainOption), One: HELP, Offline as Once;
    "toolchain pin", "toolchain pin (SPEC | --update) [--offline]", "Write or refresh the owning manifest's toolchain pin.";
        Toolchain(ToolchainOption), One: HELP, PinUpdate as Once, Offline as Once;
    "toolchain show", "toolchain show [--json]", "Inspect the effective selection locally.";
        [ToolchainRead] Toolchain(ToolchainOption), None: HELP, Json as Once;
    "toolchain setup", "toolchain setup resolve|install", "Select and install one exact release for an automation job.";
        Simple(NoOption), Namespace: HELP;
    "toolchain setup resolve", "toolchain setup resolve [--version SELECTOR] [--checkout-root DIR] [--targets LIST] [--catalog DIR] [--offline] [--json]", "Resolve the job's release and retain its signed decision.";
        [ToolchainRead] Toolchain(ToolchainOption), None: HELP, SetupVersion as Once, SetupCheckoutRoot as Once, SetupTargets as Once, SetupCatalog as Once, Offline as Once, Json as Once;
    "toolchain setup install", "toolchain setup install --record SHA256 [--targets LIST] [--checksum SHA256] [--verify MODE] [--archive FILE] [--export-archive FILE] [--offline] [--json]", "Install one retained decision after every requested check.";
        [ToolchainSetup] Toolchain(ToolchainOption), None: HELP, SetupRecord as Once, SetupTargets as Once, SetupChecksum as Once, SetupVerify as Once, SetupArchive as Once, SetupExportArchive as Once, Offline as Once, Json as Once;
    "toolchain list", "toolchain list", "List the installed toolchain generations.";
        Toolchain(ToolchainOption), None: HELP;
    "toolchain override", "toolchain override set|unset", "Manage this directory's private toolchain binding.";
        Simple(NoOption), Namespace: HELP;
    "toolchain override set", "toolchain override set PATH [--expect-commit OID]", "Bind this directory to an absolute local product or executable.";
        Toolchain(ToolchainOption), One: HELP, ExpectCommit as Once;
    "toolchain override unset", "toolchain override unset", "Remove this directory's private binding.";
        Toolchain(ToolchainOption), None: HELP;
    "toolchain keep", "toolchain keep", "Retain the effective generation for physical-path users.";
        Toolchain(ToolchainOption), None: HELP;
    "toolchain unkeep", "toolchain unkeep", "Release the effective generation's explicit retention.";
        Toolchain(ToolchainOption), None: HELP;
    "toolchain gc", "toolchain gc [--dry-run]", "Collect eligible generations or report the plan.";
        Toolchain(ToolchainOption), None: HELP, GcDryRun as Once;
    "toolchain self-update", "toolchain self-update", "Replace an owned launcher with a verified release.";
        Toolchain(ToolchainOption), None: HELP;
    "help", "help [COMMAND PATH] [--json]", "Show commands or help for one command.";
        [Help] Help(HelpOption), Many: HELP, Json;
    "op", "op <get|inspect|decide>", "Inspect an operator request.";
        Simple(NoOption), Namespace: HELP;
    "op get", "op get OP|@PLAN.json [--wait[=DURATION]] [--context NAME|/ABSOLUTE/FILE] [--json]", "Read a pinned host or Store operation.";
        [Operation] OpGet(OpGetOption), Operation: HELP, Context as Once, Wait as Once, Json;
    "op inspect", "op inspect @PLAN.json [--json]", "Review a saved host or Store plan.";
        [Inspect] OpInspect(InspectOption), One: HELP, Json;
    "settings", "settings <describe>", "Inspect the operator settings declarations.";
        Simple(NoOption), Namespace: HELP;
    "settings describe", "settings describe [launch]", "Print the generated reference for operator settings.";
        SettingsDescribe(NoOption), One: HELP;
    "config", "config <export|vector-package>", "Read a typed configuration document.";
        Simple(NoOption), Namespace: HELP;
    "config export", "config export FILE --json", "Export a checked configuration as versioned JSON.";
        [ConfigExport] ConfigExport(ConfigExportOption), One: HELP, Json;
    "config vector-package", "config vector-package PACKAGE.hcfg VECTOR.hcfg ABSOLUTE_FIXTURE_DIR", "Compose a checked package manifest for a vector suite and write it to stdout.";
        ConfigVectorPackage(NoOption), Many: HELP;
    "data", "data <check>", "Check typed data documents.";
        Simple(NoOption), Namespace: HELP;
    "data check", "data check FILE [--schema MODULE.FUNCTION] [--package NAME] [--json]", "Check a data document against its built-in or package-registered schema.";
        [DataCheck] DataCheck(DataCheckOption), One: HELP, DataSchema as Once, DataPackage as Once, Json as Once;
        exits Finite [Refused, NeedsFlag, Transient];
    "fix", "fix [package-dir] [--maybe] [--placeholder] [options]", "Apply the safe fixes of a package's diagnostics and check it again.";
        [Fix] Compiler(CompilerOption), One: Setting as Repeatable,
            PackageStore, Locked, Offline, Frozen, HELP, Json, FixMaybe, FixPlaceholder, Libraries, Store;
    "lsp", "lsp", "Serve editor diagnostics over the Language Server Protocol on stdio.";
        Lsp(NoOption), None: HELP;
    "eval", "eval (EXPR | FILE.hirsel | -) [--dev] [--in-package DIR] [--store SOURCE [--at SELECTOR]] [--what-if] [--step-limit N] [--byte-limit BYTES] [--row-limit N] [--read-limit BYTES] [--trace] [--json]", "Check and run a Hirsel expression or module on the pure evaluator, optionally reading a live dev Store.";
        [Eval] Eval(EvalOption), One: HELP, EvalDev as Once, InPackage as Once, EvalStore as Once, DeskAt as Once, EvalWhatIf as Once, StepLimit as Once, ByteLimit as Once, RowLimit as Once, ReadLimit as Once, EvalTrace as Once, Libraries as Once, Json as Once;
        exits Finite [Refused];
    "lock", "lock [package-dir] [options]", "Resolve a workspace and write or verify its lock.";
        Compiler(CompilerOption), One: PackageStore, Locked, Offline, Frozen, Libraries, HELP;
    "lean", "lean <extract|status|probe>", "Extract checked functions for optional Lean proofs.";
        Simple(NoOption), Namespace: HELP;
    "lean extract", "lean extract MODULE [--coreir] --inputs MANIFEST --store DIRECTORY -o FILE -- FUNCTION...", "Generate Lean definitions or export a checked CoreIR closure.";
        Lean(LeanOption), Tail: HELP, Target as Once, CoreIr as Once, Output as Once, Store as Once, Inputs as Once;
    "lean status", "lean status MODULE --inputs MANIFEST --store DIRECTORY -o FILE -- FUNCTION...", "Report whether a saved extraction is stale.";
        Lean(LeanOption), Tail: HELP, Output as Once, Store as Once, Inputs as Once;
    "lean probe", "lean probe --inputs MANIFEST --store DIRECTORY -- DEFINITION...", "Report instructions the Lean extractor excludes.";
        Lean(LeanOption), Tail: HELP, Store as Once, Inputs as Once;
    "fetch", "fetch [package-dir] [options]", "Fetch the pinned libraries a workspace uses.";
        Compiler(CompilerOption), One: PackageStore, Locked, Offline, Frozen, Libraries, HELP;
    "cache", "cache <stats|gc|clean|info|export|verdict>", "Manage the compilation store and signed depot.";
        Simple(NoOption), Namespace: HELP;
    "cache info", "cache info [--json] [-C DIR] [--target TRIPLE] [--release] [--opt-goal speed|size] [--backend ENGINE] [--set KEY=VALUE]", "Show the remote cache's scope, signer, trusted builders and cache key.";
        [CacheRead] Cache(CacheOption), None: HELP, Json as Once, WorkingDirectory as Once, Target as Repeatable, Release as Once, OptGoal as Once, Backend as Once, Setting as Repeatable;
    "cache stats", "cache stats [--json]", "Show pack counts and bytes by generation, kind and origin.";
        [CacheRead] Cache(CacheOption), None: HELP, Json as Once;
    "cache gc", "cache gc [--max-bytes N | --capacity N | --test-reports [--test-cache DIR]]", "Sweep stale test locks and expire old disputes, rotate pack generations, evict least recently used images, products, slab hosts and guest archives, and report bytes freed.";
        Cache(CacheOption), None: HELP, GcMaxBytes as Once, GcCapacity as Once, GcTestReports as Once, TestCache as Once;
    "cache clean", "cache clean", "Remove the compiler store.";
        Cache(CacheOption), None: HELP;
    "cache export", "cache export DIR [--max-bytes N] [--older-than D]", "Export recently used signed packs to a file depot.";
        Cache(CacheOption), One: HELP, MaxBytes as Once, OlderThan as Once;
    "cache verdict", "cache verdict <get|put>", "Read or publish a content-addressed verification verdict.";
        Simple(NoOption), Namespace: HELP;
    "cache verdict get", "cache verdict get --domain DOMAIN --key HEX [--config HEX] [--tier TIER] [--stdout FILE] [--stderr FILE] [--test-cache DIR] [--offline] [--no-cache-write] [--signed-only] [--json]", "Look up a verified positive verdict by domain, key and current verdict epoch.";
        [CacheRead] Cache(CacheOption), None: HELP, VerdictDomain as Once, VerdictKey as Once, VerdictConfig as Once, VerdictTier as Once, VerdictStdout as Once, VerdictStderr as Once, TestCache as Once, Offline as Once, NoCacheWrite as Once, SignedOnly as Once, Json as Once;
    "cache verdict put", "cache verdict put --domain DOMAIN --key HEX --outcome JSON [--config HEX] [--wall-ms MS] [--stdout FILE] [--stderr FILE] [--tier TIER] [--test-cache DIR] [--offline] [--json]", "Record a strictly positive verification verdict locally and publish it when a signing tester remote is configured.";
        [CacheWrite] Cache(CacheOption), None: HELP, VerdictDomain as Once, VerdictKey as Once, VerdictConfig as Once, VerdictOutcome as Once, VerdictWallMs as Once, VerdictStdout as Once, VerdictStderr as Once, VerdictTier as Once, TestCache as Once, Offline as Once, Json as Once;
    "assets", "assets export", "Export package companion files.";
        Simple(NoOption), Namespace: HELP;
    "assets export", "assets export [DIR] --from ALIAS... --output OUT [--frozen] [--package-store DIR] [--libraries ROOT]", "Write the named dependencies' companion files and assets.json from verified local content.";
        Assets(AssetsOption), One: AssetFrom as Repeatable, Output as Once, Frozen as Once, PackageStore as Once, Libraries as Once, HELP;
    "vendor", "vendor [DIR] (--output STORE | --archive FILE) [--package-store CACHE] [--libraries ROOT]", "Export the locked workspace's published libraries as a repository-local store or one archive.";
        Vendor(VendorOption), One: PackageStore as Once, Output as Once, VendorArchive as Once, Libraries as Once, HELP;
    "vendor info", "vendor info [DIR] --json", "Report the cache key of the locked package closure.";
        [VendorRead] Vendor(VendorOption), One: HELP, Json as Once;
    "vendor import", "vendor import [DIR] --archive FILE --package-store STORE", "Verify a closure archive against the lock and admit it into a new store.";
        Vendor(VendorOption), One: HELP, VendorArchive as Once, PackageStore as Once;
        exits Finite [Rejected, Missing];
    "update", "update [ALIAS|ID[@VERSION]] [--plan] [--offline] [--package-store DIR] [--libraries ROOT] [--json]", "Refresh dependency bindings and select compatible roots.";
        [PackageEdit] Update(UpdateOption), One: Setting as Repeatable, PackagePlan, PackageStore, Locked, Offline, Frozen, Libraries, HELP, Json;
    "remove", "remove ALIAS [--plan] [--offline] [--package-store DIR] [--libraries ROOT] [--json]", "Drop a dependency binding and the lock rows only it reached.";
        [PackageEdit] Remove(RemoveOption), One: Setting as Repeatable, PackagePlan, PackageStore, Offline, Libraries, HELP, Json;
    "audit", "audit [DIR] [--since REV] [--release] [--locked] [--offline] [--frozen] [--package-store DIR] [--libraries ROOT] [--json]", "Report the authority reached by dependencies, or what the workspace's own packages gained since a revision.";
        [Audit] Audit(AuditOption), One: Setting as Repeatable, AuditSince as Once, AuditRelease as Once, PackageStore, Libraries, Locked, Offline, Frozen, HELP, Json;
    "registry", "registry COMMAND", "Administer and inspect registry scopes.";
        Simple(NoOption), Namespace: HELP;
        exits Registry [];
    "registry scope", "registry scope SCOPE [--json]", "Show a registry scope's verified grants, proof and history.";
        [RegistryRead] RegistryAdmin(RegistryAdminOption), One: HELP, Json as Once;
        exits Registry [];
    "registry keygen", "registry keygen PATH [--json]", "Create an ML-DSA-65 private key file and print its public identity.";
        [RegistryKeygen] RegistryKeygen(RegistryKeygenOption), One: HELP, Json as Once;
        exits Registry [];
    "registry retire", "registry retire NAME@VERSION --reason REASON [-m TEXT] [--dry-run] [--json]", "Retire a release.";
        [RegistrySubmit] RegistryAdmin(RegistryAdminOption), One: HELP, Json as Once, RegistryDryRun as Once, RegistryReason as Once, RegistryMessage as Once, SignerKey as Once, SignerAgentKey as Once;
        exits Registry [];
    "registry reinstate", "registry reinstate NAME@VERSION [-m TEXT] [--dry-run] [--json]", "Reinstate a retired release.";
        [RegistrySubmit] RegistryAdmin(RegistryAdminOption), One: HELP, Json as Once, RegistryDryRun as Once, RegistryMessage as Once, SignerKey as Once, SignerAgentKey as Once;
        exits Registry [];
    "registry advise", "registry advise NAME@VERSION (--osv FILE | --withdraw OSV-ID) [--dry-run] [--json]", "Publish or withdraw a release advisory.";
        [RegistrySubmit] RegistryAdmin(RegistryAdminOption), One: HELP, Json as Once, RegistryDryRun as Once, RegistryOsv as Once, RegistryWithdraw as Once, SignerKey as Once, SignerAgentKey as Once;
        exits Registry [];
    "registry takedown", "registry takedown NAME@VERSION --reason TEXT [-m TEXT] [--dry-run] [--json]", "Remove a release with its legal key.";
        [RegistrySubmit] RegistryAdmin(RegistryAdminOption), One: HELP, Json as Once, RegistryDryRun as Once, RegistryReason as Once, RegistryMessage as Once, SignerKey as Once;
        exits Registry [];
    "registry ci", "registry ci <init>", "Manage registry publishing workflows.";
        Simple(NoOption), Namespace: HELP;
        exits Registry [];
    "registry enroll", "registry enroll (SCOPE | --self-certified) (--owner KEY | --generate-owner)... [--publisher KEY]... [--ci WORKFLOW [--environment ENV]] [--generate-recovery] [--key PATH | --agent-key FINGERPRINT] [--wait DURATION] [--dry-run] [--yes] [--json]\n       registry enroll --resume SCOPE [--key PATH | --agent-key FINGERPRINT] [--wait DURATION] [--dry-run] [--yes] [--json]", "Enroll a scope with explicit initial grants, or resume a prepared enrollment.";
        [RegistrySubmit] RegistryAdmin(RegistryAdminOption), One: HELP, RegistryCi as Once, RegistryPublisher as Repeatable, RegistryOwner as Repeatable, RegistryGenerateOwner as Once, RegistryGenerateRecovery as Once, RegistryResume as Once, RegistryWait as Once, RegistrySelfCertified as Once, RegistryEnvironment as Once, Json as Once, RegistryDryRun as Once, RegistryYes as Once, SignerKey as Once, SignerAgentKey as Once;
        exits Registry [];
    "registry grant", "registry grant SCOPE (KEY | --agent FINGERPRINT | --ci WORKFLOW) --role ROLE [--labels A,B] [--advise] [--dry-run] [--yes] [--json]", "Add or replace a subject grant.";
        [RegistrySubmit] RegistryAdmin(RegistryAdminOption), OneOrPair: HELP, RegistryAgent as Once, RegistryCi as Once, RegistryRole as Once, RegistryLabels as Once, RegistryAdvise as Once, RegistryEnvironment as Once, Json as Once, RegistryDryRun as Once, RegistryYes as Once, SignerKey as Once, SignerAgentKey as Once;
        exits Registry [];
    "registry revoke", "registry revoke SCOPE FINGERPRINT|WORKFLOW [--dry-run] [--yes] [--json]", "Revoke a subject grant.";
        [RegistrySubmit] RegistryAdmin(RegistryAdminOption), Pair: HELP, Json as Once, RegistryDryRun as Once, RegistryYes as Once, SignerKey as Once, SignerAgentKey as Once;
        exits Registry [];
    "registry ci init", "registry ci init [--forge KIND] [--environment NAME] [--labels A,B] [--dry-run] [--yes] [--json]", "Install a publish workflow and grant its publisher.";
        [RegistrySubmit] RegistryAdmin(RegistryAdminOption), None: HELP, RegistryForge as Once, RegistryEnvironment as Once, RegistryLabels as Once, Json as Once, RegistryDryRun as Once, RegistryYes as Once, SignerKey as Once, SignerAgentKey as Once;
        exits Registry [];
    "registry recover", "registry recover SCOPE --code-file PATH [--revoke FINGERPRINT]... [--dry-run] [--yes] [--json]", "Use the recovery owner to grant a new owner key.";
        [RegistrySubmit] RegistryAdmin(RegistryAdminOption), One: HELP, RegistryCodeFile as Once, RegistryRevoke as Repeatable, Json as Once, RegistryDryRun as Once, RegistryYes as Once;
        exits Registry [];
    "registry whoami", "registry whoami [--json]", "Show detected signers and their verified registry grants.";
        [RegistryRead] RegistryAdmin(RegistryAdminOption), None: HELP, Json as Once, SignerKey as Once, SignerAgentKey as Once;
        exits Registry [];
    "registry watch", "registry watch SCOPE... [--expect FINGERPRINT]... [--retire-unexpected] [--dry-run] [--json]", "Watch verified registry history for unexpected signers.";
        [RegistrySubmit] RegistryAdmin(RegistryAdminOption), Many: HELP, RegistryExpect as Repeatable, RegistryRetireUnexpected as Once, RegistryDryRun as Once, Json as Once, SignerKey as Once, SignerAgentKey as Once;
        exits Registry [];
    "pack", "pack [package-dir] -o FILE [options]", "Publish a library and its dependency closure to an archive.";
        Compiler(CompilerOption), One: PackageStore, Locked, Offline, Frozen, Libraries, HELP, Output;
    "prepare-closure", "prepare-closure ARCHIVE --output FILE --max-bytes N --max-packages N", "Verify an archive and prepare its libraries for guest compilation.";
        PrepareClosure(PrepareClosureOption), One: HELP, Output as Once, MaxBytes as Once, ClosureMaxPackages as Once;
    "compute", "compute <parity>", "Check freestanding compute exports.";
        Simple(NoOption), Namespace: HELP;
    "compute parity", "compute parity [package-dir] [--export DEFINITION]... [--state DEFINITION] (--input HEX... | --inputs FILE)", "Compare encoded calls on native and Wasm32.";
        ComputeParity(ComputeParityOption), One: HELP, ComputeExport as Repeatable, ComputeInput as Repeatable, ComputeInputs as Once, ComputeState as Once;
    "build", "build [package-dir | --workspace [DIR] | --recipe HASH] [options]", "Build native or freestanding Wasm output, or publish a release recipe.";
        [Build] Compiler(CompilerOption), One: Setting as Repeatable, ShowSettings,
            PackageStore, Locked, Offline, Frozen, Recipe, CodeStore, ReleaseManifest,
            HELP, Workspace, Json, SourceCore, SourceStd, CoreProduct, Dir as Repeatable, Grant as Repeatable, Release, OptGoal as Once,
            DebugLines, Backend, Runtime, LogicalChargeReport, Cc, Target, Output, Entry, Libraries,
            Store, Inputs, Metrics, ProfileFront, Image, Emit, ComputeState, NoDebugBundle;
    "manifest", "manifest <show>", "Read a release manifest.";
        Simple(NoOption), Namespace: HELP;
    "manifest show", "manifest show PATH", "Print a release manifest.";
        Simple(NoOption), One: HELP;
    "login", "login HOST --invitation FILE | login STATE --local", "Pair with a host or select its local operator socket.";
        Login(LoginOption), One: HELP, Invitation as Once, LocalOperator as Once;
    "secret", "secret <init|status|set|rotate|recover|edge-key|recovery-public|encrypt>", "Manage host-sealed secrets.";
        Simple(NoOption), Namespace: HELP;
    "secret init", "secret init --recovery-recipient HEX [--state DIR | --context NAME]", "Create a machine-sealed root and escrow it to the operator.";
        Secret(SecretOption), None: HELP, RecoveryRecipient as Once, HostState as Once, Context as Once;
    "secret status", "secret status [--manifest PATH] [--settings FILE] [--state DIR | --context NAME] [--json]", "Verify the machine seal and report host recipients or manifest sealed-secret status.";
        [SecretRead] Secret(SecretOption), None: HELP, SecretManifest as Once, SettingsFile as Once, HostState as Once, Context as Once, Json as Once;
    "secret set", "secret set NAME [--encrypted] [--state DIR | --context NAME]", "Set a new sealed secret from standard input.";
        Secret(SecretOption), One: HELP, Encrypted as Once, HostState as Once, Context as Once;
    "secret rotate", "secret rotate NAME [--encrypted] [--state DIR | --context NAME]", "Verify the next generation and replace the active sealed value.";
        Secret(SecretOption), One: HELP, Encrypted as Once, HostState as Once, Context as Once;
    "secret recover", "secret recover [--state DIR | --context NAME]", "Reseal the root on this host using the operator recovery key on standard input.";
        Secret(SecretOption), None: HELP, HostState as Once, Context as Once;
    "secret edge-key", "secret edge-key N --recipient HEX [--state DIR | --context NAME]", "Encrypt the derived edge generation for a destination host.";
        Secret(SecretOption), One: HELP, Recipient as Once, HostState as Once, Context as Once;
    "secret recovery-public", "secret recovery-public", "Read a raw 32-byte recovery key on standard input and print its X25519 public key.";
        Secret(SecretOption), None: HELP;
    "secret encrypt", "secret encrypt NAME --generation N --recipient HEX", "Encrypt standard input to a pinned host public key.";
        Secret(SecretOption), One: HELP, SecretGeneration as Once, Recipient as Once;
    "front", "front <add>", "Reconcile DNS A and AAAA records for front names using the host's configured DNS provider.";
        Simple(NoOption), Namespace: HELP;
    "front add", "front add (NAME... | --manifest PATH) --address A[,AAAA] [--ttl N] [--proxied] [--provider NAME] [--settings FILE] [--context NAME | --state DIR] [--json]", "Idempotently upsert A and AAAA DNS records for front names using the host's configured DNS provider.";
        [FrontEdit] Front(FrontOption), Many: HELP, FrontAddress as Once, FrontTtl as Once, FrontProxied as Once, FrontProvider as Once, FrontManifest as Once, SettingsFile as Once, HostState as Once, Context as Once, Json as Once;
    "up", "up [--state DIR] [--units DIR] [--ports HTTP[,HTTPS[,QUIC]]] [--fleet-listen IP:PORT] [--invitation FILE] [--join TOKEN | --role runner [--runner-profile FILE]]", "Install a serving host or a dedicated remote test runner.";
        Up(UpOption), None: HostState as Once, UpUnits as Once, UpPorts as Once, UpFleetListen as Once, Invitation as Once, Join as Once, HostRole as Once, RunnerProfile as Once, HELP;
    "host test-runner", "host test-runner PROFILE", "Run the installed dedicated HTTPS test service.";
        Simple(NoOption), One: HELP;
    "host", "host <command>", "Manage a Hirsel host.";
        Simple(NoOption), Namespace: HELP;
    "host run", "host run [--state DIR] [--ports HTTP[,HTTPS[,QUIC]]] [--joined] [--external-controller] [--settings FILE] [--set KEY=VALUE]", "Run the host using systemd sockets or bind the public ports directly.";
        Host(HostOption), None: HostState as Once, UpPorts as Once, Joined as Once, ExternalController as Once, Setting as Repeatable, SettingsFile as Once, HELP;
    "host pair", "host pair FILE [--context NAME]", "Create a private, single-use operator invitation file.";
        HostPair(HostPairOption), One: HELP, Context as Once;
    "host operators", "host operators [--context NAME] [--json]", "List enrolled operator key fingerprints on the local host.";
        [OperatorKeys] OperatorKeys(OperatorKeysOption), None: HELP, Context as Once, Json as Once;
    "host operators revoke", "host operators revoke FINGERPRINT [--context NAME] [--json]", "Revoke the operator key with this SHA-256 fingerprint.";
        [OperatorRevoke] OperatorRevoke(OperatorKeysOption), One: HELP, Context as Once, Json as Once;
    "host quota", "host quota <get|set|clear>", "Manage per-tenant limits on the selected host.";
        Simple(NoOption), Namespace: HELP;
    "host quota get", "host quota get TENANT [--context NAME|/FILE] [--json]", "Read a tenant's limits and usage from one catalog snapshot.";
        [QuotaRead] HostQuota(QuotaOption), One: HELP, Context as Once, Json as Once;
    "host quota set", "host quota set TENANT --groups N --live N [--template-bytes N] [--fork-capture-bytes N --fork-reseal-bytes N --fork-workers N --fork-job-capture-bytes N --fork-job-reseal-bytes N] [--deploy-calls N --window-ms N] [--context NAME|/FILE] [--json]", "Replace the tenant's complete quota. Zero is a valid limit.";
        [QuotaWrite] HostQuota(QuotaOption), One: HELP, Context as Once, Json as Once, QuotaGroups as Once, QuotaLive as Once, QuotaTemplateBytes as Once, ForkCaptureBytes as Once, ForkResealBytes as Once, ForkWorkers as Once, ForkJobCaptureBytes as Once, ForkJobResealBytes as Once, QuotaDeployCalls as Once, QuotaWindowMs as Once;
    "host quota clear", "host quota clear TENANT [--context NAME|/FILE] [--json]", "Remove the tenant's quota while retaining its usage.";
        [QuotaWrite] HostQuota(QuotaOption), One: HELP, Context as Once, Json as Once;
    "host ready", "host ready [--state DIR] [--fleet-only]", "Wait for the system service's catalog and Fleet controller.";
        HostReady(HostReadyOption), None: HostState as Once, FleetOnly as Once, HELP;
    "host adopt", "host adopt @RESTORE.json --as hirsel.hcfg [--assembly HEX] [--code-source PATH] [--plan] [--wait] [--context NAME|/FILE] [--json]", "Admit a verified restored child as a new group.";
        [Deploy] Adopt(AdoptOption), One: HELP, Setting as Repeatable, AdoptSpec as Once, AdoptAssembly as Once, AdoptCodeSource as Once, Plan as Once, Wait as Once, Context as Once, RequestId as Once, Json as Once;
    "host retire", "host retire --group NAME@INCARNATION [--delete-store] [--plan] [--context NAME|/FILE] [--json]", "Propose retiring this exact incarnation, keeping its store unless --delete-store is given.";
        [Retirement] Retire(RetireOption), None: HELP, GroupName as Once, DeleteStore as Once, Plan as Once, Context as Once, RequestId as Once, Json as Once;
    "host show", "host show [--context NAME|/FILE] [--json]", "Read this host's node identity, place slots, reservations and assignments.";
        [Node] Observe(ObserveOption), None: HELP, Context as Once, Json as Once;
    "dev launcher", "dev launcher --control SOCKET --state DIR [--operator-listen SOCKET] [--platform-host FILE] [--settings FILE] [--set KEY=VALUE] [--hirsel-wake-phases]", "Run a development launcher with direct-child tracking.";
        Launcher(LauncherOption), None: Setting as Repeatable, Control, HostState, OperatorListen, PlatformHost, SettingsFile as Once, WakePhases as Once, HELP;
        exits Finite [NoPlatformHost];
    "launcher", "launcher --control SOCKET --state DIR [--operator-listen SOCKET] [--platform-host FILE] [--settings FILE] [--set KEY=VALUE] [--hirsel-wake-phases]", "Hold the groups' listeners and start their children under a delegated cgroup.";
        Launcher(LauncherOption), None: Setting as Repeatable, Control, HostState, OperatorListen, PlatformHost, SettingsFile as Once, WakePhases as Once, HELP;
        exits Finite [NoPlatformHost];
    "launcher run", "launcher run IMAGE [-- arguments...]", "Run a built Hirsel executable with its declared host services.";
        Simple(NoOption), Tail: HELP;
        exits Finite [] forwards;
    "rollback", "rollback (ACTIVATION --group NAME[@INCARNATION] | --revision REV) [--context NAME|/FILE] [--plan] [--plan-out FILE] [--approve held|all|@FILE] [--wait[=DURATION]] [--request-id D] [--json]", "Deploy a retained release to its current group, or roll back a saved stack revision across all its roots.";
        [Deploy] Deploy(DeployOption), One: HELP, Setting as Repeatable, Revision as Once, Plan as Once, PlanOut as Once, DeployApprove as Once, Wait as Once, RequestId as Once, Context as Once, GroupName as Once, Json as Once;
        exits Finite [NeedsFlag];
    "ps", "ps [--context NAME|/FILE] [--group NAME[@INCARNATION]] [--after NAME] [--json]", "List observed workloads without starting them.";
        [Workloads] Observe(ObserveOption), None: HELP, Context as Once, GroupName as Once, After as Once, Json as Once;
    "status", "status [DIR] [--context NAME|/FILE|dev] [--group NAME[@INCARNATION]] [--ready] [--json]", "Read the selected workload's serving evidence.";
        [Workload] Observe(ObserveOption), One: HELP, Context as Once, GroupName as Once, Ready as Once, Json as Once;
    "logs", "logs [--context NAME|/FILE] [--group NAME[@INCARNATION]] [--follow] [--after CURSOR] [--json]", "Read the selected workload's redacted lifecycle events.";
        [Lifecycle] Observe(ObserveOption), None: HELP, Context as Once, GroupName as Once, Follow as Once, After as Once, Json as Once;
    "tail", "tail [--context NAME|/FILE] [--group NAME[@INCARNATION]] [--follow] [--after CURSOR] [--json]", "Read live telemetry records from a serving workload's ring.";
        [TelemetryTail] Observe(ObserveOption), None: HELP, Context as Once, GroupName as Once, Follow as Once, After as Once, Json as Once;
    "op decide", "op decide OP|@RECEIPT.json [--decision FILE | --approve FILE] [--wait[=DURATION]] [--context NAME|/FILE] [--json]", "Approve or refuse an exact operator plan.";
        [Decision] Decide(DecideOption), Operation: HELP, DecisionFile as Once, Approve as Once, Wait as Once, Context as Once, Json;
    "dev link", "dev link <hold|open|cut>", "Control this package's dev byte relay.";
        Simple(NoOption), Namespace: HELP;
    "dev link hold", "dev link hold in|out|both [DIR] [--json]", "Hold relayed bytes toward the client, toward the Place, or both.";
        [DevControl] DevControl(DevControlOption), OneOrPair: HELP, Json;
    "dev link open", "dev link open [DIR] [--json]", "Release every held byte in order.";
        [DevControl] DevControl(DevControlOption), One: HELP, Json;
    "dev link cut", "dev link cut [DIR] [--json]", "Close every relayed connection and clear the holds.";
        [DevControl] DevControl(DevControlOption), One: HELP, Json;
    "dev checkpoint", "dev checkpoint NAME [DIR] [--json]", "Stop the dev Place at a clean cut, copy its Store into .hirsel-dev/checkpoints/NAME, and reopen it.";
        [DevControl] DevControl(DevControlOption), OneOrPair: HELP, Json;
    "dev restore", "dev restore NAME [DIR] [--json]", "Stop the dev Place, put checkpoint NAME's Store back, and reopen it.";
        [DevControl] DevControl(DevControlOption), OneOrPair: HELP, Json;
    "dev token", "dev token [DIR] [--subject ID] [--lifetime SECONDS]", "Print a signed token for a local Place starter.";
        DevToken(DevTokenOption), One: HELP, TokenSubject as Once, TokenLifetime as Once;
    "dev wait", "dev wait [DIR] [--json]", "Wait for the edit present at invocation to finish.";
        [DevWait] DevControl(DevControlOption), One: HELP, Json;
    "dev trace", "dev trace [DIR] [--follow] [--json]", "Read recent traces from this package's dev session.";
        [DevTraceStream] DevControl(DevControlOption), One: HELP, Follow as Once, Json as Once;
    "dev calls", "dev calls [DIR] [--json]", "List recent wire calls recorded by this package's dev session.";
        [DevControl] DevControl(DevControlOption), One: HELP, Json as Once;
    "dev replay", "dev replay <SEQ|last> [DIR] [--latest] [--watch] [--json]", "Speculatively replay a recorded dev call at its pre-call Store snapshot, or the latest head with --latest, on a copy-on-write overlay.";
        [DevControl] DevControl(DevControlOption), OneOrPair: HELP, ReplayLatest as Once, DevWatch as Once, Json as Once;
    "dev stop", "dev stop [DIR] [--json]", "Stop this package's running dev session.";
        [DevStop] DevControl(DevControlOption), One: HELP, Json;
    "store rehearse", "store rehearse DIR|--snapshot FILE --release EXE [-- arguments...]", "Preview a candidate’s migration against a store or a catalog snapshot.";
        [Rehearsal] Store(StoreOption), Tail: HELP, StoreRelease, StoreSnapshot as Once, Json;
        exits Finite [NotAPlace] forwards;
    "store snapshot", "store snapshot [DIR] --release EXE -o FILE | store snapshot --state DIR --group NAME -o FILE", "Write the catalog snapshot of a copy of the store at DIR, of the release's own schema, or of a served group's store taken by its running host, to FILE.";
        Store(StoreOption), One: HELP, StoreRelease as Once, Output as Once, HostState as Once, GroupName as Once;
        exits Finite [NotAPlace] forwards;
    "store", "store <inspect|stats|rows|diff|export|horizon|verify|repair|backup|restore|custody-init|custody-recipient|rehearse|snapshot>", "Inspect, read, compare, export, inspect erasure horizon, verify, repair, back up, restore or manage backup custody for a store.";
        Simple(NoOption), Namespace: HELP;
    "store inspect", "store inspect SOURCE [--state DIR | --context NAME] [--at SELECTOR] [--schema]", "List the store's tables, indexes (kind, state, revision), cells and logs, or with --schema the Hirsel declarations of its retained schemas, read-only beside a live writer. SOURCE is a store directory, dev[:DIR], or group:NAME[@INCARNATION] for a group its host serves.";
        Store(StoreOption), One: HELP, DeskAt as Once, DeskSchema as Once, HostState as Once, Context as Once;
        exits Finite [] forwards;
    "store stats", "store stats SOURCE [--state DIR | --context NAME] [--at SELECTOR] [--memory BYTES] [--values]", "Print each collection's rows and bytes and the store's journal and pack files, read-only beside a live writer; with --values, also each table's count of out-of-line values. SOURCE is a store directory, dev[:DIR], or group:NAME[@INCARNATION] for a group its host serves.";
        Store(StoreOption), One: HELP, DeskAt as Once, DeskMemory as Once, DeskValues as Once, HostState as Once, Context as Once;
        exits Finite [] forwards;
    "store rows", "store rows SOURCE COLLECTION [--state DIR | --context NAME] [--at SELECTOR] [--key KEY] [--lo KEY] [--hi KEY] [--limit N] [--json]", "Print a collection's rows in key order, each decoded by the schema it was written with, read-only beside a live writer. SOURCE is a store directory, dev[:DIR], or group:NAME[@INCARNATION] for a group its host serves.";
        [StoreRead] Store(StoreOption), Pair: HELP, DeskAt as Once, DeskKey as Once, DeskLo as Once, DeskHi as Once, DeskLimit as Once, Json as Once, HostState as Once, Context as Once;
        exits Finite [] forwards;
    "store diff", "store diff SOURCE (--from SELECTOR --to SELECTOR | --last) [COLLECTION] [--kind added|removed|changed] [--explain] [--json]", "Print the rows that differ between two boundaries of a store, in one collection or in every collection.";
        [StoreRead] Store(StoreOption), OneOrPair: HELP, DeskFrom as Once, DeskTo as Once, DeskLast as Once, DeskKind as Once, DeskExplain as Once, Json as Once;
        exits Finite [] forwards;
    "store export", "store export SOURCE [COLLECTION…] [--state DIR | --context NAME] [--at SELECTOR] --format jsonl|csv|parquet --out DIR [--since MANIFEST] [--json]", "Export the selected collections at one read-only Store boundary.";
        [StoreExport] Store(StoreOption), Many: HELP, DeskAt as Once, DeskFormat as Once, DeskOut as Once, DeskSince as Once, Json as Once, HostState as Once, Context as Once;
        exits Finite [] forwards;
    "store horizon", "store horizon SOURCE [--state DIR]", "List every holder that retains bytes for SOURCE and the earliest instant at which all of them have let go. SOURCE is a store directory, group:NAME[@INCARNATION], or @PROFILE.json for a Bucket Place.";
        Store(StoreOption), One: HELP, HostState as Once;
        exits Finite [] forwards;
    "store scrub", "store scrub DIR", "Check the stopped Directory Store under its lock. Verify its checkpoint packs, reachable pages and journal suffix.";
        Store(StoreOption), One: HELP;
        exits Finite [NotAPlace] forwards;
    "store verify", "store verify DIR [--release EXE]", "Scrub a copy of the store; with --release, also walk every index the release binds against its table.";
        Store(StoreOption), One: HELP, StoreRelease;
        exits Finite [NotAPlace] forwards;
    "store repair", "store repair DIR --release EXE | store repair DIR --from SRC --custody C [--pointer POINTER]", "With the store stopped, demote each index the release proves wrong and rebuild every unbuilt index, or repair each damaged pack from the sealed backup SRC.";
        Store(StoreOption), One: HELP, StoreRelease, RepairFrom as Once, StoreCustody as Once, StorePointer as Once;
        exits Finite [NotAPlace] forwards;
    "store backup", "store backup DIR TARGET --custody C | store backup --state DIR --group NAME TARGET [--custody C]", "Seal a stopped store at DIR, or a served group's store through its running host, into the empty or new directory TARGET.";
        Store(StoreOption), Pair: HostState, GroupName, StoreCustody as Once, HELP;
        exits Finite [] forwards;
    "store restore", "store restore --from SOURCE --target SELECTOR --to DEST [--custody C] [--pointer POINTER] [--plan] [--context NAME|/FILE] [--json]", "Select an exact boundary for a fresh child. Approve publication with op decide.";
        [Restore] Store(StoreOption), None: RestoreFrom as Once, RestoreTarget as Once, RestoreTo as Once, StoreCustody as Once, StorePointer as Once, Plan as Once, Context as Once, Json, HELP;
    "store custody-init", "store custody-init (--custody DIR | --state DIR) --deployment ID --tenant ID [--recipient HEX]... [--json]", "Create the backup checkpoint key, epoch 1 opener key, and custody record in DIR.";
        [StoreCustody] Store(StoreOption), None: HELP, StoreCustody as Once, HostState as Once, CustodyDeployment as Once, CustodyTenant as Once, CustodyRecipient as Repeatable, Json as Once;
        exits Finite [] forwards;
    "store custody-recipient", "store custody-recipient (--custody DIR | --state DIR) [--epoch N] [--recipient HEX]... [--json]", "Create a new epoch opener key and update the backup custody recipient list.";
        [StoreCustody] Store(StoreOption), None: HELP, StoreCustody as Once, HostState as Once, CustodyEpoch as Once, CustodyRecipient as Repeatable, Json as Once;
        exits Finite [] forwards;
    "fleet", "fleet <control|status|drain|remove|invite|revoke|bucket|dev|sim>", "Run a Fleet controller, local multi-node dev cluster, ask it, or simulate a Fleet.";
        Simple(NoOption), Namespace: HELP;
    "fleet dev", "fleet dev [start|status|stop|reset|snapshot NAME|fork FROM TO|rewind NAME] [--state DIR] [--nodes N] [--port PORT] [--no-fsync] [--json]", "Run or control an unprivileged multi-node local Fleet dev cluster over a shared loopback local_bucket with objects-cache=0 and distinct role credentials.";
        [FleetDev] Fleet(FleetOption), Many: HELP, FleetState as Once, FleetNodes as Once, FleetPort as Once,
            FleetStoreShareBytes as Once, FleetHandlerBytes as Once, FleetMaxConnections as Once, FleetNoFsync as Once, Json as Once;
        exits Finite [] forwards;
    "fleet control", "fleet control --state DIR --listen IP:PORT [--founder]", "Run the Fleet controller in the foreground. It keeps the roster and the control table in STATE/store, reads its identity from STATE/identity, and answers operators on STATE/fleet.sock.";
        Fleet(FleetOption), None: HELP, FleetState as Once, FleetListen as Once, FleetFounder as Once;
        exits Finite [] forwards;
    "fleet status", "fleet status --state DIR [--json]", "Print the controller's record of every roster node.";
        [FleetRead] Fleet(FleetOption), None: HELP, FleetState as Once, Json as Once;
        exits Finite [] forwards;
    "fleet drain", "fleet drain NODE --state DIR [--wait[=DURATION]] [--json]", "Close admission to NODE and print the receipt. The controller then moves its Places away; --wait rereads the record by that receipt until the drain is completed.";
        [FleetSubmit] Fleet(FleetOption), One: HELP, FleetState as Once, Wait as Once, Json as Once;
        exits Finite [] forwards;
    "fleet remove", "fleet remove --place P --state DIR [--wait[=DURATION|erased]] [--json]", "Close placement for P and return its durable removal state. With --wait, read the same removal until it is retained or removed; with --wait=erased, until it is removed.";
        [FleetSubmit] Fleet(FleetOption), None: HELP, FleetState as Once, FleetPlace as Once, WaitErased as Once, Json as Once;
        exits Finite [] forwards;
    "fleet restore-source", "fleet restore-source --place P --state DIR [--json]", "Print what a restore of Place P reads: its prefix and the code prefix, the read-only policy to grant the restore principal, and for a retained Place the tombstone pair and receipt its removal recorded.";
        [FleetRead] Fleet(FleetOption), None: HELP, FleetState as Once, FleetPlace as Once, Json as Once;
        exits Finite [] forwards;
    "fleet invite", "fleet invite --state DIR [--failure-domain LABEL] [--expires-at UNIX_MS] [--json]", "Mint a single-use Fleet join token. The controller allocates a node when the host joins.";
        [FleetSubmit] Fleet(FleetOption), None: HELP, FleetState as Once, FleetFailureDomain as Once, FleetExpiry as Once, Json as Once;
        exits Finite [] forwards;
    "fleet revoke", "fleet revoke NODE|INVITATION_ID --state DIR [--json]", "Withdraw an unspent invitation or revoke an invited node before it joins.";
        [FleetSubmit] Fleet(FleetOption), One: HELP, FleetState as Once, Json as Once;
        exits Finite [] forwards;
    "fleet sim", "fleet sim [package-dir] [--hosts N] [--script SCRIPT] [--rounds R] [--places P] [--partitions K] [--json] [options]", "Run the installed Fleet simulator with scripted faults and check invariants and SM1 traces. Pass a package directory to build from source with build options.";
        [FleetSim] Compiler(CompilerOption), One: Setting as Repeatable,
            HELP, Json, FleetScript, FleetHosts, FleetRounds, FleetPlaces, FleetPartitions, FleetPlacement,
            Release, Backend, Runtime, Libraries, Store, REFUSE_SEED;
        exits Finite [] forwards;
    "serve", "serve [--settings FILE] [--set KEY=VALUE] [--stop]", "Serve this toolchain's check, build, run and test requests from every directory.";
        Serve(ServeOption), One: HELP, Setting as Repeatable, SettingsFile as Once, Stop;
    "prof", "prof <command>", "Capture or inspect a CPU profile or symbolize a panic.";
        Simple(NoOption), Namespace: HELP;
    "prof symbolize", "prof symbolize PANIC-LOG IMAGE", "Resolve a saved native panic backtrace against the matching executable.";
        Symbolize(NoOption), Pair: HELP;
    "prof residue", "prof residue MODULE --inputs MANIFEST --store DIRECTORY -o FILE -- FUNCTION...", "List checked CoreIR operations, loop headers and the facts needed to discharge each check.";
        Lean(LeanOption), Tail: HELP, Output as Once, Store as Once, Inputs as Once;
    "prof run", "prof run [package-dir] [build-opts] [--tasks] [--mem[=sampled]] [--out FILE.hprof] [--set KEY=VALUE] [--pmu LIST] [--kernel] [-- args...]", "Build and sample a native executable from exec until exit.";
        [Execute] Compiler(CompilerOption), Tail: Setting as Repeatable,
            PackageStore, Locked, Offline, Frozen, Record, HELP, ProfTasks, ProfMem, ProfOut,
            ProfPmu, ProfKernel, Json, SourceCore, SourceStd, CoreProduct, Dir as Repeatable, Grant as Repeatable, Release,
            DebugLines, Backend, Runtime, LogicalChargeReport, Cc, Target, Emulator, Sysroot, Entry,
            Libraries, Store, Inputs, Metrics, ProfileFront, Image, Emit;
        exits Finite [] forwards;
    "prof replay", "prof replay [package-dir | --inputs MANIFEST] --tape TAPE [--entry DEFINITION] [--tasks] [--mem[=exact|sampled]] [--set KEY=VALUE] [--out FILE.hprof]", "Profile serial replay through the recording and profiling runtime.";
        Compiler(CompilerOption), One: Setting as Repeatable,
            PackageStore, Locked, Offline, Frozen, Tape, ReplayUnit, HELP, ProfTasks, ProfMem, ProfOut, SourceCore,
            SourceStd, CoreProduct, Dir as Repeatable, Grant as Repeatable, Release, DebugLines, Backend, Runtime, LogicalChargeReport,
            Cc, Target, Output, Entry, Libraries, Store, Inputs, Metrics, Image, Emit;
    "prof attach", "prof attach <PID> [--duration SECS] [--set KEY=VALUE] [--pmu LIST] [--kernel] [--debug PATH] [--source-root DIR] [--out FILE.hprof]", "Snapshot mappings, then sample a running Linux process without stopping it.";
        Attach(AttachOption), One: HELP, Setting as Repeatable, ProfOut, ProfPmu, ProfKernel, ProfDuration, ProfDebug, ProfSourceRoot, REFUSE_MEM;
    "prof tail", "prof tail <FILE.hprof> [--limit 20] [--json]", "Report completed and censored task latencies and the observed causal edges.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), One: HELP, ProfRows, Json;
    "prof summary", "prof summary <FILE.hprof> [--json]", "Report capture quality and the five hottest functions per event.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), One: HELP, ProfRows, Json;
    "prof schema", "prof schema <FILE.hprof> [--json]", "List the profile's tables and columns.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), One: HELP, ProfRows, Json;
    "prof top", "prof top <FILE.hprof> [--by self|inclusive] [--event NAME] [--group def_path|instance] [--filter GLOB] [--limit 20] [--json]", "Rank functions by attributed event periods.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), One: HELP, ProfBy, ProfEvent, ProfGroup, ProfFilter, ProfRows, Json;
    "prof annotate", "prof annotate <FILE.hprof> <DEF_PATH|FILE:LINE> [--json]", "Show attributed periods and compiler remarks by source line.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), Pair: HELP, ProfRows, Json;
    "prof peak-mem", "prof peak-mem <FILE.hprof> [--limit 20] [--json]", "Report memory peaks, allocation attribution and budget refusals.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), One: HELP, ProfRows, Json;
    "prof stages", "prof stages <FILE.hprof> [--limit 20] [--json]", "Report stage busy limits, interval durations, tail stages, counter rates and losses.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), One: HELP, ProfRows, Json;
    "prof units", "prof units <FILE.hprof> [--limit 20] [--json]", "Report per-Unit non-overlapping state breakdowns, causes, pending work and losses.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), One: HELP, ProfRows, Json;
    "prof losses", "prof losses <FILE.hprof> [--limit 20] [--json]", "Report the loss ledger, writer gaps, incomplete boundaries and unlocated drops.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), One: HELP, ProfRows, Json;
    "prof callers", "prof callers <FILE.hprof> <DEF_OR_SYM> [--depth 5] [--json]", "Show sampled callers of a function.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), Pair: HELP, ProfRows, ProfDepth, Json;
    "prof callees", "prof callees <FILE.hprof> <DEF_OR_SYM> [--depth 5] [--json]", "Show sampled callees of a function.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), Pair: HELP, ProfRows, ProfDepth, Json;
    "prof diff", "prof diff <BASE.hprof> <HEAD.hprof> [--by self|inclusive] [--group def_path|instance] [--min-delta-pct 1.0] [--json]", "Compare compatible captures and report changed and unmatched functions.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), Pair: HELP, ProfBy, ProfGroup, ProfRows, ProfMinDeltaPct, Json;
    "prof sql", "prof sql <FILE.hprof> \"<SQL>\" [--limit 500] [--timeout-ms 5000] [--json]", "Query the profile with one read-only SQL statement.";
        [ProfQuery] ProfileQuery(ProfileQueryOption), Sql: HELP, ProfRows, ProfTimeout, Json;
    "prof export", "prof export <FILE.hprof> --format pprof --out <PATH>", "Export a pprof profile.";
        ProfileExport(ProfileExportOption), One: HELP, ProfOut, ProfFormat;
    "coverage", "coverage <merge|diff>", "Merge, report and diff saved coverage profiles without running anything.";
        Simple(NoOption), Namespace: HELP;
    "coverage merge", "coverage merge FILE|DIR|@LIST... [--map FILE]... [--base FILE] [--targets FILE] [--json] [-o FILE]", "Merge coverage profiles, and raw files read against their site maps, then report.";
        [CoverageRead] Coverage(CoverageOption), Many: HELP, Json, Output, CoverageMap as Repeatable, MergeBase, MergeTargets;
    "coverage diff", "coverage diff BASE NEW [--json] | coverage diff PROFILE --test DEFINITION [--json]", "Report the sites one coverage profile reached and the other did not, or one test and the rest of its profile.";
        [CoverageRead] Coverage(CoverageOption), Pair: HELP, Json, CoverageTest;
    "replay", "replay SOURCE --at SELECTOR [--release RECIPE | --candidate DIR] [--entry NAME] -- QUERY ARGS", "Run one registered historical query on a standalone stamped backup.";
        [Execute] Compiler(CompilerOption), Tail: HELP, ReplayAt as Once, ReplayRelease as Once, ReplayCandidate as Once, ReplayEntry as Once,
            CodeStore as Once, Runtime as Once, Cc as Once, Libraries as Once, Store as Once;
    "tape replay", "tape replay [--telemetry] FILE [--candidate DIR|IMAGE] [--entry NAME] | tape replay PACKAGE --tape TAPE [options]", "Replay a recorded program with no host grants.";
        [Execute] Compiler(CompilerOption), One: Setting as Repeatable,
            Candidate, PackageStore, Locked, Offline, Frozen, HostState, Tape, ReplayUnit,
            ReplayOutputs as Once, ReplayOutputsMaxBytes as Once, ReplayOutputsMaxFiles as Once, ReplayTelemetry, Diagnose, HELP, Json, SourceCore,
            SourceStd, CoreProduct, Dir as Repeatable, Grant as Repeatable, Release, DebugLines, Backend, Runtime, LogicalChargeReport,
            Cc, Target, Emulator, Sysroot, Output, Entry, Libraries, Store, Inputs, Metrics, Image, Emit;
        exits Finite [] forwards;
    "debug", "debug <bundle>", "Write what a debugger reads about a build.";
        Simple(NoOption), Namespace: HELP;
    "debug bundle", "debug bundle [package-dir] --out FILE [--entry DEFINITION] [--target TRIPLE]", "Write the debug bundle of an entry: its CoreIR, debug map and source.";
        Compiler(CompilerOption), One: PackageStore, Locked, Offline, Frozen, DebugOut, Entry, Target, Libraries, Store, HELP, Setting as Repeatable;
    "tape", "tape <capture|export|inspect|prune|replay|verify>", "Request, export, prune, verify or replay recordings.";
        Simple(NoOption), Namespace: HELP;
    "tape capture", "tape capture GROUP --for DURATION [--context NAME] [--json]", "Ask the selected host to record a group for the given duration.";
        [TapeCapture] TapeCapture(TapeCaptureOption), One: HELP, CaptureFor as Once, Context as Once, Json as Once;
    "tape export", "tape export TAPE --out FILE [--state DIR] [--json]", "Seal a recording with the key in HIRSEL_TAPE_KEY_FILE.";
        [TapeExport] Tape(TapeOption), One: TapeOut, HostState, Json, HELP;
    "tape inspect", "tape inspect TAPE --include-credentials --out FILE [--json]", "Write credential-bearing frame details to a private file.";
        [TapeExport] Tape(TapeOption), One: IncludeCredentials, TapeOut, Json, HELP;
    "tape prune", "tape prune TAPE --out FILE [--drop-unit UNIT]... [--keep-last-epochs N] [--json]", "Prune finished epoch units from a recording with transitive blob garbage collection.";
        [TapePrune] Tape(TapeOption), One: TapeOut, TapeDropUnit as Repeatable, TapeKeepLastEpochs as Once, Json, HELP;
    "tape verify", "tape verify TAPE [--json]", "Verify block, blob and cross-unit history consistency of a recording.";
        [TapeVerify] Tape(TapeOption), One: Json, HELP;
    "inspect", "inspect [package-dir | ARCHIVE.hpkg | DEPENDENCY | --core | --std] [--interface [--module MODULE] [--filter TEXT] [--json] | --foreign-header MODULE | --foreign-abi MODULE | --dependents DEF [--transitive] | --unused [--library]]", "Inspect a package's declarations and dependencies. The default is --interface.";
        [InspectInterface] Compiler(CompilerOption), One:
            PackageStore, Locked, Offline, Frozen, Interface, InspectModule, InspectFilter, ForeignHeader, ForeignAbi,
            Dependents, Transitive, Unused, InspectLibrary, InspectStd, InspectCore, HELP,
            Json, SourceCore, Libraries, Store;
    "image", "image [library-root] [options]", "Publish checked core and std source libraries.";
        [ProductBuild] Compiler(CompilerOption), One: HELP, Json, Libraries, Store, Inputs, Metrics;
    "core-product", "core-product [options]", "Produce or inspect the published core package.";
        [ProductBuild] Compiler(CompilerOption), None:
            EmbedRuntime, RecordingRuntime, ProfRuntime, ProfRecordingRuntime, ObservedRuntime, ObservedRecordingRuntime,
            Install, LinkKit, ConsumerCompiler, ConsumerLlvm, HELP, Json, Name, Runtime, Target, Store, Metrics, Image;
    "std-product", "std-product [options]", "Produce or inspect the published core and std packages.";
        [ProductBuild] Compiler(CompilerOption), None:
            EmbedRuntime, ExecHelper, RecordingRuntime, ProfRuntime, ProfRecordingRuntime, ObservedRuntime, ObservedRecordingRuntime,
            Install, LinkKit, ConsumerCompiler, ConsumerLlvm, HELP, Json, Name, Runtime, Target, Store, Metrics, Image;
    "env", "env [--json] [options]", "Report the compiler and selected installation, products and runtime.";
        [EnvRead] Compiler(CompilerOption), None: HELP, Json, CoreProduct, Runtime, Target;
    "fmt", "fmt [--check] [--signatures|--data] <FILE|DIR>... | --stdin", "Format source files, source directories, or standard input.";
        Fmt(FmtOption), Many: FmtCheck, FmtStdin, FmtData, Signatures, HELP;
    "explain", "explain RULE|MODULE|debug-lines|primer|first-day|cookbook [--shape SHAPE] | explain --list [--json]", "Explain specification rules, find library declarations, and read guides offline.";
        [ExplainRead] Explain(ExplainOption), One: ListRules, ExplainShape as Once, HELP, Json;
    "search", "search QUERY [--local|--offline|--registry] [--symbol|--code] [--pure] [--authority KIND] [--allow KIND,...] [--scope PREFIX] [--limit N] [--registry-origin URL] [--json]", "Find libraries and public symbols in the toolchain, locked deps, and the package registry.";
        [Discovery] Search(SearchOption), One:
            DiscoveryLocal as Once, DiscoveryRegistry as Once, DiscoverySymbol as Once, DiscoveryCode as Once,
            DiscoveryPure as Once, DiscoveryKind as Once, DiscoveryAllow as Once, DiscoveryScope as Once,
            DiscoveryLimit as Once, DiscoveryOrigin as Once, Json as Once, HELP;
        exits Finite [Trust, Missing];
    "info", "info TARGET [--interface] [--module MODULE] [--authority] [--deps] [--source PATH] [--registry-origin URL] [--json]", "Read a built-in module, locked dependency, or registry package card.";
        [Discovery] Info(InfoOption), One:
            Interface as Once, InfoModule as Once, InfoAuthority as Once, InfoDeps as Once,
            InfoSource as Once, DiscoveryOrigin as Once, Json as Once, HELP;
        exits Finite [Trust, Missing];
    "docs", "docs <search|show|dump>", "Search, view, and export signed offline documentation and symbol indexes.";
        Simple(NoOption), Namespace: HELP;
    "docs search", "docs search QUERY [--section SECTION] [--limit N] [--package-store DIR] [--json]", "Search verified offline documentation and locally locked direct dependency declarations.";
        [DocsRead] Docs(DocsOption), One: DocsSection as Once, DocsLimit as Once, PackageStore as Once, Json as Once, HELP;
        exits Finite [Trust, Missing];
    "docs show", "docs show ID [--package-store DIR] [--json]", "Show one verified offline document, #anchor subsection, or locked dependency declaration.";
        [DocsRead] Docs(DocsOption), One: PackageStore as Once, Json as Once, HELP;
        exits Finite [Trust, Missing];
    "docs dump", "docs dump DIR [--json]", "Export the verified built-in offline documentation corpus into a fresh directory.";
        [DocsDump] Docs(DocsOption), One: Json as Once, HELP;
        exits Finite [Trust, Missing];
    "sdk", "sdk <ts|json|hirsel|swift|swift-remote|rust-remote|ts-protocol|rust-protocol>", "Export bindings or the schema for a place.";
        Simple(NoOption), Namespace: HELP;
    "sdk hirsel", "sdk hirsel <program> -o DIR [options]", "Generate typed native Hirsel client bindings for a Place.";
        Sdk(SdkOption), One: Setting as Repeatable,
            PackageStore, Locked, Offline, Frozen, HELP, SourceCore, SourceStd, CoreProduct,
            Release, DebugLines, Backend, Runtime, Cc, Target, Output, Entry, Libraries, Store;
    "sdk ts", "sdk ts <program> [-o DIR] [options]", "Generate TypeScript bindings for a Place or the selected freestanding Wasm exports.";
        Sdk(SdkOption), One: Setting as Repeatable,
            PackageStore, Locked, Offline, Frozen, HELP, SourceCore, SourceStd, CoreProduct,
            Release, OptGoal as Once, DebugLines, Backend, Runtime, Cc, Target, Output, Entry, Libraries, Store,
            Inputs, Emit, ComputeState, Package, BrowserOnly;
    "sdk ts-protocol", "sdk ts-protocol -o DIR [--browser-only]", "Generate the shared TypeScript protocol codecs.";
        Sdk(SdkOption), None: HELP, Output, BrowserOnly;
    "sdk json", "sdk json <program> [options]", "Write the SDK schema manifest to stdout.";
        [SdkSchema] Sdk(SdkOption), One: Setting as Repeatable,
            PackageStore, Locked, Offline, Frozen, HELP, SourceCore, SourceStd, CoreProduct,
            Release, DebugLines, Backend, Runtime, Cc, Target, Entry, Libraries, Store, Inputs, Emit;
    "sdk swift", "sdk swift <program> -o DIR [options]", "Generate Swift bindings and an Apple XCFramework.";
        Sdk(SdkOption), One: Setting as Repeatable,
            PackageStore, Locked, Offline, Frozen, HELP, SourceCore, SourceStd, CoreProduct,
            Release, DebugLines, Backend, Runtime, Cc, Target, Output, Entry, Libraries, Store,
            Inputs, Emit;
    "sdk swift-remote", "sdk swift-remote <program> -o DIR [options]", "Generate source-only Swift remote bindings for a Place.";
        Sdk(SdkOption), One: Setting as Repeatable,
            PackageStore, Locked, Offline, Frozen, HELP, SourceCore, SourceStd, CoreProduct,
            Release, DebugLines, Backend, Runtime, Cc, Target, Output, Entry, Libraries, Store;
    "sdk rust-remote", "sdk rust-remote <program> -o DIR [options]", "Generate source-only Rust remote bindings for a Place.";
        Sdk(SdkOption), One: Setting as Repeatable,
            PackageStore, Locked, Offline, Frozen, HELP, SourceCore, SourceStd, CoreProduct,
            Release, DebugLines, Backend, Runtime, Cc, Target, Output, Entry, Libraries, Store;
    "sdk rust-protocol", "sdk rust-protocol -o DIR", "Generate the Rust kernel's protocol module.";
        Sdk(SdkOption), None: HELP, Output;
    "call", "call [SERVER] --url URL [options] [--list | -- ENTRY [--FLAG VALUE...]]", "List entries, call an entry, or read and follow a query.";
        Call(CallOption), Tail: Setting as Repeatable, Url, CallStream, CallEach, CallList, CredentialEnv, Follow, HELP;
    "mcp", "mcp --url URL --credential-env VAR [--allow ENTRY...]", "Serve a Place's entries to an agent as MCP tools and resources on stdio.";
        Mcp(McpOption), None: DriveAllow as Repeatable, Url, CredentialEnv, HELP;
}
pub const DEFINITION_PATH_FORM: &str = "<package>@<major>/<module>/<definition>";

pub const ADD_SOURCES: &str = "\
Sources:
  https://HOST/PATH                      https://example.com/json-1.0.0.hpkg
  git+https://HOST/PATH[?dir=DIR][#REF]  git+https://github.com/hirsel-lang/codecs?dir=image_core#v1
  github:OWNER/REPO[/DIR][@REF]          github:hirsel-lang/codecs/image_core@v1
  git+file:///PATH[?dir=DIR]#COMMIT      git+file:///src/codecs?dir=image_core#10db31da08f6c22e51d217d4502d215ca1b54582
  PATH@COMMIT                            ../codecs/image_core@10db31da08f6c22e51d217d4502d215ca1b54582
  FILE.hpkg                              vendor/json-1.0.0.hpkg
  sha256:HEX                             sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
  NAME@MAJOR                             std@1
  SCOPE/NAME[@MAJOR|@VERSION]            hirsel.ai/sqlite@1.2.0
  MEMBER_DIR                             ../libs/util
";

mod help_text;
pub use help_text::{default_contract, describe, help, named};
pub use parsing::{command_path, parse_detailed, requires_offline};
pub use types::ParseError;
mod parsing;
pub use parsing::{Action, parse};

pub mod results;

mod values;
pub use values::{catalog_id, operation_id, store_request_id, wait_duration};

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod exits_tests;
#[cfg(test)]
mod tape_prune_tests;
#[cfg(test)]
mod tests;
