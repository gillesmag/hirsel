//! Embedded place launch: in-process `Process` stop provider, `EmbedOsProcess`,
//! `Dialer` capture handoff, startup timeout enforcement, and worker lifecycle.
use super::{
    EmbedProgram,
    dial::OwnedClient,
    grants::{OpenedDir, ResolvedGrants, resolve_embedded_grants},
    stop::{EmbedStopProvider, StopState, notify_process_stop},
};
use hirsel_core_ids::launch::{GrantKind, Metadata};
use hirsel_rt_host::os::{OsProvider, hirsel_core_os_directory_ops};
use hirsel_rt_kernel::installed::Installed;
use hirsel_rt_kernel::run_stop::Execution;
use hirsel_rt_kernel::{
    cause,
    entry::Grant,
    process::{Config, View},
    provider::Provider,
    run_stop::EndReason,
};
use std::{
    collections::HashMap,
    os::fd::OwnedFd,
    ptr,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

// ---------------------------------------------------------------------------
// Dialer capture hook (called by `units_lang.rs::hirsel_core_conn_new`)
// ---------------------------------------------------------------------------

/// A starting place's dialer capture: armed by its `on_emit([1])`, filled by
/// the dial connection opened by that Front Unit.
#[derive(Default)]
struct DialCapture {
    armed: Option<hirsel_rt_kernel::unit::UnitKey>,
    captured: Option<OwnedClient>,
}

/// Each starting place's bridge, by its execution's address, so a connection
/// another place or host thread opens never takes a place's capture.
static DIALING: Mutex<Option<HashMap<usize, Arc<LifecycleBridge>>>> = Mutex::new(None);

fn dialing<R>(f: impl FnOnce(&mut HashMap<usize, Arc<LifecycleBridge>>) -> R) -> R {
    f(DIALING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(HashMap::new))
}

pub fn maybe_capture_dialer(client: &hirsel_rt_kernel::unit::ledger::conn::Client) {
    let Some(execution) = hirsel_rt_kernel::run_stop::current_execution() else {
        return;
    };
    let key = std::ptr::from_ref(execution).addr();
    let Some(bridge) = dialing(|d| d.get(&key).cloned()) else {
        return;
    };
    let mut dial = bridge
        .dial
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if dial.armed == Some(hirsel_rt_kernel::unit::current_key()) {
        dial.armed = None;
        if super::dial::is_dialer(client) {
            dial.captured = Some(OwnedClient::new(client.clone_client()));
        }
    }
}

/// A place's registration for its dialer capture, from before its worker
/// starts until its start returns.
struct Dialing(usize);

impl Dialing {
    fn enter(execution: &Arc<Execution>, bridge: &Arc<LifecycleBridge>) -> Self {
        let key = Arc::as_ptr(execution).addr();
        dialing(|d| d.insert(key, bridge.clone()));
        Self(key)
    }

    fn take(&self) -> Option<OwnedClient> {
        let bridge = dialing(|d| d.get(&self.0).cloned())?;
        let mut dial = bridge
            .dial
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        dial.armed = None;
        dial.captured.take()
    }
}

impl Drop for Dialing {
    fn drop(&mut self) {
        let bridge = dialing(|d| d.remove(&self.0));
        drop(bridge);
    }
}

// ---------------------------------------------------------------------------
// Embedded process state & lifecycle startup channel
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) enum LaunchStatus {
    Starting,
    Ready(u64),
    Refused(String),
    Ended { code: u32, reason: String },
}

pub(crate) struct LifecycleBridge {
    state: Mutex<LaunchStatus>,
    cv: Condvar,
    diag: Mutex<Vec<u8>>,
    on_spontaneous_end: Mutex<Option<Box<dyn FnOnce(u32, Vec<u8>) + Send>>>,
    host_stopping: AtomicBool,
    dial: Mutex<DialCapture>,
}

