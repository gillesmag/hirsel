//! FORM decision 44: capabilities and Args are plain u64 provider handles.
//! Config.grants is in main parameter order; the run closes its grants after
//! main's cleanup. Grant closure cannot allocate, admit or fail.
use crate::host_file;
#[path = "entry_config.rs"]
mod config;
pub use config::{
    LoaderGrants, OsConfig, SocketActivation, hirsel_core_entry_grant,
    hirsel_core_entry_grants_present,
};
pub use hirsel_core_ids::launch::GrantKind;
#[path = "entry_grants.rs"]
pub mod grants;
#[path = "entry_launch.rs"]
mod launch_options;
pub use crate::stop_signals::StopRequest;
pub use grants::{ExecutionGrants, ExecutionRefusal, ExecutionScope, PrepareScope, ServingScope};
#[path = "entry_foreign.rs"]
mod foreign;
pub use foreign::{hirsel_core_os_run_foreign_with_sources, hirsel_core_os_run_foreign_with_units};
#[path = "entry_output.rs"]
mod output;
#[path = "entry_scope.rs"]
mod scope;
pub(crate) use scope::Scope;
use scope::run_with_sources_and_probe;
#[path = "entry_startup.rs"]
pub(crate) mod startup;
pub(crate) use launch_options::{LaunchChannels, receive_resolver_launch};
pub use startup::{StartupError, report_startup, take_inherited};

#[path = "entry_describe.rs"]
mod describe;
use describe::describe_output;

use crate::{os::OsProvider, stop_signals::StopSignals};
use hirsel_core_ids::{host_op::DIR_READ_ONLY, launch::Metadata};
use hirsel_rt_kernel::entry::{Grant, Requirement};
use hirsel_rt_kernel::units::{HostCall, off_slot};
use hirsel_rt_kernel::{
    Context, cause,
    process::{Config, Entry, View},
    provider::{Buffer, IoError, Outcome, Provider, Request},
};
use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// # Safety
/// The context and handle meet `hirsel_core_capability_provider`'s contract.
pub(crate) unsafe fn capability_provider_and_handle(
    context: *const Context,
    handle: u64,
) -> (*const Provider, u64) {
    // SAFETY: trusted emitted operands designate a dynamic or indexed grant.
    unsafe {
        if handle & host_file::DYNAMIC_GRANT != 0 {
            let grant = host_file::resolve_grant(context, handle);
            (grant.provider, grant.handle)
        } else {
            let grant = &*(*(*context).run).capabilities.add((handle - 1) as usize);
            let key = if grant.is(GrantKind::Dir) {
                grant.handle & !DIR_READ_ONLY
            } else {
                grant.handle
            };
            (grant.provider, key)
        }
    }
}

/// # Safety
/// Context belongs to this run, and handle is a live capability operand from its
/// Config.grants. Source typing distinguishes capabilities from ordinary u64s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_capability_provider(
    context: *const Context,
    handle: u64,
) -> *const Provider {
    // SAFETY: the caller supplies the live context and grant.
    unsafe { capability_provider_and_handle(context, handle).0 }
}
/// # Safety
/// Same as capability_provider. Dir selects a pinned directory; clock/stream/task
/// markers designate their operation with provider-local handle zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_capability_handle(
    context: *const Context,
    handle: u64,
) -> u64 {
    // SAFETY: the caller supplies the live context and grant.
    unsafe { capability_provider_and_handle(context, handle).1 }
}
pub use crate::host_ops::hirsel_core_stream_is_terminal;

/// Operations required by a live Process grant. The generated launcher names
/// this table only when main can receive Process.
pub struct ProcessOperations {
    pub(crate) install: fn() -> io::Result<StopSignals>,
}

pub(crate) use startup::{BindRecord, Bindings};

pub struct SecretOperations {
    pub(crate) receive_rights: crate::secret::rights::Receive,
    pub(crate) bind: BindRecord<crate::secret::Granted>,
}
/// Operations selected by the linker for a live Compiler grant.
pub struct CompilerOperations {
    pub bind: fn(std::path::PathBuf, Option<&Path>, &[&str]) -> io::Result<CompilerBinding>,
    pub(crate) step: unsafe fn(&mut Request, u64, bool) -> hirsel_rt_kernel::provider::Step,
    pub(crate) abort: unsafe fn(&mut Request) -> Outcome,
}

