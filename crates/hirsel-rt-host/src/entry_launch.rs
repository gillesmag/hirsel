//! Options read before the first program argument.
use super::startup::LauncherService;
use super::{Metadata, OsConfig, OsStr, OsStrExt, OwnedFd, Path, StartupError, bytes, io};
use crate::host::front_rights::FrontRights;
use hirsel_core_ids::launch::GrantKind;

/// Startup resources for one serving Execution. The scratch designation belongs
/// to the factory's capability table, which the launcher pins until the factory exits.
pub struct ServingStartup {
    pub control: std::sync::Mutex<Option<OwnedFd>>,
    pub front: std::sync::Mutex<Option<OwnedFd>>,
    pub places_local: std::sync::Mutex<Option<OwnedFd>>,
    pub places_upstream: std::sync::Mutex<Option<OwnedFd>>,
    front_rights: FrontRights,
    scratch: std::sync::atomic::AtomicU64,
    serving_fields: Box<[u8]>,
    fields_taken: std::sync::atomic::AtomicBool,
}

impl ServingStartup {
    pub fn new(
        front: std::os::unix::net::UnixStream,
        control: std::os::unix::net::UnixStream,
        scratch: std::num::NonZeroU64,
        metadata: &Metadata,
    ) -> io::Result<Self> {
        for stream in [&front, &control] {
            stream.peer_addr()?;
            stream.set_nonblocking(true)?;
        }
        Ok(Self::from_slots(
            (control.into(), Some(front.into()), None, None),
            scratch.get(),
            metadata,
        ))
    }

    /// Reached from a launch only through the directory operations table.
    pub(crate) fn from_slots(
        (control, front, places_local, places_upstream): HostStreams,
        scratch: u64,
        metadata: &Metadata,
    ) -> Self {
        let serving_fields = if front.is_some() {
            metadata.serving_fields().into_boxed_slice()
        } else {
            Box::default()
        };
        Self {
            control: Some(control).into(),
            front: front.into(),
            places_local: places_local.into(),
            places_upstream: places_upstream.into(),
            front_rights: FrontRights::from_launcher(),
            scratch: scratch.into(),
            serving_fields,
            fields_taken: false.into(),
        }
    }

