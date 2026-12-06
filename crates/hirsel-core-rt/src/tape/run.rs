//! Run tapes are owned by process startup. Main receives only substitutes;
//! Replay constructs its grants from the entry signature, with no host provider.
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_host::host_file;
use hirsel_rt_kernel::cause;
pub(crate) mod identities;
mod start;
use hirsel_tape_format::launch::{read_launch, write_launch};
use start::{on_pool, pinned_replay};

const PINNED_REPLAY: u64 = 3;

use super::*;
use crate::process;
use hirsel_core_ids::launch::Metadata;
use hirsel_rt_host::entry::{self, OsConfig};
use hirsel_rt_kernel::process::{Entry, NOT_STARTED};
use hirsel_rt_kernel::{
    Context,
    abi_sites::SourceTable,
    cause::Cause,
    causes,
    entry::Grant,
    process::{Config, MainResult, View},
};
#[cfg(feature = "testing")]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    ffi::{CStr, OsStr},
    os::unix::ffi::OsStrExt,
    path::Path,
};

mod startup;
pub(in crate::tape) use startup::update_static_grant;
use startup::{Prepared, RestoreRun, push_capability};

type DescribeOutput = unsafe extern "C" fn(*mut u8, *const u8, usize) -> bool;

struct Run {
    entry: Entry,
    requirements: *const hirsel_rt_kernel::entry::Requirement,
    names: *const View,
    requirements_len: usize,
    path: Vec<u8>,
    identity: Vec<u8>,
    revision: [u8; 32],
    /// The build digest the driver gave this executable: its objects,
    /// runtime, toolchain, engine and link mode, without the launch policy.
    build: [u8; 32],
    mode: u64,
    sources: *const SourceTable,
    stderr: i32,
    diagnostic: Vec<u8>,
    stop: Option<u8>,
    record_truncated: Option<(u64, IoError)>,
    units: bool,
    grants: Vec<u64>,
    /// Static capability table for single-unit taped runs (`!units`), avoiding
    /// dynamic grant lookup on every root capability call.
    providers: Vec<Box<Provider>>,
    capabilities: Vec<Grant>,
    /// The Cred grants the run's capabilities designate, at stable addresses.
    creds: Vec<Box<hirsel_rt_host::cred::Granted>>,
    replay: Option<ReplayInput>,
    prepared: Option<Prepared>,
    /// How the root finished and its outcome, until `finish_root` adds the
    /// root limit's charge and ends the tape.
    ending: Option<(Tape, Finish, Args)>,
    sink: Box<hirsel_rt_host::os::OsProvider>,
    launch: Box<Metadata>,
    describe_output: Option<(DescribeOutput, *mut u8)>,
    describe_tape: (Provider, u64),
    host: *const std::sync::Arc<entry::ServingStartup>,
    record_id: Option<[u8; 16]>,
}

unsafe extern "C" fn write_describe(state: *mut u8, request: *mut Request, _: u64) -> Step {
    // SAFETY: Run pins the original launch callback/state and the request's bytes.
    unsafe {
        let run = &*state.cast::<Run>();
        let bytes = &(*request).buffer;
        let written = run
            .describe_output
            .is_some_and(|(write, state)| write(state, bytes.data, bytes.len));
        done(Outcome {
            written: if written { bytes.len as u64 } else { 0 },
            error: if written {
                IoError::OK
            } else {
                IoError { tag: 5, code: 0 }
            },
            ..Outcome::default()
        })
    }
}

unsafe extern "C" fn emit_describe(state: *mut u8, bytes: *const u8, len: usize) -> bool {
    // SAFETY: process startup pins Run; the private transport pins its output.
    unsafe {
        let (p, h) = (*state.cast::<Run>()).describe_tape;
        let mut r = request(
            STDOUT,
            0,
            h,
            &[],
            Buffer {
                data: bytes.cast_mut(),
                len,
                capacity: 0,
            },
        );
        if (p.wait)(p.state, &mut r, 0).kind != WAIT_READY {
            return false;
        }
        let step = (p.issue)(p.state, &mut r, 0);
        if step.kind != STEP_DONE {
            return false;
        }
        let out = (p.deliver)(p.state, &mut r, step.outcome);
        out.status == 0 && out.error == IoError::OK
    }
}