pub struct CompilerBinding {
    pub handle: u64,
    pub(crate) _owner: Box<dyn Send + Sync>,
}

/// Validates and snapshots the names covered by a live Env grant.
pub struct EnvOperations {
    load: unsafe fn(&OsConfig, bool) -> Result<Option<crate::env::Binding>, StartupError>,
}

#[unsafe(no_mangle)]
pub static hirsel_core_os_env_ops: EnvOperations = EnvOperations {
    load: launch_options::load_env,
};

pub struct OsProcess {
    pub(crate) sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    os: Option<Box<OsProvider>>,
    _provider: Box<Provider>,
    _stop: Option<Box<StopSignals>>,
    _args: Vec<Vec<u8>>,
    _carriers: Vec<Buffer>,
    _metadata: Box<[Grant]>,
    _net_rules: Option<hirsel_rt_kernel::installed::Installed<crate::net::RulesStorage>>,
    secrets: Bindings<crate::secret::Granted>,
    _creds: Bindings<crate::cred::Granted>,
    _env: Option<crate::env::Binding>,
    _compiler: Option<CompilerBinding>,
    /// The run's root Places designation and Seed, over the platform host's stream.
    _places: Option<crate::places::Started>,
    _exec: Option<crate::exec::Launch>,
    stdin: Option<Box<crate::stdin::Stream>>,
    grants: Vec<u64>,
    diagnostic: Vec<u8>,
    pub config: Config,
    _launch: Box<Metadata>,
    describe_out: Option<OwnedFd>,
    host: Option<(std::sync::Arc<ServingStartup>, InstallServing)>,
}

pub use launch_options::ServingStartup;

unsafe extern "C" {
    /// The runtime's run of a Config and its entry.
    fn hirsel_core_run(config: *const Config, entry: Entry) -> u8;
}

/// A test process's replacement for an OS launch's `hirsel_core_run`.
#[cfg(feature = "testing")]
type Launch = unsafe extern "C" fn(*const Config, Entry) -> u8;
#[cfg(feature = "testing")]
static LAUNCH: std::sync::OnceLock<Launch> = std::sync::OnceLock::new();

/// Route a test process's OS launches (an ordinary run without a checked
/// foreign interface, and a recording) through `launch`, which receives the
/// launch's Config and entry and runs them itself, with its own providers,
/// observers or chooser, through `hirsel_core_run`. A C test object registers
/// it from a constructor: `--wrap=hirsel_core_run` cannot reach these calls,
/// which the runtime archive resolves internally. Set once; a second call
/// returns false.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_test_set_launch(launch: Launch) -> bool {
    LAUNCH.set(launch).is_ok()
}

/// An OS launch's run: the registered test launch, else `run`.
/// # Safety
/// As hirsel_core_run.
pub unsafe fn launch_with(
    config: &Config,
    entry: Entry,
    run: unsafe fn(&Config, Entry) -> u8,
) -> u8 {
    #[cfg(feature = "testing")]
    if let Some(launch) = LAUNCH.get() {
        // SAFETY: the launch takes this call's pinned Config and entry.
        return unsafe { launch(config, entry) };
    }
    // SAFETY: forwarded caller contract.
    unsafe { run(config, entry) }
}

/// An OS launch's run: the registered test launch, else `hirsel_core_run`.
/// # Safety
/// As hirsel_core_run.
unsafe fn launch(config: &Config, entry: Entry) -> u8 {
    unsafe { launch_with(config, entry, |c, e| hirsel_core_run(c, e)) }
}

/// Private runner metadata transport. Missing metadata is source-only identity.
/// # Safety
/// The context and its configuration are pinned for the current run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_launch_word(
    context: *const Context,
    field: u64,
    index: u64,
) -> u64 {
    // SAFETY: the launch owner pins Config and its immutable metadata.
    unsafe {
        let run = (*context).run;
        if run.is_null() || (*run).launch.is_null() {
            return if field == 0 {
                hirsel_core_ids::launch::DEFAULT_N_PLACE
            } else {
                0
            };
        }
        (*(*run).launch).word(field, index)
    }
}
/// Installs a serving launch's startup on the Execution that runs it.
pub(crate) type InstallServing =
    fn(&hirsel_rt_kernel::run_stop::Execution, std::sync::Arc<ServingStartup>) -> io::Result<()>;