    pub fn take_places_local(&self) -> Option<OwnedFd> {
        self.places_local
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    pub fn take_places_upstream(&self) -> Option<OwnedFd> {
        self.places_upstream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    pub fn take_control(&self) -> io::Result<Option<OwnedFd>> {
        let control = self
            .control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.front_rights.capture(control.as_ref())?;
        Ok(control)
    }

    /// The caller consumed an empty host frame and waited for the ancillary byte.
    pub fn receive_front(&self) -> io::Result<OwnedFd> {
        self.front_rights.receive()
    }

    /// True when this startup serves a Place through a Front (or replays one),
    /// false for a control-only prepare launch.
    pub fn serves_front(&self) -> bool {
        !self.serving_fields.is_empty()
    }

    pub fn take_serving_fields(&self) -> &[u8] {
        if self
            .fields_taken
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            &[]
        } else {
            &self.serving_fields
        }
    }

    /// Splits a local UnixStream pair for a hosted Hub with approved classes so application code
    /// talks to Runner while Runner retains the upstream launcher stream (9424 §11.3).
    pub(crate) fn split_hub_places(
        places: Option<OwnedFd>,
        describe_mode: bool,
        host_control: bool,
        host_front: bool,
        launch: &Metadata,
    ) -> io::Result<(Option<OwnedFd>, Option<OwnedFd>, Option<OwnedFd>)> {
        let Some(upstream) = places else {
            return Ok((None, None, None));
        };
        if describe_mode
            || !host_control
            || !host_front
            || launch.classes().is_empty()
            || !launch.has_places()
        {
            return Ok((Some(upstream), None, None));
        }
        let (app_end, runner_end) = std::os::unix::net::UnixStream::pair()?;
        runner_end.set_nonblocking(true)?;
        let upstream_stream = std::os::unix::net::UnixStream::from(upstream);
        upstream_stream.set_nonblocking(true)?;
        Ok((
            Some(OwnedFd::from(app_end)),
            Some(OwnedFd::from(runner_end)),
            Some(OwnedFd::from(upstream_stream)),
        ))
    }

    #[cfg(feature = "record")]
    pub fn replay(metadata: &Metadata) -> Self {
        Self {
            front: None.into(),
            places_local: None.into(),
            places_upstream: None.into(),
            front_rights: FrontRights::default(),
            control: None.into(),
            scratch: 0.into(),
            serving_fields: metadata.serving_fields().into_boxed_slice(),
            fields_taken: false.into(),
        }
    }

    /// The owner pins the configuration and its capability table through this call.
    pub unsafe fn take_scratch(&self, config: &super::Config) -> u64 {
        let slot = self.scratch.swap(0, std::sync::atomic::Ordering::AcqRel);
        let Some(index) = slot.checked_sub(1).and_then(|i| usize::try_from(i).ok()) else {
            return 0;
        };
        if index >= config.capabilities_len || slot & crate::host_file::DYNAMIC_GRANT != 0 {
            return 0;
        }
        // SAFETY: the slot is within the immutable grant table pinned by the caller.
        let grant = unsafe { &*config.capabilities.add(index) };
        if grant.is(GrantKind::Dir) && !grant.provider.is_null() {
            slot
        } else {
            0
        }
    }
}

#[derive(Clone)]
pub(super) struct LaunchOptions<'a> {
    pub(super) foreign: hirsel_core_ids::foreign_settings::ForeignSettings,
    pub(super) compiler_worker: Option<std::path::PathBuf>,
    pub(super) compiler_settings: Option<&'a Path>,
    pub(super) compiler_assignments: Vec<&'a str>,
    pub(super) n_place: u64,
    pub(super) n_place_explicit: bool,
    pub(super) describe_mode: bool,
    pub(super) preview_mode: bool,
    pub(super) wake: bool,
    pub(super) wake_phases: bool,
    pub(super) generation: Option<u64>,
    pub(super) install_child: Option<u64>,
    pub(super) move_envelope: Vec<u8>,
    pub(super) dev_store: bool,
    pub(super) dev_install: bool,
    pub(super) install_predecessor: Option<[u8; 32]>,
    pub(super) idle_ms: Option<u64>,
    pub(super) store_id: Option<(u64, u64)>,
    pub(super) witness: Option<u64>,
    pub(super) caller_birth: Option<String>,
    pub(super) classes: Vec<hirsel_core_ids::launch::LaunchClass>,
    pub(super) prefix: usize,
    pub(super) exec_approvals: Vec<&'a [u8]>,
}

pub(super) struct StoreOp<'a> {
    kind: u8,
    directory: &'a Path,
}

/// A `place` program's leading launch words: `--hirsel-prepare DIR ...` or a
/// store operation, either naming the store directory the run uses instead of
/// its granted one.
#[derive(Default)]
pub(super) struct PlaceWords<'a> {
    prepare: Option<&'a Path>,
    store_op: Option<StoreOp<'a>>,
}

impl PlaceWords<'_> {
    pub(super) fn isolated_store(&self) -> Option<&Path> {
        self.prepare
            .or(self.store_op.as_ref().map(|op| op.directory))
    }

    pub(super) fn preparing(&self) -> bool {
        self.prepare.is_some()
    }

    pub(super) fn store_op(&self) -> bool {
        self.store_op.is_some()
    }
}