unsafe extern "C" fn diagnostic(state: *mut u8, bytes: *const u8, len: usize) {
    // SAFETY: the process pins Run and the caller pins this diagnostic view.
    unsafe {
        hirsel_rt_host::os::diagnostic((*state.cast::<Run>()).stderr, bytes, len);
    }
}
unsafe extern "C" fn describe(state: *mut u8, cause: *const Cause) -> View {
    // SAFETY: the source binder and cause stay pinned through reporting.
    unsafe {
        let run = &mut *state.cast::<Run>();
        run.diagnostic = hirsel_rt_host::abi_sites::format_cause(&*cause, run.sources).into_bytes();
        View {
            data: run.diagnostic.as_ptr(),
            len: run.diagnostic.len(),
        }
    }
}
fn refused(run: &mut Run, error: OpenError) -> u8 {
    if run.mode != 0
        && let OpenError::Refused(Refusal::Damaged(block)) = error
    {
        let line = format!("replay: Damaged at block {block}\n");
        // SAFETY: stderr is borrowed for this diagnostic.
        unsafe { hirsel_rt_host::os::diagnostic(run.stderr, line.as_ptr(), line.len()) };
        run.stop = Some(1);
        return 1;
    }
    let reason = match error {
        OpenError::Refused(Refusal::Code) => "code".to_owned(),
        OpenError::Refused(Refusal::Build) => "build".to_owned(),
        OpenError::Refused(Refusal::Revision) => "revision".to_owned(),
        OpenError::Refused(Refusal::Arg) => "arg".to_owned(),
        OpenError::Refused(Refusal::Limit) => "limit".to_owned(),
        OpenError::Refused(Refusal::Damaged(block)) => format!("damaged block {block}"),
        OpenError::Refused(Refusal::HeaderTooLarge) => "header too large".to_owned(),
        OpenError::Refused(Refusal::NoUnit) => "--unit names no stream of the tape".to_owned(),
        OpenError::Unreadable(Fault::Truncated(at)) => format!("truncated at {at}"),
        OpenError::Unreadable(Fault::Damaged(block)) => format!("damaged block {block}"),
        OpenError::Unreadable(Fault::Corrupt) => "corrupt".to_owned(),
        OpenError::Unreadable(other) => format!("{other}"),
        OpenError::Io(e) => format_io_error(e),
    };
    let line = if run.mode != 0 {
        format!("replay: refused: {reason}\n")
    } else {
        format!("record: refused: {reason}\n")
    };
    // SAFETY: configured fd is borrowed through this call, line owns its bytes.
    unsafe {
        hirsel_rt_host::os::diagnostic(run.stderr, line.as_ptr(), line.len());
    }
    run.stop = Some(if run.mode != 0 { 2 } else { NOT_STARTED });
    1
}

fn format_io_error(e: IoError) -> String {
    match e.tag {
        1 => "not found".to_owned(),
        2 => "denied".to_owned(),
        3 => "exists".to_owned(),
        4 => "closed".to_owned(),
        _ if e.code != 0 => format!("os error {}", e.code),
        _ => format!("io ({}, {})", e.tag, e.code),
    }
}

/// One line per truncated stream, by spawn-index path compared numerically.
fn report_truncation(stderr: i32) {
    use super::writer::Cut;
    for (path, at, why) in super::writer::take_cuts() {
        let why = match why {
            Cut::Io(err) => format_io_error(err),
            Cut::Queue => "the recording queue is full".to_owned(),
            Cut::Entry(what) => what.to_owned(),
        };
        let unit = super::writer::unit_name(&path);
        let line = format!("record: truncated at {at} in {unit}: {why}\n");
        // SAFETY: the launcher keeps stderr open for the duration of the run.
        unsafe { hirsel_rt_host::os::diagnostic(stderr, line.as_ptr(), line.len()) };
    }
}

fn stopped(run: &mut Run, message: impl std::fmt::Display) -> u8 {
    let line = if run.mode != 0 {
        format!("replay: {message}\n")
    } else {
        format!("tape: {message}\n")
    };
    // SAFETY: configured fd is borrowed through this call, line owns its bytes.
    unsafe {
        hirsel_rt_host::os::diagnostic(run.stderr, line.as_ptr(), line.len());
    }
    run.stop = Some(if run.mode != 0 { 1 } else { NOT_STARTED });
    1
}
#[cfg(feature = "testing")]
static NO_HOST_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Count calls to the refuse-all provider in a standalone replay test process.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_test_replay_provider_calls() -> usize {
    NO_HOST_CALLS.load(Ordering::Relaxed)
}