pub(crate) type ServingSlots = fn(launch_options::HostStreams, u64, &Metadata) -> ServingStartup;

pub use crate::runner_bindings::ServingExecution;

/// The callback and its state are installed together by the OS launcher.
pub unsafe fn launch_host<'a>(
    run: *const Config,
) -> Option<&'a (std::sync::Arc<ServingStartup>, InstallServing)> {
    unsafe { os_process(run)?.host.as_ref() }
}

/// The OS launcher's bound source table, or null for any other run.
pub unsafe fn host_sources(run: *const Config) -> *const hirsel_rt_kernel::abi_sites::SourceTable {
    unsafe { os_process(run) }.map_or(std::ptr::null(), |process| process.sources)
}

unsafe fn os_process<'a>(run: *const Config) -> Option<&'a OsProcess> {
    let run = unsafe { run.as_ref()? };
    let writer = run.describe_output?;
    if !std::ptr::fn_addr_eq(
        writer,
        describe_output as unsafe extern "C" fn(*mut u8, *const u8, usize) -> bool,
    ) {
        return None;
    }
    unsafe { run.state.cast::<OsProcess>().as_ref() }
}

#[repr(C)]
pub struct OpenProcess {
    pub process: *mut OsProcess,
    pub error: IoError,
}
pub use startup::{duplicate, duplicate_stream};

unsafe fn bytes<'a>(view: View) -> &'a [u8] {
    if view.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(view.data, view.len) }
    }
}
pub use launch_options::prepare_hex;

unsafe fn input_views(input: &OsConfig) -> &[View] {
    if input.args_len == 0 {
        return &[];
    }
    // SAFETY: the OS launch supplies the table's declared extent.
    unsafe { std::slice::from_raw_parts(input.args, input.args_len) }
}

unsafe fn arguments(views: &[View]) -> impl ExactSizeIterator<Item = &[u8]> + Clone {
    views.iter().map(|view| {
        // SAFETY: the OS launch pins the bytes of every declared view.
        unsafe { bytes(*view) }
    })
}

