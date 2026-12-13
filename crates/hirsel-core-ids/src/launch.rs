use sha2::{Digest, Sha256};
use std::{
    fmt,
    fs::File,
    io::{self, Read},
    path::Path,
};

#[cfg(target_os = "linux")]
use std::sync::{Arc, LazyLock};

pub const DEFAULT_N_PLACE: u64 = 16 * 1024 * 1024;
pub const HUB_PLACES_RIGHT: u64 = 10;
pub const PLACES_ENABLED_RIGHT: u64 = 11;
pub const LIFECYCLE_CLOCK_EPOCH: u64 = 12;
pub const CHECKPOINT_SIGNER_RIGHT: u64 = 13;
pub const FORK_PLACE_RIGHT: u64 = 14;
pub const FORK_CODE_RIGHT: u64 = 15;
pub const FORK_TRANSFER_PLACE_RIGHT: u64 = 16;
pub const FORK_TRANSFER_CODE_RIGHT: u64 = 17;
pub const DESCRIBE_VERSION: u32 = 13;
pub const MAX_SIZING_DECLARATION: usize = 1 << 20;
pub const MAX_SIZING_EVIDENCE: usize = 2 << 20;
pub const SIZING_DECLARATION_VERSION: u32 = 1;

#[derive(Debug)]
pub struct UnsupportedDescribeVersion(pub u32, pub u32);

impl fmt::Display for UnsupportedDescribeVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UnsupportedDescribeVersion({}, {})", self.0, self.1)
    }
}

impl std::error::Error for UnsupportedDescribeVersion {}

pub fn check_describe_version(found: u32) -> Result<(), UnsupportedDescribeVersion> {
    if found == DESCRIBE_VERSION {
        Ok(())
    } else {
        Err(UnsupportedDescribeVersion(found, DESCRIBE_VERSION))
    }
}

pub const MAX_MOVE_ENVELOPE: usize = 4096;
pub const LAUNCH_IMAGE_ENV: &str = "HIRSEL_LAUNCH_IMAGE";
pub const COMPILER_WORKER_ENV: &str = "HIRSEL_LAUNCH_COMPILER";
pub const PLACES_ENV: &str = "HIRSEL_PLACES";
pub mod exchange;
pub const ASSETS_ENV: &str = "HIRSEL_ASSETS";
pub const STORE_ENV: &str = "HIRSEL_STORE";
pub const RETENTION_ENV: &str = "HIRSEL_RETENTION";
/// High bit of a Places requirement ordinal in the private launch ABI.
pub const CALLED_PLACES: u64 = 1 << 63;
pub const RETENTION_FD: i32 = 15;
pub const HUB_BINDINGS_ENV: &str = "HIRSEL_HUB_BINDINGS";
pub const HUB_BINDINGS_FD: i32 = 16;
pub const HANDOVER_FD: i32 = 18;
pub const HANDOVER_ENV: &str = "HIRSEL_HANDOVER";
pub const MAX_HUB_BINDINGS: u64 = 1 << 20;
pub const MAX_RETENTION_DELIVERY: u64 = 16 << 20;
macro_rules! grant_kinds {
    ($($kind:ident),+) => {
        pub const GRANT_NAMES: [&str; GrantKind::KINDS.len()] = [$(stringify!($kind)),+];

/// Discriminants are the runtime ABI bytes.
        #[derive(
            Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
        )]
        /// Discriminants are the runtime ABI bytes.
        #[repr(u8)]
        pub enum GrantKind {
            $($kind),+
        }

        impl GrantKind {
            const KINDS: &'static [Self] = &[$(Self::$kind),+];
        }
    };
}

include!(concat!(env!("OUT_DIR"), "/grant_kinds.rs"));

mod installed;
pub use installed::{
    INSTALLED_DIR_MARKER, installed_dir_path, installed_dir_slot, installed_path_problem,
    read_only_grant_display,
};
mod isolation;
pub use isolation::{Isolation, IsolationRule};