impl LifecycleBridge {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LaunchStatus::Starting),
            cv: Condvar::new(),
            diag: Mutex::new(Vec::new()),
            on_spontaneous_end: Mutex::new(None),
            host_stopping: AtomicBool::new(false),
            dial: Mutex::default(),
        })
    }

    pub(crate) fn set_spontaneous_end_hook(&self, hook: Box<dyn FnOnce(u32, Vec<u8>) + Send>) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let LaunchStatus::Ended { code, reason } = &*state {
            let (code, reason) = (*code, reason.as_bytes().to_vec());
            drop(state);
            hook(code, reason);
        } else {
            *self
                .on_spontaneous_end
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hook);
        }
    }

    #[expect(
        clippy::unwrap_used,
        reason = "a launch event has its fixed-width words"
    )]
    fn on_emit(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        match bytes[0] {
            1 => {
                *self
                    .dial
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = DialCapture {
                    armed: Some(hirsel_rt_kernel::unit::current_key()),
                    captured: None,
                }
            }
            2 if bytes.len() == 9 => {
                let mut g = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if matches!(*g, LaunchStatus::Starting) {
                    *g = LaunchStatus::Ready(u64::from_le_bytes(bytes[1..].try_into().unwrap()));
                    self.cv.notify_all();
                }
            }
            3 => {
                let text = String::from_utf8_lossy(&bytes[1..]).into_owned();
                let mut g = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if matches!(*g, LaunchStatus::Starting) {
                    *g = LaunchStatus::Refused(text);
                    self.cv.notify_all();
                }
            }
            4 if bytes.len() >= 17 => {
                let requested = u64::from_le_bytes(bytes[1..9].try_into().unwrap());
                let available = u64::from_le_bytes(bytes[9..17].try_into().unwrap());
                let reason = format!(
                    "PlaceCapacity(Room {{ requested: {requested}, available: {available} }})"
                );
                let mut g = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if matches!(*g, LaunchStatus::Starting) {
                    *g = LaunchStatus::Refused(reason);
                    self.cv.notify_all();
                }
            }
            _ => {}
        }
    }

    fn finish(&self, res: Result<u8, EndReason>) {
        let host_stopping = self.host_stopping.load(Ordering::Acquire);
        let (code, reason) = match res {
            Ok(0) => {
                if host_stopping {
                    (super::abi::HIRSEL_END_STOPPED, String::new())
                } else {
                    let diag = self.diag_string();
                    let msg = if diag.is_empty() {
                        "place exited unexpectedly".to_owned()
                    } else {
                        diag
                    };
                    (super::abi::HIRSEL_END_PLACE_FAILED, msg)
                }
            }
            Ok(_) => {
                let diag = self.diag_string();
                let msg = if diag.is_empty() {
                    "place failed".to_owned()
                } else {
                    diag
                };
                (super::abi::HIRSEL_END_PLACE_FAILED, msg)
            }
            Err(EndReason::RunStop(stop)) => {
                (super::abi::HIRSEL_END_RUN_STOP, stop.name().to_owned())
            }
            Err(EndReason::HostStop) => (super::abi::HIRSEL_END_STOPPED, String::new()),
        };

        let hook = {
            let mut g = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match *g {
                LaunchStatus::Starting => {
                    *g = LaunchStatus::Refused(if reason.is_empty() {
                        "place stopped before Ready".to_owned()
                    } else {
                        reason.clone()
                    });
                    self.cv.notify_all();
                    None
                }
                LaunchStatus::Refused(_) => {
                    self.cv.notify_all();
                    None
                }
                LaunchStatus::Ready(_) => {
                    *g = LaunchStatus::Ended {
                        code,
                        reason: reason.clone(),
                    };
                    self.cv.notify_all();
                    if !host_stopping {
                        self.on_spontaneous_end
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take()
                    } else {
                        None
                    }
                }
                LaunchStatus::Ended { .. } => None,
            }
        };
        if let Some(cb) = hook {
            cb(code, reason.into_bytes());
        }
    }

    fn append_diag(&self, bytes: &[u8]) {
        let mut g = self
            .diag
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if g.len() < super::account::TERMINAL_TEXT_BYTES {
            let take = bytes
                .len()
                .min(super::account::TERMINAL_TEXT_BYTES - g.len());
            g.extend_from_slice(&bytes[..take]);
        }
    }

    fn diag_string(&self) -> String {
        let diag = self
            .diag
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let text = String::from_utf8_lossy(&diag);
        let end = text.floor_char_boundary(super::account::TERMINAL_TEXT_BYTES.min(text.len()));
        text[..end].trim().to_owned()
    }
}