impl OsProcess {
    #[cfg(feature = "record")]
    pub fn host_launch(&self) -> Option<&std::sync::Arc<ServingStartup>> {
        self.host.as_ref().map(|(startup, _)| startup)
    }
    /// Builds the grants a launch record names from an explicit scope. A
    /// dedicated process and a packed host both end here.
    /// # Safety
    /// The record's tables are pinned with exact extents through this call.
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub(crate) unsafe fn open<const OUTPUT_ONLY: bool>(
        input: &OsConfig,
        scope: Scope<'_>,
        probe: impl FnOnce(&OsProvider, u64) -> io::Result<()>,
    ) -> Result<Box<Self>, StartupError> {
        // SAFETY: the caller pins the record's tables.
        unsafe {
            use GrantKind::*;
            let ops = if OUTPUT_ONLY {
                &OsConfig::default()
            } else {
                input
            };
            let Scope {
                args,
                skip,
                describe: describe_mode,
                install,
                isolated_store,
                inherited_store,
                mut entries,
                env,
                mut launch,
                listener: inherited,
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
                compiler: compiler_launch,
                places,
                workdir,
                assets,
            } = scope;
            let isolated_store = isolated_store.as_deref();
            let program_args = &args[skip..];
            let requirements = startup::requirements(input, describe_mode)?;
            let grant_scope = (entries.as_mut(), workdir.as_ref().map(AsFd::as_fd));
            launch.set_has_places(requirements.iter().any(Requirement::manager_places));
            let net_ops = ops.socket_activation.as_ref();
            let rows = if ops.net_rules_len == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(ops.net_rules, ops.net_rules_len)
            };
            let mut os = Box::new(OsProvider::from_streams(stdout, stderr));
            os.resolver = broker;
            launch.set_seated(seat.as_ref().is_some_and(|seat| seat.has_endpoint()));
            os.seat = seat;
            if !describe_mode && isolated_store.is_none() {
                os.inherited_listener = std::sync::Mutex::new(inherited);
                os.inherited_unix = std::sync::Mutex::new(operator);
            }
            let directory_ops = ops.directory_ops.as_ref();
            let denied = || io::Error::from_raw_os_error(libc::EACCES);
            let dirs = match directory_ops {
                Some(ops) if isolated_store.is_some() || !describe_mode => {
                    let workdir = workdir.as_ref().map(|dir| dir.as_fd());
                    let assets = assets.as_ref().map(|dir| dir.as_fd());
                    (ops.open_slots)(
                        &mut os,
                        input,
                        inherited_store,
                        isolated_store,
                        workdir,
                        assets,
                    )?
                }
                _ if isolated_store.is_some() => return Err(denied().into()),
                _ => startup::DirectorySlots::default(),
            };
            drop(assets);
            // Only a Place host opens a Store in the launcher's scratch, and
            // only its image links the directory operations. An image without
            // them runs its program and leaves the serving streams unread.
            let host_scratch = match (host_control.is_some(), directory_ops) {
                (true, Some(ops)) => {
                    let path = scratch
                        .as_deref()
                        .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
                    Some(((ops.host_scratch)(&mut os, path)?, ops))
                }
                _ => None,
            };
            let views = program_args
                .iter()
                .map(|a| Buffer {
                    data: a.as_ptr().cast_mut(),
                    len: a.len(),
                    capacity: 0,
                })
                .collect::<Vec<_>>();
            let net_granted = ops.grant_mask & Net.bit() != 0;
            // Install and prepare launches resolve no names; they get no resolver.
            let isolated = isolated_store.is_some() || install;
            let net_rules = if describe_mode {
                None
            } else if isolated {
                if net_granted {
                    let ops = net_ops.ok_or(StartupError::NetRules)?;
                    Some((ops.empty_rules)())
                } else {
                    None
                }
            } else if ops.net_rules_len != 0 {
                let ops = net_ops.ok_or(StartupError::NetRules)?;
                let rules = (ops.rules)(rows).ok_or(StartupError::NetRules)?;
                (ops.unix_roots)(&mut os, rows, workdir.as_ref().map(AsFd::as_fd))?;
                Some(rules)
            } else if net_granted {
                return Err(StartupError::NetRules);
            } else {
                None
            };
            let compiler_ops = ops.compiler_ops.as_ref();
            let provider = Box::new(os.provider_with(
                directory_ops,
                compiler_ops,
                ops.stdin_secret_ops.as_ref(),
            ));
            let provider_pointer = &*provider as *const Provider;
            let stop = if let Some(operations) = ops.process_ops.as_ref()
                && !describe_mode
                && ops.grant_mask & Process.bit() != 0
                && requirements.iter().any(|req| req.is(Process))
            {
                Some(Box::new((operations.install)()?))
            } else {
                None
            };
            let compiler = compiler_launch
                .zip(compiler_ops)
                .and_then(|((path, settings, assignments), operations)| {
                    (!describe_mode).then(|| (operations.bind)(path, settings, &assignments))
                })
                .transpose()?;
            let (app_places, places_local, places_upstream) = ServingStartup::split_hub_places(
                places,
                describe_mode,
                host_control.is_some(),
                host_front.is_some(),
                &launch,
            )?;
            // Only the installed places operations receive a stream.
            let places = app_places
                .map(|stream| match ops.places_ops.as_ref() {
                    Some(places_ops) => (places_ops.start)(stream, requirements, &launch),
                    None => Err("a places stream, but no places operations"),
                })
                .transpose()
                .map_err(|detail| {
                    StartupError::Malformed(startup::LauncherService::Places, detail)
                })?;
            let mut metadata = Vec::new();
            let mut secrets = Bindings::default();
            let mut creds = Bindings::default();
            let mut unread = Vec::new();
            if !OUTPUT_ONLY && !describe_mode {
                unread = startup::Services {
                    resolver: os.resolver.present(),
                    resolves: !isolated && net_granted && rows.iter().any(|row| row.is_resolve()),
                    cred: !isolated,
                    compiler: compiler_ops.is_none() || compiler.is_some(),
                    places: places.is_some(),
                }
                .bind(input, requirements, &mut secrets, &mut creds, grant_scope);
                secrets.publish(&mut metadata, Secret as u8, provider_pointer);
                creds.publish(&mut metadata, Cred as u8, provider_pointer);
            }
            if describe_mode {
                // Main receives inert designations. The launch boundary denies
                // every provider operation and spawn, so these grant no authority.
                for requirement in requirements {
                    let kind = requirement.kind;
                    if kind != Args as u8 {
                        metadata.push(Grant {
                            kind,
                            provider: provider_pointer,
                            handle: 0,
                            terminal: false,
                        });
                    }
                }
            } else {
                for handle in dirs.handles {
                    metadata.push(Grant {
                        kind: Dir as u8,
                        provider: provider_pointer,
                        handle,
                        terminal: false,
                    });
                }
                if let Some(loaders) = ops.loaders.as_ref() {
                    for i in 0..loaders.len {
                        let handle = (loaders.resolve)(*loaders.names.add(i));
                        metadata.push(Grant {
                            kind: Loader as u8,
                            provider: std::ptr::null(),
                            handle,
                            terminal: false,
                        });
                    }
                }
                for kind in GrantKind::MASKED {
                    if input.grant_mask & kind.bit() != 0 {
                        metadata.push(Grant {
                            kind: kind as u8,
                            provider: if kind == Process {
                                stop.as_ref().map_or(provider_pointer, |s| s.provider())
                            } else {
                                provider_pointer
                            },
                            handle: match kind {
                                Compiler => compiler.as_ref().map_or(0, |c| c.handle),
                                Net => net_rules.as_ref().ok_or(StartupError::NetRules)?.handle(),
                                Stdin => std::ptr::from_ref(stdin.as_deref().ok_or_else(|| {
                                    StartupError::Io(io::Error::from(io::ErrorKind::NotConnected))
                                })?) as u64,
                                Env => env.as_ref().ok_or(StartupError::EnvPatterns)?.handle(),
                                _ => 0,
                            },
                            terminal: match kind {
                                Stdin => terminal[0],
                                Stdout => terminal[1],
                                Stderr => terminal[2],
                                _ => false,
                            },
                        });
                    }
                }
                // CAP-11: the read side goes to the entry that declares it, which the
                // compiler admits only in the Telemetry Unit. No configuration names it.
                if requirements.iter().any(|r| r.is(TelemetrySource)) {
                    metadata.push(Grant {
                        kind: TelemetrySource as u8,
                        provider: provider_pointer,
                        handle: 0,
                        terminal: false,
                    });
                }
                if let Some(places) = &places {
                    // Each Places grant names its own root designation, in parameter
                    // order; every Seed names the run's seed.
                    metadata.extend(
                        requirements
                            .iter()
                            .filter(|r| matches!(r.grant(), Some(Places | Seed)))
                            .zip(&places.handles)
                            .map(|(r, &handle)| Grant {
                                kind: r.kind,
                                provider: provider_pointer,
                                handle,
                                terminal: false,
                            }),
                    );
                }
                if let Some(exec) = &exec {
                    metadata.extend(exec.handles().map(|handle| Grant {
                        kind: Exec as u8,
                        provider: provider_pointer,
                        handle,
                        terminal: false,
                    }));
                }
                if ops.grant_mask & Foreign.bit() != 0 {
                    for r in requirements.iter().filter(|r| r.is(Foreign)) {
                        metadata.push(Grant {
                            kind: Foreign as u8,
                            provider: std::ptr::null(),
                            handle: r.index as u64,
                            terminal: false,
                        });
                    }
                }
            }
            metadata.push(Grant {
                kind: Args as u8,
                provider: provider_pointer,
                handle: 0,
                terminal: false,
            });
            let host = match (host_control, host_scratch) {
                (Some(control), Some((handle, ops))) => {
                    metadata.push(Grant {
                        kind: Dir as u8,
                        provider: provider_pointer,
                        handle,
                        terminal: false,
                    });
                    let streams = (control, host_front, places_local, places_upstream);
                    let startup = (ops.serving_startup)(streams, metadata.len() as u64, &launch);
                    Some((std::sync::Arc::new(startup), ops.install_serving))
                }
                _ => None,
            };
            let metadata = metadata.into_boxed_slice();
            let config = Config {
                root_limit: input.root_limit,
                args: views.as_ptr(),
                args_len: views.len(),
                grants: std::ptr::null(),
                grants_len: 0,
                provider: provider_pointer,
                state: std::ptr::null_mut(),
                diagnostic,
                describe: Some(describe),
                scheduler: hirsel_rt_kernel::tasks::SchedulerProvider::default(),
                stop_fd: os.stderr_fd(),
                capabilities: metadata.as_ptr(),
                capabilities_len: metadata.len(),
                close_grants: Some(close_grants),
                launch: &*launch,
                describe_output: Some(describe_output),
            };
            let mut process = Box::new(Self {
                sources: std::ptr::null(),
                os: Some(os),
                _provider: provider,
                _stop: stop,
                _args: args,
                _carriers: views,
                _metadata: metadata,
                _net_rules: net_rules,
                secrets,
                _creds: creds,
                _env: env,
                _compiler: compiler,
                _places: places,
                _exec: exec,
                stdin,
                grants: Vec::with_capacity(input.parameters_len),
                diagnostic: vec![],
                config,
                _launch: launch,
                describe_out,
                host,
            });
            process.bind_parameters(requirements, unread, describe_mode)?;
            // A grant awaiting creation holds its existing parent for this check.
            if !describe_mode && let Some(n) = requirements.iter().position(|r| r.is(Dir)) {
                let at = ((process.grants[n] & !DIR_READ_ONLY) - 1) as usize;
                #[expect(clippy::unwrap_used, reason = "the process holds Some(os)")]
                let os = process.os.as_ref().unwrap();
                probe(os, process._metadata[at].handle & !DIR_READ_ONLY)
                    .map_err(StartupError::UnsupportedHostOpenat2)?;
            }
            // Every other grant is given. Create and open the missing writable directories.
            if let Some(finish) = dirs.finish {
                finish(&mut process)?;
            }
            process.config.grants = process.grants.as_ptr();
            process.config.grants_len = process.grants.len();
            process.config.state = (&mut *process as *mut Self).cast();
            if let Some(exec) = &process._exec {
                for line in &exec.lines {
                    let (fd, line) = (input.stderr_fd, line.as_bytes());
                    let outcome = off_slot(HostCall::System, || crate::os::write_all(fd, line));
                    if outcome.error != IoError::OK {
                        return Err(StartupError::Exec(
                            "could not write Exec approval record".into(),
                        ));
                    }
                }
            }
            Ok(process)
        }
    }
}
/// Create explicit grants and main's ordered u64 operand table. Copies valid
/// UTF-8 argv and pins paths/stream descriptors. Failure closes every prefix.
/// # Safety
/// Config/input tables are borrowed only for this call, with exact extents.
/// For a matching socket activation, call at process startup before other
/// threads can access the environment. The launcher transfers ownership of fd 3.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_process_new(config: *const OsConfig) -> OpenProcess {
    // SAFETY: constructor copies/pins all configuration before returning its owner.
    match unsafe {
        OsProcess::new(
            &(*config).with_default_operations(),
            OsProvider::probe_directory,
            hirsel_rt_kernel::host::native_metadata,
        )
    } {
        Ok(process) => OpenProcess {
            process: Box::into_raw(process),
            error: IoError::OK,
        },
        Err(error) => OpenProcess {
            process: std::ptr::null_mut(),
            error: IoError::from_errno(error.into_io().raw_os_error().unwrap_or(libc::EIO)),
        },
    }
}
/// # Safety
/// Live process; returned config/table is borrowed until free. Run it once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_process_config(process: *const OsProcess) -> *const Config {
    // SAFETY: owner pins Config and every referenced table.
    unsafe { &raw const (*process).config }
}
/// # Safety
/// Consume the sole constructor owner after run and every operand/view has ended.
/// Run already closes the grants; this frees host argv/metadata and unused setup.
#[unsafe(no_mangle)]
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe extern "C" fn hirsel_core_os_process_free(process: *mut OsProcess) {
    // SAFETY: transfers ownership of the process object exactly once.
    unsafe {
        drop(Box::from_raw(process));
    }
}
#[cfg_attr(hirsel_runtime_size, optimize(size))]
unsafe extern "C" fn close_grants(state: *mut u8) {
    // SAFETY: main and all descendants have ended. Descriptor drop allocates and
    // admits nothing, ignores OS close errors, and cannot add a language cause.
    unsafe {
        let process = &mut *state.cast::<OsProcess>();
        process.secrets = Bindings::default();
        drop(process.stdin.take());
        drop(process._exec.take());
        drop(process.os.take());
        drop(process.describe_out.take());
    }
}
unsafe extern "C" fn diagnostic(state: *mut u8, data: *const u8, len: usize) {
    // SAFETY: run owns its sink until diagnostics finish, before grant closure.
    unsafe {
        let process = &*state.cast::<OsProcess>();
        let fd = process.os.as_deref().map_or(2, OsProvider::stderr_fd);
        crate::os::diagnostic(fd, data, len);
    }
}
unsafe extern "C" fn describe(state: *mut u8, cause: *const cause::Cause) -> View {
    // SAFETY: run pins its cause and diagnostic buffer until the next describe.
    unsafe {
        let process = &mut *state.cast::<OsProcess>();
        process.diagnostic = crate::abi_sites::format_cause(&*cause, process.sources).into_bytes();
        View {
            data: process.diagnostic.as_ptr(),
            len: process.diagnostic.len(),
        }
    }
}