impl GrantKind {
    pub const MASKED: [Self; 12] = [
        Self::Net,
        Self::Clock,
        Self::Random,
        Self::Stdout,
        Self::Stderr,
        Self::Stdin,
        Self::Env,
        Self::Process,
        Self::Tasks,
        Self::Compiler,
        Self::Telemetry,
        Self::Handover,
    ];

    pub fn from_tag(tag: u8) -> Option<Self> {
        Self::KINDS.get(usize::from(tag)).copied()
    }

    pub const fn bit(self) -> u64 {
        1 << self as u8
    }
}

pub const TEST_SCHEDULE_ENV: &str = "HIRSEL_TEST_SCHEDULE_V1";
pub const TEST_SIM_SKEW_ENV: &str = "HIRSEL_TEST_SIM_SKEW";
pub const TEST_SIM_STRATEGY_ENV: &str = "HIRSEL_TEST_SIM_STRATEGY";
pub const TEST_SIM_CAPTURE_ENV: &str = "HIRSEL_TEST_SIM_CAPTURE";
pub const TEST_SIM_SCRIPT_ENV: &str = "HIRSEL_TEST_SIM_SCRIPT";
pub const TEST_MANIFEST_GRANTS_ENV: &str = "HIRSEL_TEST_MANIFEST_GRANTS";
pub const TEST_ADMISSION_REPORT_ENV: &str = "HIRSEL_TEST_ADMISSION_REPORT_V1";
pub const TEST_ADMISSION_ORDINAL_ENV: &str = "HIRSEL_TEST_ADMISSION_ORDINAL_V1";
pub const TEST_IO_REPORT_ENV: &str = "HIRSEL_TEST_IO_REPORT_V1";
pub const TEST_IO_ORDINAL_ENV: &str = "HIRSEL_TEST_IO_ORDINAL_V1";

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum TestSweep {
    Admission,
    Io,
}

impl TestSweep {
    pub fn name(self) -> &'static str {
        match self {
            Self::Admission => "admission",
            Self::Io => "io",
        }
    }

    pub fn environment(self) -> [&'static str; 2] {
        match self {
            Self::Admission => [TEST_ADMISSION_REPORT_ENV, TEST_ADMISSION_ORDINAL_ENV],
            Self::Io => [TEST_IO_REPORT_ENV, TEST_IO_ORDINAL_ENV],
        }
    }
}
/// NUL marks an inherited descriptor slot; host paths never contain NUL.
pub const INHERITED_SLOT: &str = "\0";
pub const READ_ONLY_DIR_PREFIX: &str = "\0ro:";
pub const SIM_DIR_SLOT: &str = "\0sim-dir";
pub const SIM_FS_SLOT: &str = "\0sim-fs";

pub fn read_only_dir_slot(path: &str) -> Result<String, &'static str> {
    if path.is_empty() || path.contains('\0') {
        return Err("ReadOnlyDir requires a nonempty path without NUL");
    }
    Ok(format!("{READ_ONLY_DIR_PREFIX}{path}"))
}

pub fn read_only_dir_path(slot: &str) -> Option<&str> {
    slot.strip_prefix(READ_ONLY_DIR_PREFIX)
}

pub const XDG_FORMS: [(&str, &str, &str); 4] = [
    ("xdg-config", "XDG_CONFIG_HOME", ".config"),
    ("xdg-cache", "XDG_CACHE_HOME", ".cache"),
    ("xdg-data", "XDG_DATA_HOME", ".local/share"),
    ("xdg-state", "XDG_STATE_HOME", ".local/state"),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Xdg<'a> {
    pub form: usize,
    pub app: &'a str,
}

impl Xdg<'_> {
    pub fn slot(&self) -> String {
        format!("\0{}:{}", XDG_FORMS[self.form].0, self.app)
    }
}

impl fmt::Display for Xdg<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", XDG_FORMS[self.form].0, self.app)
    }
}