unsafe extern "C" fn refuse_wait(_: *mut u8, _: *mut Request, _: u64) -> Wait {
    #[cfg(feature = "testing")]
    NO_HOST_CALLS.fetch_add(1, Ordering::Relaxed);
    Wait::default()
}
unsafe extern "C" fn refuse_issue(_: *mut u8, _: *mut Request, _: u64) -> Step {
    #[cfg(feature = "testing")]
    NO_HOST_CALLS.fetch_add(1, Ordering::Relaxed);
    done(REFUSED)
}
unsafe extern "C" fn refuse_resume(_: *mut u8, _: *mut Request, _: u64) -> Step {
    #[cfg(feature = "testing")]
    NO_HOST_CALLS.fetch_add(1, Ordering::Relaxed);
    done(REFUSED)
}
unsafe extern "C" fn refuse_abort(_: *mut u8, _: *mut Request, _: u64, _: u8) -> Outcome {
    #[cfg(feature = "testing")]
    NO_HOST_CALLS.fetch_add(1, Ordering::Relaxed);
    REFUSED
}
unsafe extern "C" fn refuse_deliver(_: *mut u8, _: *mut Request, o: Outcome) -> Outcome {
    #[cfg(feature = "testing")]
    NO_HOST_CALLS.fetch_add(1, Ordering::Relaxed);
    o
}
pub(super) const NO_HOST: Provider = Provider {
    state: ptr::null_mut(),
    wait: refuse_wait,
    issue: refuse_issue,
    resume: refuse_resume,
    abort: refuse_abort,
    deliver: refuse_deliver,
};
/// Build a portable Run outcome, excluding diagnostic sites (R9).
unsafe fn ending(context: *const Context, failed: u8, result: &MainResult) -> (Finish, Args) {
    // SAFETY: the run owns its cause chain until process reporting completes.
    unsafe {
        if failed == 0 {
            let exit = match result.kind {
                0 => 0u32,
                2 if (1..=100).contains(&result.exit) => u32::from(result.exit),
                _ => 1,
            };
            return (Finish::Returned, Args::of(&exit.to_le_bytes()));
        }
        let items = (*context)
            .causes
            .iter()
            .map(|cause| {
                let text = cause.message().map(|m| {
                    if m.len == 0 {
                        &[][..]
                    } else {
                        std::slice::from_raw_parts(m.data, m.len as usize)
                    }
                });
                (cause.kind(), text)
            })
            .collect::<Vec<_>>();
        let how = if items.first().is_some_and(|c| c.0 == cause::CANCELLED) {
            Finish::Cancelled
        } else {
            Finish::Failed
        };
        (how, Ending::causes(items))
    }
}
fn tape_directory<'a>(
    sink: &mut hirsel_rt_host::os::OsProvider,
    path: &'a [u8],
) -> Result<(Inner, &'a [u8]), String> {
    let path = Path::new(OsStr::from_bytes(path));
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path.file_name().ok_or("expected a tape file path")?;
    let handle = sink.grant(parent).map_err(|e| e.to_string())?;
    // The tape is opened beneath its directory, as every Dir open is. A host
    // or sandbox without openat2 refuses here, before the run, by name.
    if let Err(e) = sink.probe_directory(handle)
        && e.raw_os_error() == Some(libc::ENOSYS)
    {
        return Err(
            "the tape directory requires openat2 (Linux 5.6 or later, permitted by the sandbox)"
                .to_owned(),
        );
    }
    Ok((
        Inner {
            provider: sink.provider(),
            handle,
        },
        name.as_bytes(),
    ))
}

impl Run {
    fn push_capability(
        &mut self,
        kind: u8,
        provider: Provider,
        handle: u64,
        terminal: bool,
    ) -> u64 {
        push_capability(
            &mut self.providers,
            &mut self.capabilities,
            kind,
            provider,
            handle,
            terminal,
        )
    }
}