/// Create the OS process and run a named main, or report one PROG-3 not-started
/// line with status 103. Parameter names correspond to OsConfig.parameters.
/// # Safety
/// All input/name views remain borrowed for this call; entry follows the run ABI.
/// Matching socket activation has the same startup and fd ownership contract
/// as `hirsel_core_os_process_new`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run(
    input: *const OsConfig,
    parameter_names: *const View,
    entry: hirsel_rt_kernel::process::Entry,
) -> u8 {
    // SAFETY: constructor copies all configuration; entry and names are pinned by caller.
    unsafe { run_with_probe(&*input, parameter_names, entry, OsProvider::probe_directory) }
}
/// Named OS entry with a borrowed current-source table (FORM #91).
/// # Safety
/// Input/name/entry contracts are os_run's; sources follows
/// abi_sites::hirsel_core_os_process_set_sources through reporting. The native
/// linker supplies the operations tables for directory, Process, Net, Secret
/// and Env grants.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_with_sources(
    input: *const OsConfig,
    parameter_names: *const View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
) -> u8 {
    // SAFETY: all configuration and source storage is pinned by the caller.
    unsafe {
        run_os_with_sources::<false>(
            input,
            parameter_names,
            sources,
            entry,
            native_metadata,
            |config, entry| launch(config, entry),
        )
    }
}