pub fn valid_app(app: &str) -> bool {
    let bytes = app.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn valid_pool_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

pub fn dir_slot(text: &str) -> Result<String, String> {
    if text.is_empty() || text.contains('\0') {
        return Err("--dir requires a nonempty path without NUL".into());
    }
    for (form, (name, ..)) in XDG_FORMS.iter().enumerate() {
        if let Some(app) = text
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix(':'))
        {
            if !valid_app(app) {
                return Err(format!(
                    "--dir {text:?}: the application name must match [A-Za-z0-9][A-Za-z0-9._-]{{0,63}} (a directory with this name is written ./{text})"
                ));
            }
            return Ok(Xdg { form, app }.slot());
        }
    }
    Ok(text.to_owned())
}

pub fn xdg_slot(slot: &[u8]) -> Option<Result<Xdg<'_>, ()>> {
    let tagged = slot.strip_prefix(b"\0").filter(|rest| !rest.is_empty())?;
    let parsed = std::str::from_utf8(tagged).ok().and_then(|text| {
        let (name, app) = text.split_once(':')?;
        let form = XDG_FORMS.iter().position(|(n, ..)| *n == name)?;
        valid_app(app).then_some(Xdg { form, app })
    });
    Some(parsed.ok_or(()))
}

pub fn dir_display(slot: &str) -> std::borrow::Cow<'_, str> {
    match xdg_slot(slot.as_bytes()) {
        Some(Ok(xdg)) => xdg.to_string().into(),
        _ if slot == SIM_DIR_SLOT => "SimDir".into(),
        _ if slot == SIM_FS_SLOT => "SimFs".into(),
        _ => slot.into(),
    }
}

pub fn path_grant_refusal(
    grant: &str,
    path: &Path,
    base: &Path,
    reason: impl fmt::Display,
) -> String {
    if path.is_absolute() {
        format!("{grant} `{}`: {reason}", path.display())
    } else {
        let resolved = match std::path::absolute(base.join(path)) {
            Ok(path) => path.display().to_string(),
            Err(error) => format!("absolute path unavailable: {error}"),
        };
        format!("{grant} `{}` ({resolved}): {reason}", path.display())
    }
}

pub const FRONT_SESSION_FD: i32 = 7;

pub const TELEMETRY_SINK_ENV: &str = "HIRSEL_TELEMETRY_SINK";
pub const TELEMETRY_SINK_FD: i32 = 5;
/// Ingress reserves fds 3..=8 for rights, control, HTTPS, HTTP, QUIC and secret rights.
pub const INGRESS_TELEMETRY_SINK_FD: i32 = 9;

/// Fds 3..=7 belong to the launcher; directory slots precede Exec workdirs, including path-sealed slots.
pub const FIRST_INHERITED_FD: i32 = 8;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Executable {
    Digest([u8; 32]),
    Unavailable(String),
}

pub const DEFERRED_NATIVE_DIGEST: bool = cfg!(target_os = "linux");

#[cfg(target_os = "linux")]
type LazyExecutable = LazyLock<Executable, Box<dyn FnOnce() -> Executable + Send>>;

#[cfg(target_os = "linux")]
#[derive(Clone)]
struct DeferredDigest {
    digest: Arc<LazyExecutable>,
    offload: Option<fn(Box<dyn FnOnce() + Send>)>,
}

#[cfg(target_os = "linux")]
impl DeferredDigest {
    fn executable(&self) -> &Executable {
        if let Some(executable) = LazyLock::get(&self.digest) {
            return executable;
        }
        if let Some(offload) = self.offload {
            let digest = Arc::clone(&self.digest);
            offload(Box::new(move || {
                let _ = LazyLock::force(&digest);
            }));
        }
        LazyLock::force(&self.digest)
    }

    fn is_resolved(&self) -> bool {
        LazyLock::get(&self.digest).is_some()
    }
}

#[derive(Clone)]
enum Image {
    Ready(Executable),
    #[cfg(target_os = "linux")]
    Deferred(DeferredDigest),
}

impl Image {
    fn executable(&self) -> &Executable {
        match self {
            Self::Ready(executable) => executable,
            #[cfg(target_os = "linux")]
            Self::Deferred(deferred) => deferred.executable(),
        }
    }