struct EmbedProcessState {
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    _os: Box<OsProvider>,
    _provider: Box<Provider>,
    _compiler: Option<hirsel_rt_host::entry::CompilerBinding>,
    _stop: Box<EmbedStopProvider>,
    _metadata: Box<[Grant]>,
    _net_rules: Option<Installed<hirsel_rt_host::net::RulesStorage>>,
    _secrets: Option<Installed<Vec<hirsel_rt_host::secret::Granted>>>,
    /// The Exec grants, whose children the embedder's helper holds. Closing
    /// them ends the helper, which kills and reaps every child first.
    _exec: Option<Installed<Box<[hirsel_rt_host::exec::Grant]>>>,
    grants: Vec<u64>,
    _launch: Box<Metadata>,
    diagnostic_buf: Vec<u8>,
    bridge: Arc<LifecycleBridge>,
    config: Config,
}

// SAFETY: `EmbedProcessState` is constructed on the start thread and moved once to the worker thread.
unsafe impl Send for EmbedProcessState {}

unsafe extern "C" fn embed_diagnostic(state: *mut u8, data: *const u8, len: usize) {
    // SAFETY: borrowed bytes live through this callback.
    unsafe {
        let proc = &*state.cast::<EmbedProcessState>();
        let slice = if len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(data, len)
        };
        proc.bridge.append_diag(slice);
    }
}

unsafe extern "C" fn embed_describe(state: *mut u8, cause: *const cause::Cause) -> View {
    // SAFETY: `EmbedProcessState` pins `diagnostic_buf` until the next call.
    unsafe {
        let proc = &mut *state.cast::<EmbedProcessState>();
        proc.diagnostic_buf =
            hirsel_rt_host::abi_sites::format_cause(&*cause, proc.sources).into_bytes();
        View {
            data: proc.diagnostic_buf.as_ptr(),
            len: proc.diagnostic_buf.len(),
        }
    }
}

unsafe extern "C" fn embed_emit(state: *mut u8, data: *const u8, len: usize) -> bool {
    // SAFETY: borrowed bytes live through this callback.
    unsafe {
        let proc = &*state.cast::<EmbedProcessState>();
        let slice = if len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(data, len)
        };
        proc.bridge.on_emit(slice);
        true
    }
}