/// The sourced OS entry for a program that can spawn a helper unit.
///
/// # Safety
/// As hirsel_core_os_run_with_sources. If omit_digest is true, the executable
/// must meet hirsel_core_os_run_without_digest's contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_with_units(
    input: *const OsConfig,
    parameter_names: *const View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
    omit_digest: bool,
) -> u8 {
    let metadata = if omit_digest {
        Metadata::source
    } else {
        native_metadata
    };
    // SAFETY: the caller pins configuration and sources for the OS entry.
    unsafe {
        run_os_with_sources::<true>(
            input,
            parameter_names,
            sources,
            entry,
            metadata,
            |config, entry| launch(config, entry),
        )
    }
}

/// Run a custom [`Config`] inside the unit pool for a C test harness wrapping
/// [`hirsel_core_os_run_with_units`]. Calls `hirsel_core_run` when `run` is null.
///
/// # Safety
/// As [`hirsel_core_os_run_with_units`] and [`hirsel_core_run`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_config_with_units(
    input: *const OsConfig,
    config: *const Config,
    entry: hirsel_rt_kernel::process::Entry,
    run: Option<unsafe extern "C" fn(*const Config, hirsel_rt_kernel::process::Entry) -> u8>,
) -> u8 {
    struct Shared<T>(T);
    // SAFETY: the caller pins input and config for the whole launch.
    unsafe impl<T> Sync for Shared<T> {}
    // SAFETY: input and config stay valid until launch returns.
    let (os, shared) = unsafe { (&*input, Shared(config)) };
    let w = hirsel_rt_kernel::units::resolve_workers(os.workers, 0);
    hirsel_rt_kernel::units::launch(1, w, os.root_limit, os.stderr_fd, &|| unsafe {
        let &Shared(cfg) = std::convert::identity(&shared);
        match run {
            Some(f) => f(cfg, entry),
            None => hirsel_core_run(cfg, entry),
        }
    })
}