    fn is_resolved(&self) -> bool {
        match self {
            Self::Ready(_) => true,
            #[cfg(target_os = "linux")]
            Self::Deferred(deferred) => deferred.is_resolved(),
        }
    }
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.executable().fmt(f)
    }
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.executable() == other.executable()
    }
}

impl Eq for Image {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Metadata {
    pub foreign: crate::foreign_settings::ForeignSettings,
    executable: Image,
    target: String,
    n_place: u64,
    n_place_explicit: bool,
    revision: Option<[u8; 32]>,
    describe: bool,
    wake: bool,
    serving_generation: u64,
    asset_generation: Option<[u8; 32]>,
    idle_ms: u64,
    store_id: Option<(u64, u64)>,
    preview: Option<Vec<u8>>,
    preparing: Option<([u8; 16], [u8; 32], Vec<u8>)>,
    install_child: Option<u64>,
    install_predecessor: Option<[u8; 32]>,
    witness: Option<u64>,
    move_envelope: Vec<u8>,
    retention: Vec<u8>,
    seated: bool,
    /// Launch word 20: 0 serve, 1 dry-run, 2 verify, 3 repair, 4 store snapshot, 5 release snapshot, 6 rehearse.
    store_op: u8,
    embed_input_bytes: Option<u64>,
    has_places: bool,
    classes: Vec<LaunchClass>,
    pub source_window: exchange::SourceWindow,
    hub_bindings: Vec<u8>,
    caller_birth: Option<String>,
    cores: u32,
}

mod embedded;
mod serving;
mod slot_binding;
pub use slot_binding::SlotBinding;

#[path = "launch_class.rs"]
mod launch_class;
pub use launch_class::{LaunchClass, LaunchRoom};
#[path = "launch_hub.rs"]
mod launch_hub;
pub use launch_hub::{
    HubBinding, HubBindings, HubClassScope, HubEndpoint, HubEntryBinding, valid_hub_entry,
};

impl Metadata {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn native(target: &str, n_place: u64, describe: bool) -> Self {
        let file = running_image();
        #[cfg(target_os = "linux")]
        if let Ok(file) = &file
            && let Some(image) = MappedImage::new(file)
        {
            let digest: LazyExecutable =
                LazyLock::new(Box::new(move || Executable::Digest(image.digest())));
            return Self::with_image(
                Image::Deferred(DeferredDigest {
                    digest: Arc::new(digest),
                    offload: None,
                }),
                target,
                n_place,
                describe,
            );
        }
        Self::with_image(Image::Ready(read_digest(file)), target, n_place, describe)
    }