#[expect(clippy::unwrap_used, reason = "an embedded build holds its compiler")]
fn build_embed_process(
    program: &EmbedProgram,
    digest: Option<[u8; 32]>,
    n_place: u64,
    resolved: ResolvedGrants,
    exec: Option<Installed<Box<[hirsel_rt_host::exec::Grant]>>>,
    bridge: Arc<LifecycleBridge>,
) -> Result<Box<EmbedProcessState>, String> {
    let mut os = Box::new(OsProvider::from_streams(None, None));
    os.resolver = hirsel_rt_host::host::resolver::Resolver::embedded();
    let dir_ops = &hirsel_core_os_directory_ops;

    let mut dir_handles = Vec::with_capacity(1 + resolved.extra_dirs.len());
    let adopt_dir = |os: &mut OsProvider, d: OpenedDir| -> Result<u64, String> {
        let path_disp = d.path.display().to_string();
        let fd: OwnedFd = d.fd;
        (dir_ops.adopt)(os, fd)
            .map(|handle| {
                if d.read_only {
                    handle | hirsel_core_ids::host_op::DIR_READ_ONLY
                } else {
                    handle
                }
            })
            .map_err(|e| {
                format!(
                    "DirUnavailable({path_disp}, {})",
                    e.raw_os_error().unwrap_or(libc::EIO)
                )
            })
    };
    dir_handles.push(adopt_dir(&mut os, resolved.store_dir)?);
    for extra in resolved.extra_dirs {
        dir_handles.push(adopt_dir(&mut os, extra)?);
    }
    // Probe openat2 / directory support on store dir (`None` uses real `OsProvider::probe_directory`).
    let probe = program.probe_dir.unwrap_or(OsProvider::probe_directory);
    probe(&os, dir_handles[0]).map_err(|e| {
        format!(
            "DirUnavailable(probe, {})",
            e.raw_os_error().unwrap_or(libc::EIO)
        )
    })?;

    let net_rules = (resolved.grant_mask & GrantKind::Net.bit() != 0)
        // SAFETY: `program.ops.net` points to immutable static `EmbedNetOps` when non-null.
        .then(|| unsafe { program.ops.net.as_ref() })
        .flatten()
        .map(|ops| (ops.build_rules)(&resolved.net_rules))
        .transpose()?;

    let secrets = (!resolved.secrets.is_empty())
        .then(|| {
            // SAFETY: `program.ops.secret` points to immutable static `EmbedSecretOps` when non-null.
            let ops = unsafe { program.ops.secret.as_ref() }
                .ok_or_else(|| "GrantMissing(Secret)".to_owned())?;
            (ops.read_all)(&resolved.secrets)
        })
        .transpose()?;

    // SAFETY: `program.ops.compiler` points to immutable static `CompilerOperations` when non-null.
    let compiler_ops = (resolved.grant_mask & GrantKind::Compiler.bit() != 0)
        .then(|| unsafe { program.ops.compiler.as_ref() })
        .flatten();
    let provider = Box::new(os.provider_with(Some(dir_ops), compiler_ops, None));
    let provider_ptr: *const Provider = &*provider;
    let stop_provider = EmbedStopProvider::new();
    let stop_ptr = stop_provider.provider_ptr();

    let mut launch = Metadata::in_process_embed(digest, program.target, n_place);
    if let Some(rev) = program.revision {
        launch = launch.with_launch_identity(Some(rev), true);
    }
    let launch = Box::new(launch);

    let mut metadata = Vec::new();
    for secret in secrets.iter().flat_map(|s| s.iter()) {
        metadata.push(Grant {
            kind: GrantKind::Secret as u8,
            provider: provider_ptr,
            handle: (secret as *const hirsel_rt_host::secret::Granted) as u64,
            terminal: false,
        });
    }
    for handle in dir_handles {
        metadata.push(Grant {
            kind: GrantKind::Dir as u8,
            provider: provider_ptr,
            handle,
            terminal: false,
        });
    }
    let compiler = compiler_ops
        .map(|ops| (ops.bind)("/usr/local/bin/hirsel".into(), None, &[]))
        .transpose()
        .map_err(|e| e.to_string())?;
    use GrantKind::{Compiler, Net, Process};
    for kind in GrantKind::MASKED {
        if resolved.grant_mask & kind.bit() != 0 {
            if (kind == Compiler && compiler.is_none()) || (kind == Net && net_rules.is_none()) {
                continue;
            }
            metadata.push(Grant {
                kind: kind as u8,
                provider: if kind == Process {
                    stop_ptr
                } else {
                    provider_ptr
                },
                handle: if kind == Compiler {
                    compiler.as_ref().unwrap().handle
                } else if kind == Net {
                    net_rules.as_ref().map_or(0, |r| r.handle())
                } else {
                    0
                },
                terminal: false,
            });
        }
    }
    metadata.extend(exec.iter().flat_map(|e| e.iter()).map(|grant| Grant {
        kind: GrantKind::Exec as u8,
        provider: provider_ptr,
        handle: std::ptr::from_ref(grant) as u64,
        terminal: false,
    }));
    if resolved.has_foreign {
        for r in program
            .parameters
            .iter()
            .filter(|r| r.is(GrantKind::Foreign))
        {
            metadata.push(Grant {
                kind: GrantKind::Foreign as u8,
                provider: ptr::null(),
                handle: r.index as u64,
                terminal: false,
            });
        }
    }
    metadata.push(Grant {
        kind: GrantKind::Args as u8,
        provider: provider_ptr,
        handle: 0,
        terminal: false,
    });
    let metadata = metadata.into_boxed_slice();

    let config = Config {
        root_limit: program.root_limit,
        args: ptr::null(),
        args_len: 0,
        grants: ptr::null(),
        grants_len: 0,
        provider: provider_ptr,
        state: ptr::null_mut(),
        diagnostic: embed_diagnostic,
        describe: Some(embed_describe),
        scheduler: hirsel_rt_kernel::tasks::SchedulerProvider::default(),
        stop_fd: -1,
        capabilities: metadata.as_ptr(),
        capabilities_len: metadata.len(),
        close_grants: None,
        launch: &*launch,
        describe_output: Some(embed_emit),
    };

    let mut state = Box::new(EmbedProcessState {
        sources: program.sources,
        _os: os,
        _provider: provider,
        _compiler: compiler,
        _stop: stop_provider,
        _metadata: metadata,
        _net_rules: net_rules,
        _secrets: secrets,
        _exec: exec,
        grants: Vec::with_capacity(program.parameters.len()),
        _launch: launch,
        diagnostic_buf: Vec::new(),
        bridge,
        config,
    });

    for req in program.parameters {
        // SAFETY: `state.config` has pinned `capabilities`.
        let h = unsafe {
            hirsel_rt_host::entry::hirsel_core_entry_grant(&state.config, req.kind, req.ordinal())
        };
        if h == 0 {
            return Err(format!(
                "GrantMissing(kind={}, index={})",
                req.kind, req.index
            ));
        }
        state.grants.push(h);
    }
    state.config.grants = state.grants.as_ptr();
    state.config.grants_len = state.grants.len();
    state.config.state = (&mut *state as *mut EmbedProcessState).cast();
    Ok(state)
}