#[expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "a prepared run holds its tape and checked secret policies"
)]
unsafe extern "C" fn invoke(
    context: *mut Context,
    config: *const Config,
    result: *mut MainResult,
) -> u8 {
    // SAFETY: process startup pins Config, Run, the entry and all borrowed tables.
    unsafe {
        let run = &mut *(*config).state.cast::<Run>();
        let Prepared {
            tape,
            startup,
            launch_revision,
            helpers,
            abort,
        } = run.prepared.take().unwrap();
        // Every helper stream replays as its own unit from its entry, beside
        // the root and not at its spawn.
        if let Some((streams, shared)) = helpers {
            super::helper_replay::start(context, streams, &shared, abort);
        }
        let (launch, managed) = if run.mode == 0 {
            ((*(*config).launch).clone(), !run.host.is_null())
        } else {
            match read_launch(&startup.arg, launch_revision) {
                Ok((launch, managed, build)) => {
                    if build != run.build {
                        let label = b"replay: build differs\n";
                        hirsel_rt_host::os::diagnostic(run.stderr, label.as_ptr(), label.len());
                    }
                    (launch, managed)
                }
                Err(_) => return stopped(run, Fault::Corrupt),
            }
        };
        *run.launch = launch;
        if run.launch.is_describe() || run.launch.is_wake() {
            let source = if run.mode == 0 {
                Provider {
                    state: (run as *mut Run).cast(),
                    issue: write_describe,
                    ..NO_HOST
                }
            } else {
                NO_HOST
            };
            run.describe_tape =
                match tape.on_tape_stream(format::StreamGrant::Stdout, (source, 0), false) {
                    Ok((p, h, _)) => (p, h),
                    Err(f) => return stopped(run, f),
                };
        }
        if tape.revision_differs() {
            let label = b"replay: revision differs\n";
            hirsel_rt_host::os::diagnostic(run.stderr, label.as_ptr(), label.len());
        }
        let grants = startup.grants;
        let replay_net_rules = (!grants.net_rules.is_empty())
            .then(|| hirsel_rt_host::net::RulesStorage::new(grants.net_rules));
        let replay_env = grants.env.map(hirsel_rt_host::env::Env::new);
        let files = host_file::files(context);
        (*files).secret_mac_tape = Some(tape.secret_mac());
        let mut secret_grants = grants.secret_grants.into_iter();
        let mut cred_grants = grants.cred_grants.into_iter();
        if !run.units && (*config).capabilities_len != 0 {
            run.capabilities
                .extend_from_slice(std::slice::from_raw_parts(
                    (*config).capabilities,
                    (*config).capabilities_len,
                ));
        }
        for i in 0..run.requirements_len {
            let req = &*run.requirements.add(i);
            if req.is(GrantKind::Loader) {
                return stopped(run, "Loader grant recording and replay are unavailable");
            }
            if req.is(GrantKind::Compiler) {
                return stopped(run, "Compiler grant recording and replay are unavailable");
            }
            if req.is(GrantKind::TelemetrySource) {
                return stopped(run, "the Telemetry Unit is outside every tape");
            }
            if req.is(GrantKind::Places) || req.is(GrantKind::Seed) {
                return stopped(
                    run,
                    "Places and Seed grant recording and replay are unavailable",
                );
            }
            let source = entry::hirsel_core_entry_grant(config, req.kind, req.index);
            let dir_right = hirsel_core_ids::host_op::DIR_READ_ONLY;
            let value = if req.is(GrantKind::Args) {
                let mut argv = Vec::new();
                for n in 0..(*config).args_len {
                    let b = &*(*config).args.add(n);
                    argv.push(if b.len == 0 {
                        &[][..]
                    } else {
                        std::slice::from_raw_parts(b.data, b.len)
                    });
                }
                match tape.on_tape_args(&argv) {
                    Ok(v) => (*files).registry.vector(v),
                    Err(f) => return stopped(run, f),
                }
            } else if req.is(GrantKind::Foreign) || req.is(GrantKind::Telemetry) {
                // A contained Foreign[I] is a marker with no provider; its
                // calls are recomputed on replay (FFI-14), so nothing is taped.
                // A Telemetry names the unit's sink, which no replay point reads.
                source
            } else {
                let (provider, handle) = if run.mode == 0 {
                    (
                        *entry::hirsel_core_capability_provider(context, source & !dir_right),
                        entry::hirsel_core_capability_handle(context, source & !dir_right),
                    )
                } else {
                    (*(*config).provider, 0)
                };
                let kind = format::GrantKind::from_tag(req.kind);
                let taped = if kind == Some(format::GrantKind::Dir) {
                    let read_only = source & dir_right != 0;
                    tape.grant(
                        format::GrantBody::Dir { read_only },
                        Some((provider, handle)),
                    )
                    .map(|(p, h, stored)| (p, h, stored == [1]))
                } else if let Some(stream) = kind.and_then(format::StreamGrant::of) {
                    let terminal = run.mode == 0
                        && (*(*config).capabilities.add((source - 1) as usize)).terminal;
                    tape.on_tape_stream(stream, (provider, handle), terminal)
                } else if kind == Some(format::GrantKind::Exec) {
                    tape.on_tape_exec((provider, handle))
                        .map(|(p, h)| (p, h, false))
                } else if let Some(bare) = kind.and_then(format::BareGrant::of) {
                    tape.on_tape(bare, (provider, handle))
                        .map(|(p, h)| (p, h, false))
                } else {
                    return stopped(run, format_args!("grant kind {} has no tape", req.kind));
                };
                match taped {
                    Ok((p, h, flag)) => {
                        if req.is(GrantKind::Net) {
                            if run.mode != 0 && !run.launch.is_describe() {
                                let Some(rules) = &replay_net_rules else {
                                    return stopped(run, Fault::Corrupt);
                                };
                                tape.bind_replay_net_rules(h, rules.handle());
                            }
                            (*files).net_tape = Some(hirsel_rt_host::net::SocketTape::new(p, h));
                        }
                        if req.is(GrantKind::Exec) {
                            (*files).net_tape = Some(hirsel_rt_host::net::SocketTape::new(p, h));
                        }
                        if req.is(GrantKind::Secret) {
                            let mut secret = if run.launch.is_describe() {
                                hirsel_rt_host::secret::Secret::new(
                                    hirsel_rt_host::secret::Origin::root(
                                        hirsel_rt_host::secret::Made::Granted(0),
                                    ),
                                    hirsel_core_net::SecretPolicy::default(),
                                    None,
                                    None,
                                )
                            } else if run.mode == 0 {
                                (*(handle as *const hirsel_rt_host::secret::Granted))
                                    .secret
                                    .clone()
                            } else {
                                let Some(record) = secret_grants.next() else {
                                    return stopped(run, Fault::Corrupt);
                                };
                                let name = hirsel_rt_host::tls::view_bytes(&*run.names.add(i));
                                if record.parameter.as_bytes() != name {
                                    return stopped(run, Fault::Corrupt);
                                }
                                hirsel_rt_host::secret::Secret::new(
                                    hirsel_rt_host::secret::Origin::root(
                                        hirsel_rt_host::secret::Made::Granted(0),
                                    ),
                                    hirsel_core_net::SecretPolicy::parse(&record.policy).unwrap(),
                                    None,
                                    None,
                                )
                            };
                            secret.origin = hirsel_rt_host::secret::Origin::root(
                                hirsel_rt_host::secret::Made::Granted(ordinal_of(h) as u64),
                            );
                            (*files)
                                .registry
                                .run_grants()
                                .secrets()
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .register(secret)
                        } else if req.is(GrantKind::Cred) && !run.launch.is_describe() {
                            let granted = if run.mode == 0 {
                                (*(handle as *const hirsel_rt_host::cred::Granted)).with_handle(h)
                            } else {
                                let Some(record) = cred_grants.next() else {
                                    return stopped(run, Fault::Corrupt);
                                };
                                let name = hirsel_rt_host::tls::view_bytes(&*run.names.add(i));
                                if record.parameter.as_bytes() != name {
                                    return stopped(run, Fault::Corrupt);
                                }
                                let Some(granted) =
                                    hirsel_rt_host::cred::Granted::replay(record, h)
                                else {
                                    return stopped(run, Fault::Corrupt);
                                };
                                granted
                            };
                            // Fetches carry the tape's handle. Replay reaches no source.
                            let granted = Box::new(granted);
                            let pointer = &*granted as *const hirsel_rt_host::cred::Granted as u64;
                            run.creds.push(granted);
                            if !run.units {
                                run.push_capability(GrantKind::Cred as u8, p, pointer, false)
                            } else {
                                (*files)
                                    .registry
                                    .host_grant(p, pointer, GrantKind::Cred as u8)
                            }
                        } else if req.is(GrantKind::Env) {
                            let handle = if run.launch.is_describe() || run.mode == 0 {
                                handle
                            } else {
                                let Some(env) = &replay_env else {
                                    return stopped(run, Fault::Corrupt);
                                };
                                env.handle()
                            };
                            if !run.units {
                                run.push_capability(GrantKind::Env as u8, p, handle, false)
                            } else {
                                (*files)
                                    .registry
                                    .host_grant(p, handle, GrantKind::Env as u8)
                            }
                        } else if req.is(GrantKind::Dir) {
                            let right = if flag { dir_right } else { 0 };
                            if !run.units {
                                run.push_capability(GrantKind::Dir as u8, p, h | right, false)
                                    | right
                            } else {
                                (*files).registry.grant(p, h) | right
                            }
                        } else if !run.units {
                            run.push_capability(req.kind, p, h, flag)
                        } else {
                            (*files).registry.grant_with_terminal(
                                p,
                                h,
                                host_file::Terminal::of(flag),
                            )
                        }
                    }
                    Err(f) => return stopped(run, f),
                }
            };
            run.grants.push(value);
        }
        if secret_grants.next().is_some() || cred_grants.next().is_some() {
            return stopped(run, Fault::Corrupt);
        }
        let tape = std::sync::Arc::new(tape);
        if managed {
            let units = run.units;
            let providers = &mut run.providers;
            let capabilities = &mut run.capabilities;
            let mut register_dir = |p: Provider, h: u64| {
                if !units {
                    push_capability(providers, capabilities, GrantKind::Dir as u8, p, h, false)
                } else {
                    (*files).registry.grant(p, h)
                }
            };
            if let Err(fault) = super::managed::install(
                context,
                config,
                run.host.as_ref(),
                &run.launch,
                &tape,
                &mut register_dir,
            ) {
                return stopped(run, fault);
            }
        }
        let mut substituted = *config;
        substituted.grants = run.grants.as_ptr();
        substituted.grants_len = run.grants.len();
        substituted.launch = &*run.launch;
        if !run.units {
            substituted.capabilities = run.capabilities.as_ptr();
            substituted.capabilities_len = run.capabilities.len();
        }
        let failed = {
            let _restore = (!run.units)
                .then(|| RestoreRun::enter(context, &substituted, &mut run.capabilities));
            (run.entry)(context, &substituted, result)
        };
        (*files).managed_front = None;
        let tape = std::sync::Arc::into_inner(tape).expect("guest returned its tape");
        let (how, outcome) = ending(context, failed, &*result);
        run.ending = Some((tape, how, outcome));
        failed
    }
}