    /// Runs the deferred executable digest on a host stack instead of a fiber stack.
    pub fn with_digest_offload(mut self, offload: fn(Box<dyn FnOnce() + Send>)) -> Self {
        #[cfg(target_os = "linux")]
        if let Image::Deferred(deferred) = &mut self.executable {
            deferred.offload = Some(offload);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = offload;
        self
    }

    pub fn digest_resolved(&self) -> bool {
        self.executable.is_resolved()
    }

    pub fn artifact(path: &Path, target: &str, n_place: u64, describe: bool) -> Self {
        let executable = read_digest(File::open(path));
        Self::with_image(Image::Ready(executable), target, n_place, describe)
    }

    fn with_image(executable: Image, target: &str, n_place: u64, describe: bool) -> Self {
        Self {
            executable,
            foreign: Default::default(),
            target: target.into(),
            n_place,
            n_place_explicit: false,
            revision: None,
            describe,
            wake: false,
            serving_generation: 1,
            asset_generation: None,
            idle_ms: 0,
            store_id: None,
            preview: None,
            preparing: None,
            install_child: None,
            install_predecessor: None,
            witness: None,
            move_envelope: Vec::new(),
            retention: Vec::new(),
            seated: false,
            store_op: 0,
            embed_input_bytes: None,
            has_places: false,
            classes: Vec::new(),
            source_window: exchange::SourceWindow::DEFAULT,
            hub_bindings: Vec::new(),
            caller_birth: None,
            cores: 0,
        }
    }

    pub fn loaded(image: &[u8], target: &str, n_place: u64, describe: bool) -> Self {
        Self::embedded(Some(hash_bytes(image)), target, n_place, describe)
    }

    pub fn embedded(digest: Option<[u8; 32]>, target: &str, n_place: u64, describe: bool) -> Self {
        let executable = digest
            .map(Executable::Digest)
            .unwrap_or_else(|| Executable::Unavailable("no executable image supplied".into()));
        Self::with_image(Image::Ready(executable), target, n_place, describe)
    }

    pub fn source(target: &str, n_place: u64, describe: bool) -> Self {
        Self::embedded(None, target, n_place, describe)
    }

    pub fn digest(&self) -> &[u8] {
        match self.executable.executable() {
            Executable::Digest(bytes) => bytes,
            Executable::Unavailable(_) => &[],
        }
    }
    pub fn unavailable(&self) -> Option<&str> {
        match self.executable.executable() {
            Executable::Digest(_) => None,
            Executable::Unavailable(reason) => Some(reason),
        }
    }
    pub fn target(&self) -> &str {
        &self.target
    }
    pub fn n_place(&self) -> u64 {
        self.n_place
    }
    pub fn n_place_explicit(&self) -> bool {
        self.n_place_explicit
    }

    pub fn with_launch_identity(
        mut self,
        revision: Option<[u8; 32]>,
        n_place_explicit: bool,
    ) -> Self {
        self.revision = revision;
        self.n_place_explicit = n_place_explicit;
        self
    }

    pub fn revision(&self) -> Option<[u8; 32]> {
        self.revision
    }

    pub fn is_describe(&self) -> bool {
        self.describe
    }

    #[inline(always)]
    pub fn describe(&self) -> bool {
        self.describe
    }
    pub fn is_wake(&self) -> bool {
        self.wake
    }

    pub fn idle_ms(&self) -> u64 {
        self.idle_ms
    }

    pub fn with_wake(mut self, idle_ms: u64) -> Self {
        self.wake = true;
        self.idle_ms = idle_ms;
        self
    }

    pub fn serving_generation(&self) -> u64 {
        self.serving_generation
    }

    pub fn with_serving_generation(mut self, generation: u64) -> Self {
        self.serving_generation = generation;
        self
    }

    pub fn with_asset_generation(mut self, generation: Option<[u8; 32]>) -> Self {
        self.asset_generation = generation;
        self
    }

    pub fn store_id(&self) -> Option<(u64, u64)> {
        self.store_id
    }

    pub fn with_store_id(mut self, store_id: Option<(u64, u64)>) -> Self {
        self.store_id = store_id;
        self
    }

    pub fn with_preview(mut self, old: Vec<u8>) -> Self {
        self.preview = Some(old);
        self
    }
    pub fn with_prepare(mut self, attempt: [u8; 16], digest: [u8; 32], fates: Vec<u8>) -> Self {
        self.preparing = Some((attempt, digest, fates));
        self
    }

    pub fn with_install_child(mut self, activation: u64) -> Self {
        self.install_child = Some(activation);
        self
    }

    pub fn with_install_predecessor(mut self, digest: [u8; 32]) -> Self {
        self.install_predecessor = Some(digest);
        self
    }

    pub fn with_store_op(mut self, op: u8) -> Self {
        self.store_op = op;
        self
    }

    pub fn with_witness(mut self, witness: Option<u64>) -> Self {
        self.witness = witness;
        self
    }

    pub fn witness(&self) -> Option<u64> {
        self.witness
    }

    pub fn with_move_envelope(mut self, envelope: Vec<u8>) -> Self {
        self.move_envelope = envelope;
        self
    }

    pub fn with_retention(mut self, delivery: Vec<u8>) -> Self {
        self.retention = delivery;
        self
    }

    pub fn set_seated(&mut self, seated: bool) {
        self.seated = seated;
    }

    pub fn set_has_places(&mut self, has_places: bool) {
        self.has_places = has_places;
    }

    pub fn has_places(&self) -> bool {
        self.has_places
    }

    pub fn cores(&self) -> u32 {
        self.cores
    }

    pub fn with_cores(mut self, cores: u32) -> Self {
        self.cores = cores;
        self
    }

    pub fn prepare_fields(&self) -> Option<Vec<u8>> {
        let (attempt, expected, fates) = self.preparing.as_ref()?;
        let revision = self.revision.as_ref()?;
        let digest = self.digest();
        if digest != expected || !self.n_place_explicit {
            return None;
        }
        let mut out = self.n_place.to_le_bytes().to_vec();
        for field in [
            revision.as_slice(),
            digest,
            self.target.as_bytes(),
            attempt,
            fates,
        ] {
            out.extend_from_slice(&u32::try_from(field.len()).ok()?.to_le_bytes());
            out.extend_from_slice(field);
        }
        Some(out)
    }

    pub fn word(&self, field: u64, index: u64) -> u64 {
        let byte = |bytes: &[u8]| {
            usize::try_from(index)
                .ok()
                .and_then(|i| bytes.get(i))
                .copied()
                .map(u64::from)
                .unwrap_or(0)
        };
        match field {
            0 => self.n_place,
            1 => self.digest().len() as u64,
            2 => byte(self.digest()),
            3 => self.target.len() as u64,
            4 => byte(self.target.as_bytes()),
            5 => u64::from(self.describe()),
            6 => u64::from(self.preview.is_some()),
            7 => self.preview.as_ref().map_or(0, |old| old.len() as u64),
            8 => self.preview.as_deref().map_or(0, byte),
            9 => u64::from(self.preparing.is_some()),
            10 => self
                .preparing
                .as_ref()
                .map_or(0, |(attempt, _, _)| byte(attempt)),
            11 => self
                .preparing
                .as_ref()
                .map_or(0, |(_, digest, _)| byte(digest)),
            12 => u64::from(self.wake),
            13 => self.idle_ms,
            14 => match (self.store_id, index) {
                (Some(_), 0) => 1,
                (Some((hi, _)), 1) => hi,
                (Some((_, lo)), 2) => lo,
                _ => 0,
            },
            15 => match (self.install_child, index) {
                (Some(_), 0) => 1,
                (Some(activation), 1) => activation,
                _ => 0,
            },
            16 => u64::from(self.n_place_explicit),
            17 => self
                .revision
                .as_ref()
                .map_or(0, |revision| revision.len() as u64),
            18 => self.revision.as_ref().map_or(0, |revision| byte(revision)),
            19 => self.witness.unwrap_or(0),
            20 => u64::from(self.store_op),
            21 => self.install_predecessor.as_ref().map_or(0, |_| 32),
            22 => self
                .install_predecessor
                .as_ref()
                .map_or(0, |digest| byte(digest)),
            23 => self
                .preparing
                .as_ref()
                .map_or(0, |(_, _, fates)| fates.len() as u64),
            24 => self
                .preparing
                .as_ref()
                .map_or(0, |(_, _, fates)| byte(fates)),
            25 => self.move_envelope.len() as u64,
            26 => byte(&self.move_envelope),
            28 => u64::from(self.is_embedded()),
            29 => u64::from(self.has_places),
            30 => self.retention.len() as u64,
            31 => byte(&self.retention),
            32 => self.embed_input_bytes.unwrap_or(0),
            33 => self.asset_generation.as_ref().map_or(0, |_| 32),
            34 => self
                .asset_generation
                .as_ref()
                .map_or(0, |digest| byte(digest)),
            _ => 0,
        }
    }
}

#[cold]
/// On macOS, verifies the opened `_NSGetExecutablePath` matches the running text vnode so a renamed file is refused.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn running_image() -> io::Result<File> {
    #[cfg(target_os = "linux")]
    return File::open("/proc/self/exe");
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        let file = std::env::current_exe().and_then(File::open)?;
        let opened = file.metadata()?;
        if (opened.dev() as u32, opened.ino()) != darwin_text_vnode()? {
            return Err(io::Error::other(
                "the file at the start path is not the running image",
            ));
        }
        Ok(file)
    }
}