/// Running worker handle for one embedded place generation.
pub(crate) struct LaunchedPlace {
    generation_end: Arc<Execution>,
    stop_trigger: Arc<Mutex<StopState>>,
    bridge: Arc<LifecycleBridge>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl LaunchedPlace {
    /// Step 4 of `start`: validate ISA, grants, descriptors, arm fault handler,
    /// spawn place worker, and wait up to `start_timeout_ms` for Ready + Dialer.
    #[allow(clippy::too_many_arguments)]
    #[expect(
        clippy::unwrap_used,
        reason = "the worker and launcher channels outlive each other"
    )]
    pub(crate) fn start(
        program: &EmbedProgram,
        parameter_names: &[&str],
        digest: Option<[u8; 32]>,
        n_place: u64,
        start_timeout_ms: u32,
        grants: &[u8],
        dir_bases: &[u8],
        store_dir: &[u8],
        exec_helper: &[u8],
    ) -> Result<(Self, OwnedClient, u64), String> {
        // 1. Baseline-safe ISA check (EMB-3: never reads env, never calls exit).
        crate::isa::init_embedded().map_err(|s| s.to_owned())?;

        // 2. Grants, EMB-7 target checks, dir_bases, SecretSource, descriptor StoreOverlapsDir.
        let resolved = resolve_embedded_grants(
            program.target,
            store_dir,
            dir_bases,
            grants,
            program.parameters,
            parameter_names,
            &program.ops,
        )?;
        let generation_end = Arc::new(Execution::contained());
        let exec = (!resolved.exec_grants.is_empty())
            .then(|| {
                // SAFETY: `program.ops.exec` points to immutable static `EmbedExecOps` when non-null.
                let ops = unsafe { program.ops.exec.as_ref() }
                    .ok_or_else(|| "GrantOutsideWants(Exec)".to_owned())?;
                (ops.start)(
                    &resolved.exec_grants,
                    exec_helper,
                    start_timeout_ms,
                    &generation_end,
                )
            })
            .transpose()?;

        // 3. Arm embedded fault handler (EMB-3: verifies no replacement).
        hirsel_rt_kernel::fiber::arm_embedded().map_err(|e| match e {
            hirsel_rt_kernel::fiber::ArmError::FaultHandlerReplaced => {
                "FaultHandlerReplaced".to_owned()
            }
            hirsel_rt_kernel::fiber::ArmError::SignalStack => "SignalStack".to_owned(),
        })?;

        let bridge = LifecycleBridge::new();
        let proc_state =
            build_embed_process(program, digest, n_place, resolved, exec, bridge.clone())?;
        let stop_trigger = proc_state._stop.state.clone();
        let dialing = Dialing::enter(&generation_end, &bridge);
        let gen_for_worker = generation_end.clone();
        let bridge_for_worker = bridge.clone();
        let entry = program.entry;
        let foreign_waits = program.foreign_waits;
        let foreign_pins = program.foreign_pins;

        let worker = thread::Builder::new()
            .name("hirsel-embed-place".into())
            .spawn(move || {
                let run = || -> Result<(), String> {
                    let foreign = (foreign_waits || !foreign_pins.is_empty())
                        .then(|| {
                            hirsel_rt_kernel::foreign::Plan::new(
                                foreign_waits,
                                foreign_pins,
                                proc_state._launch.foreign,
                            )
                        })
                        .transpose()
                        .map_err(|e| format!("foreign helpers: {e}"))?;
                    hirsel_rt_kernel::units::HostPool::embedded(
                        proc_state.config.root_limit,
                        foreign.as_ref(),
                        |pool, native| {
                            let (done, ended) = std::sync::mpsc::channel();
                            let run_native = native.clone();
                            let mut config = proc_state.config;
                            if let Some(scheduler) = super::measure::provider() {
                                config.scheduler = scheduler;
                            }
                            // SAFETY: the coordinator owns the config operands and native lanes
                            // until the last Unit retires and this pool joins its workers.
                            unsafe {
                                pool.admit_entry_with(
                                    gen_for_worker,
                                    config,
                                    move |config| {
                                        crate::process::run_embedded_root(
                                            config,
                                            entry,
                                            run_native.as_deref(),
                                        )
                                    },
                                    move |_, outcome| {
                                        done.send(outcome).unwrap();
                                    },
                                )
                            }
                            .map_err(|e| format!("Unit admission: {e}"))?;
                            bridge_for_worker.finish(ended.recv().unwrap());
                            drop(native);
                            Ok(())
                        },
                    )?
                };
                if let Err(reason) = run() {
                    let mut state = bridge_for_worker
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    *state = LaunchStatus::Refused(reason);
                    bridge_for_worker.cv.notify_all();
                }
                drop(proc_state);
            })
            .map_err(|e| format!("WorkerSpawn({e})"))?;

        let launched = Self {
            generation_end,
            stop_trigger,
            bridge: bridge.clone(),
            worker: Mutex::new(Some(worker)),
        };

        // Wait up to `start_timeout_ms` for Ready or Refused.
        let deadline = Instant::now() + Duration::from_millis(u64::from(start_timeout_ms));
        let status = {
            let mut g = bridge
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loop {
                match &*g {
                    LaunchStatus::Ready(max_frame) => break Ok(*max_frame),
                    LaunchStatus::Refused(reason) => break Err(reason.clone()),
                    LaunchStatus::Ended { reason, .. } => break Err(reason.clone()),
                    LaunchStatus::Starting => {
                        let now = Instant::now();
                        if now >= deadline {
                            break Err("PlaceTimedOut".to_owned());
                        }
                        let (next, _) = bridge
                            .cv
                            .wait_timeout(g, deadline - now)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        g = next;
                    }
                }
            }
        };

        match status {
            Ok(max_frame) => {
                if let Some(dialer) = dialing.take() {
                    Ok((launched, dialer, max_frame))
                } else {
                    launched.force_stop_and_join();
                    Err("DialerMissing".to_owned())
                }
            }
            Err(reason) => {
                drop(dialing.take());
                launched.force_stop_and_join();
                drop(dialing.take());
                Err(reason)
            }
        }
    }

    pub(crate) fn set_spontaneous_end_hook(&self, hook: Box<dyn FnOnce(u32, Vec<u8>) + Send>) {
        self.bridge.set_spontaneous_end_hook(hook);
    }

    /// Trigger graceful place shutdown (via `Process` stop) so in-flight group
    /// commits finish and the store closes cleanly before joining.
    pub(crate) fn stop_gracefully_and_join(&self) {
        self.bridge.host_stopping.store(true, Ordering::Release);
        notify_process_stop(&self.stop_trigger, &self.generation_end);
        if let Some(join) = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            #[expect(
                clippy::disallowed_methods,
                reason = "teardown: the worker's panic was already reported on its own thread"
            )]
            let _ = join.join();
        }
    }

    /// Force-stop a stuck or timed-out generation (stops pure Hirsel loops via
    /// `EMBED_QUANTUM` and wakes parked waiters) and join the worker thread.
    pub(crate) fn force_stop_and_join(&self) {
        self.bridge.host_stopping.store(true, Ordering::Release);
        self.generation_end.request_host_stop();
        notify_process_stop(&self.stop_trigger, &self.generation_end);
        if let Some(join) = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            #[expect(
                clippy::disallowed_methods,
                reason = "teardown: the worker's panic was already reported on its own thread"
            )]
            let _ = join.join();
        }
    }
}

