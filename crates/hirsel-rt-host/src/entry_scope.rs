//! What a run takes from its surroundings. A dedicated process collects it
//! from its argv, environment and inherited descriptors. A host that runs an
//! Execution in its own process states each part.
use super::{
    Config, LaunchChannels, Metadata, OsConfig, OsProcess, OsProvider, StartupError, View,
    arguments, bytes, duplicate, duplicate_stream, input_views, launch_options, report_startup,
    startup, take_inherited,
};
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_kernel::units::{HostCall, off_slot};
use std::{
    io,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
};

pub(crate) struct Scope<'a> {
    pub(crate) args: Vec<Vec<u8>>,
    /// Leading arguments a Store operation consumed; the program sees the rest.
    pub(crate) skip: usize,
    /// Main receives inert designations and no authority.
    pub(crate) describe: bool,
    /// An install with no predecessor. It resolves no names.
    pub(crate) install: bool,
    /// A prepare or Store operation's directory, given in place of every Dir.
    pub(crate) isolated_store: Option<PathBuf>,
    /// An open Store directory, given in place of the first Dir.
    pub(crate) inherited_store: Option<OwnedFd>,
    pub(crate) entries: Option<crate::secret::rights::EntryRights>,
    pub(crate) env: Option<crate::env::Binding>,
    pub(crate) launch: Box<Metadata>,
    pub(crate) listener: Option<OwnedFd>,
    pub(crate) operator: Option<(OwnedFd, u32)>,
    pub(crate) resolver: crate::host::resolver::Resolver,
    pub(crate) seat:
        Option<hirsel_rt_kernel::installed::Installed<Box<crate::secret::rights::SeatRights>>>,
    /// The lifecycle stream of a serving or prepare launch.
    pub(crate) control: Option<OwnedFd>,
    /// The Front stream of a serving launch.
    pub(crate) front: Option<OwnedFd>,
    /// The serving launch's scratch directory, an absolute path.
    pub(crate) scratch: Option<PathBuf>,
    pub(crate) exec: Option<crate::exec::Launch>,
    /// Whether Stdin, Stdout and Stderr are terminals.
    pub(crate) terminal: [bool; 3],
    pub(crate) stdin: Option<Box<crate::stdin::Stream>>,
    pub(crate) stdout: Option<OwnedFd>,
    pub(crate) stderr: Option<OwnedFd>,
    /// Where a describe, install or dry run writes its record.
    pub(crate) describe_out: Option<OwnedFd>,
    /// The compiler worker, its settings and its assignments.
    pub(crate) compiler: Option<(PathBuf, Option<&'a Path>, Vec<&'a str>)>,
    /// The platform host's `places` stream (`HIRSEL_PLACES`).
    pub(crate) places: Option<OwnedFd>,
    /// Relative Dir designations resolve here. `None` is the process's own
    /// working directory, which only a dedicated process may name.
    pub(crate) workdir: Option<OwnedFd>,
    /// The staged asset tree a read-only Dir designation opens in first (`HIRSEL_ASSETS`).
    pub(crate) assets: Option<OwnedFd>,
}