#[cfg(target_os = "macos")]
fn darwin_text_vnode() -> io::Result<(u32, u64)> {
    /// `struct proc_regionwithpathinfo` (`<sys/proc_info.h>`).
    #[repr(C)]
    struct Region {
        head: [u64; 10],
        address: u64,
        size: u64,
        vnode: libc::vnode_info_path,
    }
    const _: () = assert!(size_of::<Region>() == 1272);
    const PROC_PIDREGIONPATHINFO: libc::c_int = 8;
    let text = darwin_text_vnode as usize as u64;
    let mut region = std::mem::MaybeUninit::<Region>::zeroed();
    // SAFETY: the kernel writes at most the given size into the region record.
    let written = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            PROC_PIDREGIONPATHINFO,
            text,
            region.as_mut_ptr().cast(),
            size_of::<Region>() as libc::c_int,
        )
    };
    if written != size_of::<Region>() as libc::c_int {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: zeroed, then filled by the kernel; every field is plain data.
    let region = unsafe { region.assume_init() };
    if !(region.address..region.address.saturating_add(region.size)).contains(&text) {
        return Err(io::Error::other("no mapped region holds the running code"));
    }
    let stat = &region.vnode.vip_vi.vi_stat;
    Ok((stat.vst_dev, stat.vst_ino))
}