#[test]
fn stopping_a_place_posts_process_tokens_only_to_its_execution() {
    use hirsel_rt_kernel::readiness::{Readies, Registered};
    let register = |execution: &Execution| {
        let waiter = Readies::for_unit(hirsel_rt_kernel::unit::UnitKey::NONE);
        // SAFETY: the caller holds both executions until both registrations drop.
        let _scope = unsafe { hirsel_rt_kernel::run_stop::ExecutionScope::enter(execution) };
        let registered = Registered::new(waiter.clone());
        (waiter, registered)
    };
    let sibling = Execution::contained();
    let (other, _registered) = register(&sibling);
    for force in [false, true] {
        let place = LaunchedPlace {
            generation_end: Arc::new(Execution::contained()),
            stop_trigger: Arc::new(Mutex::new(StopState::default())),
            worker: Mutex::new(None),
            bridge: LifecycleBridge::new(),
        };
        let (own, _registered) = register(&place.generation_end);
        let token = u64::MAX - u64::from(force);
        place.stop_trigger.lock().unwrap().tokens.insert(token);
        if force {
            place.force_stop_and_join();
        } else {
            place.stop_gracefully_and_join();
        }
        assert!(own.take(token));
        assert!(!other.take(token), "Process stop token reached a sibling");
    }
}

