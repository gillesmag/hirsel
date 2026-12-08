use serde::{Deserialize, Serialize};

macro_rules! refusal_codes {
    ($( $(#[$meta:meta])* $variant:ident => $wire:literal, )*) => {
        /// Closed `snake_case` machine refusal code across compiler, runtime, package,
        /// registry, data, and operator surfaces (`G-99`).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum RefusalCode {
            $( $(#[$meta])* $variant, )*
        }

        impl RefusalCode {
            /// All declared refusal codes in declaration order.
            pub const ALL: &'static [Self] = &[
                $( Self::$variant, )*
            ];

            /// Canonical `snake_case` wire spelling.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $wire, )*
                }
            }

            /// Parse a canonical `snake_case` wire spelling.
            pub fn from_wire(value: &str) -> Option<Self> {
                match value {
                    $( $wire => Some(Self::$variant), )*
                    _ => None,
                }
            }
        }
    };
}

refusal_codes! {
    // Compiler / check / build / fix
    CheckRefused => "check_refused",
    BuildRefused => "build_refused",
    CompilerGap => "compiler_gap",
    CompilerResourceRefused => "compiler_resource_refused",
    SchemaRefused => "schema_refused",
    ReferenceRefused => "reference_refused",
    NewStore => "new_store",
    NotAPlace => "not_a_place",
    PackageCheckFailed => "package_check_failed",
    // Tests / runtime execution / replay / tape
    TestFailed => "test_failed",
    NoTests => "no_tests",
    GuestFailed => "guest_failed",
    LaunchFailed => "launch_failed",
    ExecutionFailed => "execution_failed",
    RuntimeFailure => "runtime_failure",
    RunStop => "run_stop",
    NotStarted => "not_started",
    Nondeterministic => "nondeterministic",
    TimedOut => "timed_out",
    UnobservedLaws => "unobserved_laws",
    TapeUnreadable => "tape_unreadable",
    TapeKind => "tape_kind",
    ImageGone => "image_gone",
    PinUnavailable => "pin_unavailable",
    ReplayRefused => "replay_refused",
    ReleaseMismatch => "release_mismatch",
    RevisionUnknown => "revision_unknown",
    CredentialsRequired => "credentials_required",
    // Capabilities / authority / consent / policy / packages
    GrantMissing => "grant_missing",
    AuthorityDenied => "authority_denied",
    AuditFindings => "audit_findings",
    NeedsAllow => "needs_allow",
    NeedsYes => "needs_yes",
    NeedsFlag => "needs_flag",
    TrustedAuthorRequired => "trusted_author_required",
    DecisionInputRequired => "decision_input_required",
    InputRequired => "input_required",
    RegistryCooldown => "registry_cooldown",
    PartialPublication => "partial_publication",
    PublicationRolledBack => "publication_rolled_back",
    // Data / config (.hcfg)
    DataInvalid => "data_invalid",
    DataIncomplete => "data_incomplete",
    DataRootUnresolved => "data_root_unresolved",
    DataSchemaUnavailable => "data_schema_unavailable",
    // Registry
    RegistryAuthority => "registry_authority",
    RegistryRole => "registry_role",
    RegistryNoOwner => "registry_no_owner",
    RegistryOwnerMustBeKey => "registry_owner_must_be_key",
    RegistryStaleGeneration => "registry_stale_generation",
    RegistryLabelConflict => "registry_label_conflict",
    RegistryPredecessor => "registry_predecessor",
    RegistryQuota => "registry_quota",
    RegistryTokenReused => "registry_token_reused",
    RegistryEnrollmentRefused => "registry_enrollment_refused",
    RegistryDenied => "registry_denied",
    RegistryInvalid => "registry_invalid",
    RegistryCheckFailed => "registry_check_failed",
    RegistryTooLarge => "registry_too_large",
    RegistryMinHirsel => "registry_min_hirsel",
    RegistryBusy => "registry_busy",
    RegistryRateLimited => "registry_rate_limited",
    RegistryForgeUnavailable => "registry_forge_unavailable",
    RegistryTrust => "registry_trust",
    RegistryPendingProof => "registry_pending_proof",
    RegistryRecoveryOnDisk => "registry_recovery_on_disk",
    RegistryLoginKeyProof => "registry_login_key_proof",
    RegistryClassicalOwner => "registry_classical_owner",
    // Operator / host / store / dev / toolchain / CLI
    InvalidInput => "invalid_input",
    InvalidName => "invalid_name",
    UnsupportedEnvelopeVersion => "unsupported_envelope_version",
    Unavailable => "unavailable",
    ObjectStoreUnavailable => "object_store_unavailable",
    Busy => "busy",
    Conflict => "conflict",
    Denied => "denied",
    Held => "held",
    Full => "full",
    Exhausted => "exhausted",
    Interrupted => "interrupted",
    Deadline => "deadline",
    CursorGap => "cursor_gap",
    Superseded => "superseded",
    EditFailed => "edit_failed",
    InstallRefused => "install_refused",
    DevFailed => "dev_failed",
    UnknownCheckpoint => "unknown_checkpoint",
    Stopping => "stopping",
    Pending => "pending",
    NotServing => "not_serving",
    NoStore => "no_store",
    NoArchive => "no_archive",
    VerdictMissing => "verdict_missing",
    NoWindow => "no_window",
    RecipeNotLocal => "recipe_not_local",
    InvalidReply => "invalid_reply",
    FrameTooLarge => "frame_too_large",
    IntegrityFailure => "integrity_failure",
    StaleInstall => "stale_install",
    ExternallyManaged => "externally_managed",
    UnownedPrefix => "unowned_prefix",
    UnsupportedHost => "unsupported_host",
    SmokeFailed => "smoke_failed",
    NoSpace => "no_space",
    Filesystem => "filesystem",
    ReleaseMissing => "release_missing",
    UpgradeAvailable => "upgrade_available",
    UnsupportedInlineToolchain => "unsupported_inline_toolchain",
    ArchiveRejected => "archive_rejected",
    MissingFile => "missing_file",
    Protocol => "protocol",
    UnknownRequest => "unknown_request",
    UnknownGroup => "unknown_group",
    UnknownActivation => "unknown_activation",
    InvalidRetention => "invalid_retention",
    RegistrationMismatch => "registration_mismatch",
    BucketRequired => "bucket_required",
    LifecycleUnknown => "lifecycle_unknown",
    LifecycleMatch => "lifecycle_match",
    LifecycleDenied => "lifecycle_denied",
    LifecycleOwnerMissing => "lifecycle_owner_missing",
    LifecycleOwnerUnexpected => "lifecycle_owner_unexpected",
    Unassembled => "unassembled",
    Store => "store",
    Uncompiled => "uncompiled",
    NotInstalledAfterRecovery => "not_installed_after_recovery",
    Red => "red",
    Unproved => "unproved",
    Unready => "unready",
    Failed => "failed",
    Internal => "internal",
}

impl std::fmt::Display for RefusalCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