pub fn native_metadata(target: &str, n_place: u64, describe: bool) -> Metadata {
    if let Some(memory) = hirsel_rt_kernel::units::memory() {
        memory.native_metadata(target, n_place, describe)
    } else {
        hirsel_rt_kernel::host::native_metadata(target, n_place, describe)
    }
}

/// OS entry for a closed executable without any launch-digest reader.
/// # Safety
/// The caller meets os_run_with_sources' contract and the executable cannot
/// observe the executable digest, including through linked code or a Run tape.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_without_digest(
    input: *const OsConfig,
    parameter_names: *const View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
) -> u8 {
    // SAFETY: all configuration and source storage is pinned by the caller.
    unsafe {
        run_os_with_sources::<false>(
            input,
            parameter_names,
            sources,
            entry,
            Metadata::source,
            |config, entry| launch(config, entry),
        )
    }
}

unsafe fn run_os_with_sources<const UNITS: bool>(
    input: *const OsConfig,
    parameter_names: *const View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
    launch_metadata: fn(&str, u64, bool) -> Metadata,
    run: impl Fn(&Config, hirsel_rt_kernel::process::Entry) -> u8 + Sync,
) -> u8 {
    #[cfg(feature = "prof")]
    let _profile = hirsel_rt_kernel::prof::Run::start();
    // SAFETY: input borrows the OS configuration pinned by the launcher.
    unsafe { (*input).init_wake_phases() };
    if UNITS {
        struct Shared<T>(T);
        // SAFETY: the caller pins the configuration and tables for the whole launch.
        unsafe impl<T> Sync for Shared<T> {}
        // SAFETY: the root unit borrows the pinned tables until its run returns.
        let (config, shared) = unsafe { (&*input, Shared((&*input, parameter_names, sources))) };
        let w = hirsel_rt_kernel::units::resolve_workers(config.workers, 0);
        return hirsel_rt_kernel::units::launch(
            1,
            w,
            config.root_limit,
            config.stderr_fd,
            &|| unsafe {
                let &Shared((config, names, sources)) = std::convert::identity(&shared);
                run_sourced(config, names, sources, entry, launch_metadata, &run)
            },
        );
    }
    // SAFETY: all configuration and source storage is pinned by the caller.
    unsafe {
        run_sourced(
            &*input,
            parameter_names,
            sources,
            entry,
            launch_metadata,
            &run,
        )
    }
}