impl OsProcess {
    /// Collects a dedicated process's scope and builds its grants.
    /// Matching socket activation metadata is consumed during process startup,
    /// before other threads can access the environment.
    pub unsafe fn new(
        input: &OsConfig,
        probe: impl FnOnce(&OsProvider, u64) -> io::Result<()>,
        launch_metadata: fn(&str, u64, bool) -> Metadata,
    ) -> Result<Box<Self>, StartupError> {
        // SAFETY: forwarded caller contract.
        unsafe {
            Self::new_with_options::<false>(input, probe, launch_metadata, |views| {
                launch_options::parse::<false>(views, input)
            })
        }
    }

    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub(super) unsafe fn new_with_options<'a, const OUTPUT_ONLY: bool>(
        input: &'a OsConfig,
        probe: impl FnOnce(&OsProvider, u64) -> io::Result<()>,
        launch_metadata: fn(&str, u64, bool) -> Metadata,
        options: impl FnOnce(&'a [View]) -> Result<launch_options::LaunchOptions<'a>, StartupError>,
    ) -> Result<Box<Self>, StartupError> {
        // SAFETY: copy launcher input before acquiring any program grant.
        unsafe {
            let views = input_views(input);
            let ops = if OUTPUT_ONLY {
                &OsConfig::default()
            } else {
                input
            };
            let argv = arguments(views);
            if let Some(ops) = ops.exec_ops.as_ref() {
                ops.enter_supervisor(argv.clone());
            }
            hirsel_rt_kernel::outcome::init_from_env();
            startup::prepare_host()?;
            // The sink region, before any descriptor is opened or guest code runs.
            hirsel_rt_kernel::telemetry::bootstrap()?;
            for (index, value) in argv.clone().enumerate() {
                std::str::from_utf8(value).map_err(|_| StartupError::NonUtf8Arg(index + 1))?;
            }
            let options = options(views)?;
            let mut args = Vec::with_capacity(views.len() - options.prefix);
            for value in argv.skip(options.prefix) {
                args.push(value.to_vec());
            }
            let place = match ops.place_ops.as_ref() {
                Some(ops) => (ops.words)(&options, &args, input.directories_len)?,
                None => launch_options::PlaceWords::default(),
            };
            let preparing = place.preparing();
            options.check(preparing, ops.directories_len)?;
            let isolated_store = place.isolated_store().map(Path::to_owned);
            let dry_run = place.store_op();
            let installing = options.installing();
            let launch_options::LaunchOptions {
                compiler_worker,
                compiler_settings,
                compiler_assignments,
                n_place,
                n_place_explicit,
                describe_mode,
                preview_mode,
                wake,
                install_child,
                move_envelope,
                dev_store,
                dev_install,
                install_predecessor,
                idle_ms,
                store_id,
                witness,
                classes,
                caller_birth,
                exec_approvals,
                ..
            } = options;
            let deployed_store = startup::receive_store()?;
            // A deployed Place's serving or install start takes its Store from the launcher;
            // any other run that finds one is malformed. A Place without a `Dir` grant leaves
            // it unused, as dev does.
            if deployed_store.is_some()
                && (dev_store || !(wake || installing) || ops.place_ops.is_null())
            {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            let inherited_store = if dev_store {
                // Dev pins its directory before taking the per-inode supervisor lock.
                const DEV_STORE_FD: i32 = 5;
                Some(take_inherited(DEV_STORE_FD)?)
            } else {
                deployed_store
            };
            let places = match ops.places_ops.as_ref() {
                _ if describe_mode => None,
                Some(ops) => (ops.receive)(startup::requirements(input, true)?)?,
                None => startup::refuse_unused_places()?,
            };
            let assets = if describe_mode || preview_mode || preparing {
                None
            } else {
                startup::receive_assets()?
            };
            let digest = crate::host::inherited::receive_launch_image()?;
            let env = if ops.grant_mask & GrantKind::Env.bit() != 0 {
                let operations = ops.env_ops.as_ref().ok_or(StartupError::EnvPatterns)?;
                (operations.load)(input, describe_mode)?
            } else {
                None
            };
            let target = std::str::from_utf8(bytes(input.target))
                .map_err(|_| io::Error::from_raw_os_error(libc::EILSEQ))?;
            let mut launch = match digest {
                Some(digest) => Metadata::embedded(Some(digest), target, n_place, describe_mode),
                None => launch_metadata(target, n_place, describe_mode),
            }
            .with_launch_identity(input.revision.as_ref().copied(), n_place_explicit)
            .with_store_id(store_id)
            .with_move_envelope(move_envelope)
            .with_classes(classes)
            .with_caller_birth(caller_birth)
            .with_retention(startup::receive_retention(wake || installing)?)
            .with_hub_binding_bytes(startup::receive_hub_bindings(wake && !installing)?);
            if let Some(generation) = options.generation {
                launch = launch.with_serving_generation(generation);
            }
            if !OUTPUT_ONLY {
                launch.foreign = options.foreign;
            }
            if wake {
                launch = launch
                    .with_wake(idle_ms.unwrap_or_default())
                    .with_witness(witness);
            }
            if let Some(ops) = ops.place_ops.as_ref() {
                launch = (ops.configure)(launch, &place, &args)?;
            }
            if let Some(predecessor) = install_predecessor {
                launch = launch.with_install_predecessor(predecessor);
            }
            if let Some(activation) = install_child {
                launch = launch.with_install_child(activation);
            }
            if preview_mode {
                use std::io::Read;
                let input = std::fs::File::from(duplicate(libc::STDIN_FILENO)?);
                let mut old = Vec::new();
                let limit = n_place.saturating_add(1);
                let count = off_slot(HostCall::PeerWait, || {
                    let mut input = input.take(limit);
                    if OUTPUT_ONLY {
                        // Preview still consumes stdin and refuses excess bytes. Only
                        // a launch-word reader needs to retain them after admission.
                        io::copy(&mut input, &mut io::sink())
                    } else {
                        input.read_to_end(&mut old).map(|count| count as u64)
                    }
                })?;
                if count > n_place {
                    return Err(io::Error::from_raw_os_error(libc::EFBIG).into());
                }
                launch = launch.with_preview(old);
            }
            let launch = Box::new(launch);
            // Receive before the first dup/open can reuse a missing activation fd.
            let net_ops = ops.socket_activation.as_ref();
            let (listener, operator) = if let Some(activation) = net_ops
                && !installing
                && !dry_run
            {
                let received = if ops.grant_mask & GrantKind::Net.bit() != 0 {
                    ((activation.receive)()?, (activation.operator)()?)
                } else {
                    (None, None)
                };
                // SAFETY: startup is single-threaded until the workers below start.
                unsafe { (activation.ingress)() }?;
                received
            } else {
                (None, None)
            };
            let receiver = ops
                .secret_ops
                .as_ref()
                .map(|ops| ops.receive_rights)
                .or_else(|| ops.cred_ops.as_ref().map(|ops| ops.receive_rights))
                .or_else(|| net_ops.filter(|_| !dry_run).map(|ops| ops.receive_rights));
            let seat = match receiver {
                Some(receive) => receive(wake || installing && !ops.place_ops.is_null())?,
                None => None,
            };
            if dev_install && !seat.as_ref().is_some_and(|seat| seat.has_journal()) {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            let receive_launch = net_ops
                .map(|ops| ops.receive_launch)
                .or_else(|| ops.cred_ops.as_ref().map(|ops| ops.receive_launch))
                .unwrap_or(launch_options::receive_plain_launch);
            let LaunchChannels {
                resolver: broker,
                control: host_control,
                front: host_front,
            } = receive_launch(preparing)?;
            if host_control.is_some() && (describe_mode || dry_run || installing) {
                return Err(io::Error::from_raw_os_error(libc::EINVAL).into());
            }
            let rows = if ops.net_rules_len == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(ops.net_rules, ops.net_rules_len)
            };
            let unix = !describe_mode
                && !installing
                && isolated_store.is_none()
                && ops.grant_mask & GrantKind::Net.bit() != 0
                && rows.iter().any(|row| row.is_unix());
            let exec = if ops.exec_bindings_len != 0 {
                let ops = ops
                    .exec_ops
                    .as_ref()
                    .ok_or_else(|| StartupError::Exec("no Exec startup operations".into()))?;
                Some((ops.load)(input, &exec_approvals, describe_mode, unix)?)
            } else {
                if unix {
                    let probe = net_ops.ok_or(StartupError::NetRules)?.unix_probe;
                    probe().map_err(StartupError::UnixProbe)?;
                }
                None
            };
            let terminal = [
                (libc::STDIN_FILENO, GrantKind::Stdin as u8),
                (input.stdout_fd, GrantKind::Stdout as u8),
                (input.stderr_fd, GrantKind::Stderr as u8),
            ]
            .map(|(fd, kind)| {
                !describe_mode && input.grant_mask & (1 << kind) != 0 && libc::isatty(fd) == 1
            });
            let stdin = (!describe_mode && ops.grant_mask & GrantKind::Stdin.bit() != 0)
                .then(|| Box::new(crate::stdin::Stream::new(duplicate(libc::STDIN_FILENO))));
            let stdout = if !describe_mode
                && !installing
                && !dry_run
                && input.grant_mask & GrantKind::Stdout.bit() != 0
            {
                duplicate_stream(input.stdout_fd, libc::STDOUT_FILENO)?
            } else {
                duplicate_stream(input.stderr_fd, libc::STDERR_FILENO)?
            };
            let stderr = duplicate_stream(input.stderr_fd, libc::STDERR_FILENO)?;
            let describe_out = if describe_mode || installing || dry_run {
                Some(duplicate(input.stdout_fd)?)
            } else {
                None
            };
            let scratch = host_control
                .as_ref()
                .and_then(|_| std::env::var_os("HIRSEL_SCRATCH"))
                .map(PathBuf::from);
            Self::open::<OUTPUT_ONLY>(
                input,
                Scope {
                    args,
                    skip: if dry_run { 2 } else { 0 },
                    describe: describe_mode,
                    install: installing && install_predecessor.is_none(),
                    isolated_store,
                    inherited_store,
                    entries: None,
                    env,
                    launch,
                    listener,
                    operator,
                    resolver: broker,
                    seat,
                    control: host_control,
                    front: host_front,
                    scratch,
                    exec,
                    terminal,
                    stdin,
                    stdout,
                    stderr,
                    describe_out,
                    compiler: compiler_worker
                        .map(|worker| (worker, compiler_settings, compiler_assignments)),
                    places,
                    workdir: None,
                    assets,
                },
                probe,
            )
        }
    }
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub(super) unsafe fn run_with_sources_and_probe<'a, const OUTPUT_ONLY: bool>(
    input: &'a OsConfig,
    names: *const View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
    probe: impl FnOnce(&OsProvider, u64) -> io::Result<()>,
    launch_metadata: fn(&str, u64, bool) -> Metadata,
    options: impl FnOnce(&'a [View]) -> Result<launch_options::LaunchOptions<'a>, StartupError>,
    run: impl FnOnce(&Config, hirsel_rt_kernel::process::Entry) -> u8,
) -> u8 {
    // SAFETY: input tables are borrowed from the OS entry's configuration.
    match unsafe {
        OsProcess::new_with_options::<OUTPUT_ONLY>(input, probe, launch_metadata, options)
    } {
        Ok(mut process) => {
            input.note_image_slot(&process._launch);
            // SAFETY: table is borrowed until this call completes reporting.
            unsafe { crate::abi_sites::hirsel_core_os_process_set_sources(&mut *process, sources) };
            // The Box pins Config and all grants through run and cleanup.
            run(&process.config, entry)
        }
        Err(error) => {
            unsafe { report_startup(error, input.stderr_fd, names) };
            hirsel_rt_kernel::process::NOT_STARTED
        }
    }
}