#[test]
fn a_place_captures_only_the_dialer_its_own_execution_opens() {
    use hirsel_rt_kernel::{run_stop::ExecutionScope, unit::ledger::UnitCtx};
    let place = Arc::new(Execution::contained());
    let sibling = Execution::contained();
    let bridge = LifecycleBridge::new();
    let dialing = Dialing::enter(&place, &bridge);
    bridge.on_emit(&[1]);
    let mut unit = UnitCtx::unfunded();
    let rows = &super::dial::DIAL_ROWS;
    let opened: Vec<_> = (0..3)
        .map(|_| unit.conn_open(16, 40, 0, 40, rows))
        .collect();
    // A host thread and a sibling place open connections while the place is armed.
    maybe_capture_dialer(&opened[0].1);
    {
        // SAFETY: `sibling` outlives this scope.
        let _scope = unsafe { ExecutionScope::enter(&sibling) };
        maybe_capture_dialer(&opened[1].1);
    }
    {
        // SAFETY: `place` outlives this scope.
        let _scope = unsafe { ExecutionScope::enter(&place) };
        maybe_capture_dialer(&opened[2].1);
    }
    let captured = dialing.take().expect("the place's own dialer");
    assert!(Arc::ptr_eq(&captured.client().0, &opened[2].1.0));
    drop(captured);
    for (_inbox, client) in opened {
        let _ = unit.drop_client(client);
    }
}