// Both root launch modes share one instantiation of OS process setup.
#[inline(never)]
unsafe fn run_sourced<'a>(
    input: &'a OsConfig,
    parameter_names: *const View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
    launch_metadata: fn(&str, u64, bool) -> Metadata,
    run: impl FnOnce(&Config, hirsel_rt_kernel::process::Entry) -> u8,
) -> u8 {
    // SAFETY: the launch pins the operation and diagnostic tables.
    unsafe {
        run_sourced_with_options(
            input,
            parameter_names,
            sources,
            entry,
            launch_metadata,
            |views| launch_options::parse::<false>(views, input),
            run,
        )
    }
}

unsafe fn run_sourced_with_options<'a>(
    input: &'a OsConfig,
    parameter_names: *const View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
    launch_metadata: fn(&str, u64, bool) -> Metadata,
    options: impl FnOnce(&'a [View]) -> Result<launch_options::LaunchOptions<'a>, StartupError>,
    run: impl FnOnce(&Config, hirsel_rt_kernel::process::Entry) -> u8,
) -> u8 {
    // SAFETY: the launch pins the operation, name and source tables.
    unsafe {
        let operations = input.directory_ops.as_ref();
        run_with_sources_and_probe::<false>(
            input,
            parameter_names,
            sources,
            entry,
            |os, handle| match operations {
                Some(operations) => (operations.probe)(os, handle),
                None => Err(io::Error::from(io::ErrorKind::Unsupported)),
            },
            launch_metadata,
            options,
            run,
        )
    }
}

pub unsafe fn run_with_probe(
    input: &OsConfig,
    names: *const View,
    entry: hirsel_rt_kernel::process::Entry,
    probe: impl FnOnce(&OsProvider, u64) -> io::Result<()>,
) -> u8 {
    // SAFETY: original entry supplies no source table.
    unsafe {
        let input = &input.with_default_operations();
        run_with_sources_and_probe::<false>(
            input,
            names,
            std::ptr::null(),
            entry,
            probe,
            hirsel_rt_kernel::host::native_metadata,
            |views| launch_options::parse::<false>(views, input),
            |config, entry| launch(config, entry),
        )
    }
}