fn read_digest(image: io::Result<File>) -> Executable {
    match image.and_then(hash) {
        Ok(digest) => Executable::Digest(digest),
        Err(error) => Executable::Unavailable(error.to_string()),
    }
}

fn hash(mut image: File) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut scratch = [0; 8192];
    loop {
        let count = image.read(&mut scratch)?;
        if count == 0 {
            return Ok(finish_hash(hash));
        }
        hash.update(&scratch[..count]);
    }
}

fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(bytes);
    finish_hash(hash)
}

#[inline(never)]
fn finish_hash(hash: Sha256) -> [u8; 32] {
    hash.finalize().into()
}

// Capture the executable while it is still the launch image. The read-only
// mapping pins the inode without consuming a descriptor for the whole run.
#[cfg(target_os = "linux")]
struct MappedImage(std::ptr::NonNull<[u8]>);

// SAFETY: Linux denies writes to the running executable. The private mapping
// has one owner and can be hashed and unmapped on the first reader's thread.
#[cfg(target_os = "linux")]
unsafe impl Send for MappedImage {}

#[cfg(target_os = "linux")]
impl MappedImage {
    fn new(file: &File) -> Option<Self> {
        use std::{os::fd::AsRawFd, ptr::NonNull};

        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        if len == 0 || len > isize::MAX as usize {
            return None;
        }
        // SAFETY: this file is the executing image, and a successful mapping
        // owns a private, read-only range of its complete reported length.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return None;
        }
        let base = NonNull::new(ptr.cast::<u8>())?;
        Some(Self(NonNull::slice_from_raw_parts(base, len)))
    }

    /// Hashes one window at a time and advises pages away to keep peak RSS bounded.
    fn digest(&self) -> [u8; 32] {
        const WINDOW: usize = 1 << 20;
        let mut hash = Sha256::new();
        // SAFETY: the image remains mapped for this owner's lifetime.
        let bytes = unsafe { self.0.as_ref() };
        for window in bytes.chunks(WINDOW) {
            hash.update(window);
            // SAFETY: this owner's private read-only mapping; the window is
            // page aligned and nothing reads it again, and a later read would
            // only fault the same file bytes back in.
            unsafe {
                libc::madvise(
                    window.as_ptr().cast_mut().cast(),
                    window.len(),
                    libc::MADV_DONTNEED,
                )
            };
        }
        finish_hash(hash)
    }
}

#[cfg(target_os = "linux")]
impl Drop for MappedImage {
    fn drop(&mut self) {
        // SAFETY: this owner releases its mapping exactly once.
        unsafe { libc::munmap(self.0.cast().as_ptr(), self.0.len()) };
    }
}

#[cfg(test)]
mod tests;