/// Reads a `place` program's leading launch words. The driver links these
/// operations only into a `place` program; any other takes the words in `Args`.
pub struct PlaceOperations {
    pub(super) words: for<'b> fn(
        &LaunchOptions<'_>,
        &'b [Vec<u8>],
        usize,
    ) -> Result<PlaceWords<'b>, StartupError>,
    pub(super) configure: fn(Metadata, &PlaceWords<'_>, &[Vec<u8>]) -> io::Result<Metadata>,
    pub(super) init_wake_phases: unsafe fn(&OsConfig),
    pub(super) note_image_slot: fn(&Metadata),
}

#[unsafe(no_mangle)]
pub static hirsel_core_os_place_ops: PlaceOperations = PlaceOperations {
    words: place_words,
    configure: configure_place,
    init_wake_phases,
    note_image_slot: note_image_slot_selected,
};

fn place_words<'b>(
    options: &LaunchOptions<'_>,
    args: &'b [Vec<u8>],
    directories: usize,
) -> Result<PlaceWords<'b>, StartupError> {
    Ok(PlaceWords {
        prepare: options.prepare_path(args, directories)?,
        store_op: options.store_op_path(args, directories)?,
    })
}

/// `--hirsel-prepare DIR ATTEMPT IMAGE FATES` gives the attempt, the image
/// digest and the fates; a store operation gives its launch word 20 value.
fn configure_place(
    mut launch: Metadata,
    words: &PlaceWords<'_>,
    args: &[Vec<u8>],
) -> io::Result<Metadata> {
    if words.prepare.is_some() {
        let fates = hex_pairs(&args[4])?.collect::<io::Result<Vec<_>>>()?;
        launch = launch.with_prepare(prepare_hex(&args[2])?, prepare_hex(&args[3])?, fates);
    }
    if let Some(op) = &words.store_op {
        launch = launch.with_store_op(op.kind);
    }
    Ok(launch)
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub(super) unsafe fn parse<'a, const OUTPUT_ONLY: bool>(
    views: &'a [super::View],
    config: &OsConfig,
) -> Result<LaunchOptions<'a>, StartupError> {
    // SAFETY: the OS launch pins the bytes of every declared view.
    let argv = unsafe { super::arguments(views) };
    let image_allowance = (config.place > 1).then(|| config.place - 1);
    let mut launch_allowance = None;
    let mut describe_mode = false;
    let mut preview_mode = false;
    let mut wake = false;
    let mut wake_phases = false;
    let mut generation = None;
    let mut install_child = None;
    let mut move_envelope = None;
    let mut dev_store = false;
    let mut dev_install = false;
    let mut install_predecessor = None;
    let mut idle_ms = None;
    let mut store_id = None;
    let mut witness = None;
    let mut classes = Vec::new();
    let mut caller_birth = None;
    let mut prefix = 0;
    use hirsel_core_ids::foreign_settings::{ForeignSettings, HELPER_STACK, WASM_STACK, WIDTH};
    let mut foreign = [None; 3];
    let compiler_worker = (!OUTPUT_ONLY
        && config.grant_mask & GrantKind::Compiler.bit() != 0
        && !config.compiler_ops.is_null())
    .then(|| std::env::var_os(hirsel_core_ids::launch::COMPILER_WORKER_ENV))
    .flatten()
    .map(std::path::PathBuf::from);
    if compiler_worker
        .as_ref()
        .is_some_and(|path| !path.is_absolute())
    {
        return Err(StartupError::Malformed(
            LauncherService::Compiler,
            "HIRSEL_LAUNCH_COMPILER is not an absolute path",
        ));
    }
    let mut compiler_settings = None;
    let mut compiler_assignments = Vec::new();
    let mut exec_approvals = Vec::new();
    for argument in argv {
        if let Some(assignment) = argument.strip_prefix(b"--hirsel-set=") {
            let text = std::str::from_utf8(assignment).map_err(io::Error::other)?;
            let (key, value) = text
                .split_once('=')
                .ok_or_else(|| io::Error::other("expected qualified setting=value"))?;
            let (field, slot) = [WIDTH, HELPER_STACK, WASM_STACK]
                .into_iter()
                .zip(&mut foreign)
                .find(|(field, _)| field.key == key)
                .ok_or_else(|| io::Error::other(format!("unknown native host setting {key}")))?;
            let parsed = value
                .parse()
                .map_err(|_| io::Error::other(format!("{key} requires a u64")))?;
            if slot
                .replace(field.check(parsed).map_err(io::Error::other)?)
                .is_some()
            {
                return Err(io::Error::other(format!("repeated setting {key}")).into());
            }
        } else if let Some(path) = argument.strip_prefix(b"--hirsel-compiler-settings=") {
            let path = Path::new(OsStr::from_bytes(path));
            if compiler_worker.is_none()
                || !path.is_absolute()
                || compiler_settings.replace(path).is_some()
            {
                return Err(
                    io::Error::other("invalid settings file for compiler designation").into(),
                );
            }
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-compiler-set=") {
            if compiler_worker.is_none() {
                return Err(io::Error::other("compiler setting requires a designation").into());
            }
            compiler_assignments.push(std::str::from_utf8(value).map_err(io::Error::other)?);
        } else if let Some(approval) = argument.strip_prefix(b"--hirsel-exec=")
            && config.exec_bindings_len != 0
        {
            exec_approvals.push(approval);
        } else if argument == b"--hirsel-describe" || argument == b"--hirsel-preview" {
            if describe_mode {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            describe_mode = true;
            preview_mode = argument == b"--hirsel-preview";
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-move-envelope=") {
            if move_envelope.is_some()
                || value.len() > 2 * hirsel_core_ids::launch::MAX_MOVE_ENVELOPE
            {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            let mut digits = hex_pairs(value)?;
            move_envelope = Some(if OUTPUT_ONLY {
                digits.try_for_each(|byte| byte.map(drop))?;
                Vec::new()
            } else {
                digits.collect::<io::Result<Vec<_>>>()?
            });
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-install-child=") {
            install_child = Some(
                std::str::from_utf8(value)
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?,
            );
            prefix += 1;
            break;
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-install-predecessor=") {
            if install_predecessor.is_some() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            install_predecessor = Some(prepare_hex(value)?);
        } else if argument == b"--hirsel-dev-install" {
            dev_install = true;
            prefix += 1;
            break;
        } else if argument == b"--hirsel-dev-store" {
            dev_store = true;
            prefix += 1;
            break;
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-generation=") {
            let parsed = std::str::from_utf8(value)
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            if generation.replace(parsed).is_some() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
        } else if argument == b"--hirsel-wake" {
            if wake {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            wake = true;
        } else if argument == b"--hirsel-wake-phases" {
            if wake_phases {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            wake_phases = true;
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-idle=") {
            if idle_ms.is_some() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            let idle = std::str::from_utf8(value)
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|idle| *idle != 0)
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            idle_ms = Some(idle);
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-store-id=") {
            let parsed = std::str::from_utf8(value).ok().and_then(|value| {
                if value.len() != 32 || !value.as_bytes().iter().all(u8::is_ascii_hexdigit) {
                    return None;
                }
                let (hi, lo) = value.split_at(16);
                Some((
                    u64::from_str_radix(hi, 16).ok()?,
                    u64::from_str_radix(lo, 16).ok()?,
                ))
            });
            if store_id.is_some() || parsed.is_none() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            store_id = parsed;
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-witness=") {
            if witness.is_some() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            witness = Some(
                std::str::from_utf8(value)
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .filter(|version| *version != 0)
                    .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?,
            );
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-caller=") {
            let birth = std::str::from_utf8(value).map_err(io::Error::other)?;
            if caller_birth.replace(birth.to_owned()).is_some() {
                return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
            }
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-class=") {
            let text = std::str::from_utf8(value)
                .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
            let mut parts = text.split(':');
            let param = parts
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            let tag_hex = parts
                .next()
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            let bound = parts
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            let fence_hex = parts
                .next()
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            let key_bytes = parts
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            let seed_bytes = parts
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            let origin_hex = parts
                .next()
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            if parts.next().is_some() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            let tag: [u8; 5] = prepare_hex(tag_hex.as_bytes())?;
            let fence = hex_pairs(fence_hex.as_bytes())?.collect::<io::Result<Vec<u8>>>()?;
            let origin = hex_pairs(origin_hex.as_bytes())?.collect::<io::Result<Vec<u8>>>()?;
            let front_origin = String::from_utf8(origin)
                .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
            classes.push(hirsel_core_ids::launch::LaunchClass {
                param,
                tag,
                bound,
                fence,
                key_bytes: u64::from(key_bytes),
                seed_bytes: u64::from(seed_bytes),
                front_origin,
            });
        } else if let Some(value) = argument.strip_prefix(b"--hirsel-n-place=") {
            let bytes = std::str::from_utf8(value)
                .ok()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            if (config.place != 0 && bytes > config.root_limit)
                || launch_allowance.replace(bytes).is_some()
            {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
        } else {
            break;
        }
        prefix += 1;
    }
    if move_envelope.is_some() && !wake && install_child.is_none() && !dev_install {
        return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
    }
    let allowance = launch_allowance.or(image_allowance);
    let [width, helper_stack, wasm_stack] = foreign;
    Ok(LaunchOptions {
        foreign: ForeignSettings {
            helper_width: width.unwrap_or(WIDTH.default),
            helper_stack: helper_stack.unwrap_or(HELPER_STACK.default),
            wasm_stack: wasm_stack.unwrap_or(WASM_STACK.default),
        },
        compiler_worker,
        compiler_settings,
        compiler_assignments,
        n_place: allowance.unwrap_or(hirsel_core_ids::launch::DEFAULT_N_PLACE),
        n_place_explicit: allowance.is_some(),
        describe_mode,
        preview_mode,
        wake,
        wake_phases,
        generation,
        install_child,
        move_envelope: move_envelope.unwrap_or_default(),
        dev_store,
        dev_install,
        install_predecessor,
        idle_ms,
        store_id,
        witness,
        classes,
        caller_birth,
        prefix,
        exec_approvals,
    })
}

impl LaunchOptions<'_> {
    pub(super) fn installing(&self) -> bool {
        self.install_child.is_some() || self.install_predecessor.is_some()
    }

    /// `--hirsel-dry-run DIR` (1), `--hirsel-store-verify DIR` (2),
    /// `--hirsel-store-repair DIR` (3), `--hirsel-store-snapshot DIR` (4),
    /// `--hirsel-release-snapshot DIR` (5) or `--hirsel-snapshot-dry-run DIR` (6).
    /// The launch word 20 value and the store
    /// directory the run uses instead of its granted one. Only a `place`
    /// program (one reaching the runner) reads them; any other takes them in
    /// `Args` as written.
    fn store_op_path<'b>(
        &self,
        args: &'b [Vec<u8>],
        directories: usize,
    ) -> Result<Option<StoreOp<'b>>, StartupError> {
        let kind = match args.first().map(Vec::as_slice) {
            Some(b"--hirsel-dry-run") => 1,
            Some(b"--hirsel-store-verify") => 2,
            Some(b"--hirsel-store-repair") => 3,
            Some(b"--hirsel-store-snapshot") => 4,
            Some(b"--hirsel-release-snapshot") => 5,
            Some(b"--hirsel-snapshot-dry-run") => 6,
            _ => return Ok(None),
        };
        let path = args.get(1).map(|value| Path::new(OsStr::from_bytes(value)));
        match path {
            Some(dir)
                if dir.is_absolute()
                    && directories != 0
                    && !self.describe_mode
                    && !self.dev_store
                    && !self.wake
                    && !self.installing() =>
            {
                Ok(Some(StoreOp {
                    kind,
                    directory: dir,
                }))
            }
            _ => Err(io::Error::from_raw_os_error(libc::EINVAL).into()),
        }
    }

    /// `--hirsel-prepare DIR ...` for a `place` program.
    fn prepare_path<'b>(
        &self,
        args: &'b [Vec<u8>],
        directories: usize,
    ) -> Result<Option<&'b Path>, StartupError> {
        if !args.first().is_some_and(|arg| arg == b"--hirsel-prepare") {
            return Ok(None);
        }
        if self.describe_mode || args.len() != 5 || directories == 0 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
        }
        let dir = Path::new(OsStr::from_bytes(&args[1]));
        if !dir.is_absolute() {
            return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
        }
        Ok(Some(dir))
    }

    /// Checks the private options' combinations, `preparing` for a
    /// `--hirsel-prepare` launch.
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub(super) fn check(&self, preparing: bool, directories: usize) -> Result<(), StartupError> {
        let installing = self.installing();
        if (self.wake && (self.describe_mode || preparing || installing))
            || (installing && (self.describe_mode || preparing))
            || (!self.wake && (self.idle_ms.is_some() || self.witness.is_some()))
            || (self.store_id.is_some() && (self.describe_mode || preparing))
            || (self.install_predecessor.is_some()
                && (self.store_id.is_none()
                    || !(self.dev_store || self.dev_install || self.install_child.is_some())))
            || (self.dev_install && self.install_predecessor.is_none())
            || (self.dev_store
                && (self.wake || self.describe_mode || preparing || directories == 0))
        {
            return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
        }
        Ok(())
    }
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub fn prepare_hex<const N: usize>(text: &[u8]) -> io::Result<[u8; N]> {
    if text.len() != 2 * N {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let mut out = [0u8; N];
    for (slot, byte) in out.iter_mut().zip(hex_pairs(text)?) {
        *slot = byte?;
    }
    Ok(out)
}

use crate::host::resolver::Resolver;

pub(super) type HostStreams = (OwnedFd, Option<OwnedFd>, Option<OwnedFd>, Option<OwnedFd>);

pub(crate) struct LaunchChannels {
    pub(super) resolver: Resolver,
    pub(super) control: Option<OwnedFd>,
    pub(super) front: Option<OwnedFd>,
}

pub(crate) fn receive_resolver_launch(preparing: bool) -> Result<LaunchChannels, StartupError> {
    let resolver = Resolver::receive(super::startup::take_inherited)
        .map_err(|detail| StartupError::Malformed(LauncherService::Resolver, detail))?;
    let (control, front) = receive_host_control(preparing, || match resolver.lifecycle() {
        Some(stream) => Ok(stream?.into()),
        None => connected_stream(4),
    })?;
    Ok(LaunchChannels {
        resolver,
        control,
        front,
    })
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub(super) fn receive_plain_launch(preparing: bool) -> Result<LaunchChannels, StartupError> {
    let (control, front) = receive_host_control(preparing, || connected_stream(4))?;
    Ok(LaunchChannels {
        resolver: Resolver::without_channel()
            .map_err(|detail| StartupError::Malformed(LauncherService::Resolver, detail))?,
        control,
        front,
    })
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
fn receive_host_control(
    preparing: bool,
    receive_control: impl FnOnce() -> io::Result<OwnedFd>,
) -> io::Result<(Option<OwnedFd>, Option<OwnedFd>)> {
    // SAFETY: process startup is single-threaded before any worker spawns.
    let control = unsafe { libc::getenv(c"HIRSEL_CONTROL_FD".as_ptr()) };
    if control.is_null() {
        return Ok((None, None));
    }
    // SAFETY: `getenv` returned a valid NUL-terminated string during single-threaded startup.
    let valid = unsafe {
        *control == b'4' as libc::c_char
            && *control.add(1) == 0
            && !libc::getenv(c"HIRSEL_HOST_PID".as_ptr()).is_null()
    };
    if !valid {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let control = receive_control()?;
    let front = if preparing {
        None
    } else {
        Some(connected_stream(hirsel_core_ids::launch::FRONT_SESSION_FD)?)
    };
    Ok((Some(control), front))
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
fn connected_stream(slot: i32) -> io::Result<OwnedFd> {
    let fd = super::startup::take_inherited(slot)?;
    // SAFETY: the launcher transfers this slot. The option and address outputs are writable.
    unsafe {
        let mut peer: libc::sockaddr_storage = std::mem::zeroed();
        let mut len = std::mem::size_of_val(&peer) as libc::socklen_t;
        let mut kind = 0i32;
        let mut kind_len = std::mem::size_of_val(&kind) as libc::socklen_t;
        let flags = if libc::getpeername(slot, (&raw mut peer).cast(), &mut len) < 0
            || libc::getsockopt(
                slot,
                libc::SOL_SOCKET,
                libc::SO_TYPE,
                (&raw mut kind).cast(),
                &mut kind_len,
            ) < 0
        {
            -1
        } else if i32::from(peer.ss_family) != libc::AF_UNIX || kind != libc::SOCK_STREAM {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        } else {
            libc::fcntl(slot, libc::F_GETFL)
        };
        if flags < 0 || libc::fcntl(slot, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(fd)
}

/// Hex of any even length, as the prepare launch passes its fates.
#[cfg_attr(hirsel_runtime_size, optimize(size))]
fn hex_pairs(text: &[u8]) -> io::Result<impl Iterator<Item = io::Result<u8>>> {
    let invalid = || io::Error::from_raw_os_error(libc::EINVAL);
    if text.len() % 2 != 0 {
        return Err(invalid());
    }
    let digit = move |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(invalid()),
    };
    Ok(text
        .chunks_exact(2)
        .map(move |pair| Ok(digit(pair[0])? * 16 + digit(pair[1])?)))
}

pub(super) unsafe fn load_env(
    input: &OsConfig,
    describe_mode: bool,
) -> Result<Option<crate::env::Binding>, StartupError> {
    // SAFETY: the launcher pins the pattern and Secret source tables.
    unsafe {
        let patterns = std::str::from_utf8(bytes(input.env_patterns))
            .ok()
            .and_then(hirsel_core_net::EnvPatterns::parse)
            .ok_or(StartupError::EnvPatterns)?;
        for i in 0..input.secret_grants_len {
            let source = bytes((*input.secret_grants.add(i))[1]);
            if let Ok(source) = std::str::from_utf8(source)
                && let Some(hirsel_core_net::SecretSource::Env(name)) =
                    hirsel_core_net::SecretSource::parse(source)
                && patterns.covers(&name)
            {
                return Err(StartupError::EnvSecretOverlap(name));
            }
        }
        Ok((!describe_mode)
            .then(|| crate::env::Binding::new(Box::new(crate::env::Env::snapshot(patterns)))))
    }
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub(super) unsafe fn init_wake_phases(input: &OsConfig) {
    hirsel_rt_kernel::wake_phases::enable_from_env();
    // SAFETY: input_views borrows the OS argv table pinned by the launcher.
    if !hirsel_rt_kernel::wake_phases::enabled()
        && unsafe { super::arguments(super::input_views(input)) }
            .any(|arg| arg == b"--hirsel-wake-phases")
    {
        hirsel_rt_kernel::wake_phases::enable(None);
    }
    if hirsel_rt_kernel::wake_phases::enabled() {
        hirsel_rt_kernel::wake_phases::record_phase(None, "child_start");
    }
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub(super) fn note_image_slot_selected(launch: &Metadata) {
    if hirsel_rt_kernel::wake_phases::enabled() {
        hirsel_rt_kernel::wake_phases::set_process_identity(
            "dedicated",
            None,
            launch.serving_generation(),
            launch.store_id(),
        );
        hirsel_rt_kernel::wake_phases::record_phase(None, "image_slot_selected");
    }
}