#[test]
fn embedded_place_retires_parked_units_and_idle_peer_before_restart() {
    use hirsel_rt_kernel::units::{self, HostCall};
    use std::sync::atomic::AtomicUsize;

    if hirsel_test_platform::process::run_isolated(
        "embed::launch::embedded_place_retires_parked_units_and_idle_peer_before_restart",
    ) {
        return;
    }
    static COMPLETED: AtomicUsize = AtomicUsize::new(0);
    static STACK: AtomicUsize = AtomicUsize::new(0);
    static POLLER: Mutex<Option<std::sync::Weak<hirsel_rt_reactor::Poller>>> = Mutex::new(None);
    unsafe extern "C" fn entry(
        _: *mut hirsel_rt_kernel::Context,
        config: *const Config,
        _: *mut hirsel_rt_kernel::process::MainResult,
    ) -> u8 {
        let idle = || {
            hirsel_rt_kernel::worker_fault::current_slot()
                .unwrap()
                .idle_ptr()
        };
        let root_target = idle();
        assert!(!root_target.is_null());
        let (ready, parked) = std::sync::mpsc::channel();
        units::spawn_language_job(units::one_turn(move || {
            assert!(idle().is_null());
            let stack_byte = 0u8;
            STACK.store((&raw const stack_byte).addr(), Ordering::Release);
            let mut sockets = hirsel_rt_reactor::Sockets::default();
            *POLLER.lock().unwrap() = Some(Arc::downgrade(&sockets.poller().unwrap()));
            let name = units::off_slot(HostCall::PeerWait, || {
                std::thread::current().name().unwrap().to_owned()
            });
            assert_eq!(name, "hirsel-peer");
            ready.send(()).unwrap();
            while !hirsel_rt_kernel::run_stop::is_ended() {
                units::park(None);
            }
            COMPLETED.fetch_add(1, Ordering::Release);
        }));
        units::off_slot(HostCall::Bounded, move || parked.recv().unwrap());
        assert_eq!(idle(), root_target);
        // SAFETY: the compiled entry contract pins the configuration and its callbacks.
        let config = unsafe { &*config };
        let emit = |bytes: &[u8]| unsafe {
            (config.describe_output.unwrap())(config.state, bytes.as_ptr(), bytes.len())
        };
        emit(&[1]);
        let server = super::dial::server::DialServer::bind_and_capture();
        emit(&[2, 64, 0, 0, 0, 0, 0, 0, 0]);
        while !hirsel_rt_kernel::run_stop::is_ended() {
            std::thread::yield_now();
        }
        drop(server);
        0
    }

    let program = EmbedProgram {
        manifest: b"",
        target: hirsel_rt_host::host::HOST_TARGET.triple(),
        root_limit: 64 << 20,
        parameters: &[],
        parameter_names: &[],
        revision: None,
        place: true,
        foreign_waits: false,
        foreign_pins: &[],
        sources: ptr::null(),
        entry,
        probe_dir: None,
        ops: super::EmbedGrantOps::all(),
    };
    let store = tempfile::tempdir().unwrap();
    let mut previous_key = None;
    for generation in 1..=2 {
        let (place, client, frame) = LaunchedPlace::start(
            &program,
            &[],
            None,
            1 << 20,
            10_000,
            b"",
            b"",
            store.path().as_os_str().as_encoded_bytes(),
            b"",
        )
        .unwrap();
        assert_eq!(frame, 64);
        let pool = units::pool();
        let parked = pool.units.get(1).unwrap();
        assert_eq!(parked.phase(), units::PARKED);
        assert_ne!(previous_key, Some(parked.port().key()));
        previous_key = Some(parked.port().key());
        let pool_owner = Arc::downgrade(&pool);
        let memory_owner = Arc::downgrade(&pool.memory);
        drop((parked, pool, client));
        let page_bytes = hirsel_rt_kernel::extent::page_bytes();
        let stack_page = STACK.load(Ordering::Acquire) / page_bytes * page_bytes;
        let mapped = || {
            // SAFETY: mincore queries this page address without dereferencing it.
            unsafe { libc::mincore(stack_page as *mut _, page_bytes, &mut 0) }
        };
        assert_eq!(mapped(), 0);
        let poller = POLLER.lock().unwrap().take().unwrap();
        assert!(poller.upgrade().is_some());
        place.force_stop_and_join();
        assert!(poller.upgrade().is_none());
        assert_eq!(mapped(), -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ENOMEM)
        );
        assert_eq!(COMPLETED.load(Ordering::Acquire), generation);
        assert!(pool_owner.upgrade().is_none());
        assert!(memory_owner.upgrade().is_none());
    }
}