/// Startup entry for a recording build (`hirsel build --set build.recording=true` / `hirsel run --record`).
/// Reads and removes `HIRSEL_RECORD` before any grant snapshot is taken.
/// With HIRSEL_RECORD unset, forward to the ordinary runtime entry.
/// # Safety
/// The generated config, names, source tables, entry, 32-byte revision and
/// 32-byte build digest stay pinned for the call. Identity is a NUL-terminated native string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_recording(
    input: *const OsConfig,
    names: *const View,
    sources: *const SourceTable,
    entry: Entry,
    identity: *const libc::c_char,
    revision: *const [u8; 32],
    build: *const [u8; 32],
) -> u8 {
    // SAFETY: the caller pins every startup operand for the call.
    unsafe { run_recording::<false>(input, names, sources, entry, identity, revision, build) }
}

/// Recording entry for a program whose ordinary run can spawn helper units.
/// `descriptors` is the link's descriptor index and `spawns` its spawn table
/// ([`identities`]).
///
/// # Safety
/// As hirsel_core_os_run_recording; `descriptors` and `spawns` are pinned for
/// the process.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_recording_with_units(
    input: *const OsConfig,
    names: *const View,
    sources: *const SourceTable,
    entry: Entry,
    identity: *const libc::c_char,
    revision: *const [u8; 32],
    build: *const [u8; 32],
    descriptors: *const u64,
    spawns: *const u64,
) -> u8 {
    // SAFETY: the caller pins every startup operand for the call.
    unsafe {
        identities::install(descriptors);
        identities::install_spawns(spawns);
        run_recording::<true>(input, names, sources, entry, identity, revision, build)
    }
}

unsafe fn run_recording<const UNITS: bool>(
    input: *const OsConfig,
    names: *const View,
    sources: *const SourceTable,
    entry: Entry,
    identity: *const libc::c_char,
    revision: *const [u8; 32],
    build: *const [u8; 32],
) -> u8 {
    // SAFETY: process startup is single-threaded before any task or grant snapshot.
    unsafe {
        let _laws = crate::law::Run::start(sources);
        if let Some((path, mode, unit)) = pinned_replay(&*input) {
            if !start::telemetry() {
                return NOT_STARTED;
            }
            #[cfg(feature = "prof")]
            let _profile = hirsel_rt_kernel::prof::Run::start_replay();
            return on_pool(UNITS, input, &|input| {
                run_taped(
                    input,
                    names,
                    sources,
                    entry,
                    path.clone(),
                    mode,
                    identity,
                    revision,
                    build,
                    None,
                    unit.clone(),
                    UNITS,
                )
            });
        }
        let path = std::env::var_os("HIRSEL_RECORD");
        let id = std::env::var_os("HIRSEL_RECORD_ID");
        std::env::remove_var("HIRSEL_RECORD");
        std::env::remove_var("HIRSEL_RECORD_ID");
        let Some(path) = path else {
            return if UNITS {
                entry::hirsel_core_os_run_with_units(input, names, sources, entry, false)
            } else {
                entry::hirsel_core_os_run_with_sources(input, names, sources, entry)
            };
        };
        if !start::telemetry() {
            return NOT_STARTED;
        }
        let record_id = match id {
            None => None,
            Some(id) => match entry::prepare_hex(id.as_os_str().as_bytes()) {
                Ok(id) => Some(id),
                Err(_) => return NOT_STARTED,
            },
        };
        #[cfg(feature = "prof")]
        let _profile = hirsel_rt_kernel::prof::Run::start();
        super::panic_trace::install();
        super::writer::start();
        // Each helper unit's recorder writes its own stream of this file.
        let status = on_pool(UNITS, input, &|input| {
            run_taped(
                input,
                names,
                sources,
                entry,
                path.as_os_str().as_bytes().to_vec(),
                0,
                identity,
                revision,
                build,
                record_id,
                None,
                UNITS,
            )
        });
        super::writer::flush();
        report_truncation((*input).stderr_fd);
        status
    }
}

/// Launcher-only replay entry (`hirsel replay --tape PATH [--diagnose]`).
/// Replay is never reachable from the program's environment.
/// # Safety
/// The generated config, names, source tables, entry, 32-byte revision and
/// 32-byte build digest stay pinned for the call. Path and identity are NUL-terminated native strings.
/// `descriptors` and `spawns` are null, or, for a program that spawns units,
/// the link's static descriptor index and spawn table, as the recording
/// entry takes them: a replayed spawn names its helper by the same rows.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_replay(
    input: *const OsConfig,
    names: *const View,
    sources: *const SourceTable,
    entry: Entry,
    path: *const libc::c_char,
    mode: u64,
    identity: *const libc::c_char,
    revision: *const [u8; 32],
    build: *const [u8; 32],
    descriptors: *const u64,
    spawns: *const u64,
) -> u8 {
    // SAFETY: this is the generated process entry, before the profiler or pool starts.
    if !unsafe { start::telemetry() } {
        return NOT_STARTED;
    }
    #[cfg(feature = "prof")]
    let _profile = hirsel_rt_kernel::prof::Run::start_replay();
    // SAFETY: every pointer is a borrowed generated startup operand.
    unsafe {
        identities::install(descriptors);
        identities::install_spawns(spawns);
        let path = CStr::from_ptr(path).to_bytes().to_vec();
        let units = !spawns.is_null();
        on_pool(units, input, &|input| {
            run_taped(
                input,
                names,
                sources,
                entry,
                path.clone(),
                mode,
                identity,
                revision,
                build,
                None,
                None,
                units,
            )
        })
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn run_taped(
    input: *const OsConfig,
    names: *const View,
    sources: *const SourceTable,
    entry: Entry,
    path: Vec<u8>,
    mode: u64,
    identity: *const libc::c_char,
    revision: *const [u8; 32],
    build: *const [u8; 32],
    record_id: Option<[u8; 16]>,
    unit: Option<Vec<u8>>,
    units: bool,
) -> u8 {
    // SAFETY: every pointer is a borrowed generated startup operand.
    unsafe {
        super::replay_delivery::outputs::start(mode);
        let input = &*input;
        let sink = match (
            entry::duplicate_stream(input.stderr_fd, libc::STDERR_FILENO),
            entry::duplicate_stream(input.stderr_fd, libc::STDERR_FILENO),
        ) {
            (Ok(out), Ok(err)) => Box::new(hirsel_rt_host::os::OsProvider::from_streams(out, err)),
            _ => return NOT_STARTED,
        };
        let stderr = sink.stderr_fd();
        let mut run = Run {
            entry,
            requirements: input.parameters,
            names,
            requirements_len: input.parameters_len,
            path,
            identity: CStr::from_ptr(identity).to_bytes().to_vec(),
            revision: *revision,
            build: *build,
            mode,
            sources,
            stderr,
            diagnostic: vec![],
            stop: None,
            record_truncated: None,
            units,
            grants: vec![],
            providers: vec![],
            capabilities: vec![],
            creds: vec![],
            sink,
            launch: Box::new(Metadata::source(
                "",
                hirsel_core_ids::launch::DEFAULT_N_PLACE,
                false,
            )),
            describe_output: None,
            describe_tape: (NO_HOST, 0),
            host: ptr::null(),
            record_id,
            replay: None,
            prepared: None,
            ending: None,
        };
        let opened = if mode == 0 {
            match entry::OsProcess::new(
                input,
                hirsel_rt_host::os::OsProvider::probe_directory,
                entry::native_metadata,
            ) {
                Ok(process) => Some(process),
                Err(error) => {
                    entry::report_startup(error, run.stderr, names);
                    return NOT_STARTED;
                }
            }
        } else {
            None
        };
        if let Some(host) = opened.as_ref().and_then(|process| process.host_launch()) {
            run.host = host;
        }
        let no_host = NO_HOST;
        let mut metadata = Vec::new();
        let mut config = match &opened {
            Some(process) => process.config,
            None => {
                for i in 0..input.parameters_len {
                    metadata.push(Grant {
                        kind: (*input.parameters.add(i)).kind,
                        provider: &no_host,
                        handle: 0,
                        terminal: false,
                    });
                }
                Config {
                    root_limit: input.root_limit,
                    args: ptr::null(),
                    args_len: 0,
                    grants: ptr::null(),
                    grants_len: 0,
                    provider: &no_host,
                    state: ptr::null_mut(),
                    diagnostic,
                    describe: Some(describe),
                    scheduler: hirsel_rt_kernel::tasks::SchedulerProvider::default(),
                    stop_fd: stderr,
                    capabilities: metadata.as_ptr(),
                    capabilities_len: metadata.len(),
                    close_grants: None,
                    launch: &*run.launch,
                    describe_output: None,
                }
            }
        };
        run.describe_output = config.describe_output.map(|write| (write, config.state));
        config.state = (&mut run as *mut Run).cast();
        config.diagnostic = diagnostic;
        config.describe = Some(describe);
        config.close_grants = None;
        config.describe_output = Some(emit_describe);
        let status = if mode == 0 {
            process::launch_taped(&config, invoke)
        } else {
            let (dir, name) = match tape_directory(&mut run.sink, &run.path) {
                Ok(place) => place,
                Err(error) => return stopped(&mut run, error),
            };
            let mut replay = match ReplayInput::open(dir, name) {
                Ok(replay) => replay,
                Err(error) => return refused(&mut run, error),
            };
            replay.unit = unit;
            if let Err(error) = replay.chosen() {
                return refused(&mut run, error);
            }
            if !matches!(replay.stored.kind, TapeKind::Run(_)) {
                return refused(&mut run, OpenError::Unreadable(Fault::Corrupt));
            }
            // A helper-only replay can instantiate Wasm before the root entry runs.
            *run.launch = match read_launch(&replay.stored.arg, replay.stored.revision) {
                Ok((launch, _, _)) => launch,
                Err(_) => return refused(&mut run, OpenError::Unreadable(Fault::Corrupt)),
            };
            run.replay = Some(replay);
            process::run_taped(&config, invoke)
        };
        // The recording launch reports it with every other stream's.
        if let Some((at, err)) = run.record_truncated {
            super::writer::cut(Vec::new(), at, super::writer::Cut::Io(err));
        }
        super::replay_delivery::outputs::finish(run.stop.unwrap_or(status))
    }
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
#[cfg(test)]
pub(super) use tests::check_launch_replay;
