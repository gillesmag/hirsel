//! Native Exec provider adapters. The logical launch is checked before issue;
//! opening the working directory and creating the child are delivered effects.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::host::exec::{Signal, SpawnInput, Termination};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::host::exec_helper::Child as Process;
use crate::host_file;
use crate::{
    entry::{hirsel_core_capability_handle, hirsel_core_capability_provider},
    exec::Grant,
    provider::*,
};
use hirsel_core_layout::charge::EXEC_HANDLE;
pub use hirsel_core_net::exec::{ChildIo, LogicalLaunch};
use hirsel_rt_kernel::{Context, provider::*};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::{
    ffi::CString,
    io,
    os::fd::{AsFd, FromRawFd, OwnedFd},
};

#[cfg(target_os = "ios")]
type Process = std::convert::Infallible;

const PROC_BIT: u64 = 1 << 63;
pub const PROC_CLOSE: u8 = 0x80;
const DENIED: Outcome = failure(1, 0);
const TIMED_OUT: Outcome = failure(2, 0);
const ABORTED: Outcome = failure(3, 0);
#[cfg(any(target_os = "linux", target_os = "macos"))]
const INVALID: Outcome = failure(4, libc::EINVAL as u32);
#[cfg(any(target_os = "linux", target_os = "macos"))]
const GONE: Outcome = failure(4, libc::ESRCH as u32);

pub const fn failure(tag: u8, code: u32) -> Outcome {
    Outcome {
        value: 0,
        error: IoError { tag, code },
        written: 0,
        status: 0,
        kind: 0,
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn other(error: io::Error) -> Outcome {
    failure(4, error.raw_os_error().unwrap_or(libc::EIO) as u32)
}

use hirsel_rt_reactor::TerminalMaster;

struct ProcessHandle {
    terminal: Option<TerminalMaster>,
    provider: Provider,
    handle: u64,
    native: Option<Process>,
    cached: Option<u64>,
    _charge: HandleCharge,
}

pub(crate) struct HandleCharge(hirsel_rt_kernel::funding::Payer);

impl Drop for HandleCharge {
    fn drop(&mut self) {
        self.0.refund(EXEC_HANDLE);
    }
}

pub struct SpawnCall<'a> {
    terminal: Option<TerminalMaster>,
    pub launch: LogicalLaunch<'a>,
    files: *mut host_file::Files,
    process: Option<Process>,
    pub pipes: [u64; 3],
    pub served_payloads: [Vec<u8>; 2],
}

pub struct ProcCall<'a> {
    pub size: [u16; 2],
    terminal: Option<&'a TerminalMaster>,
    context: *mut Context,
    pub until: Option<(Provider, u64, u64)>,
    native: &'a mut Option<Process>,
}

/// The OS dispatch retains these callbacks only when an Exec adapter is used.
#[repr(C)]
pub struct Call<T> {
    pub ops: &'static Operations,
    pub data: T,
}

pub struct Operations {
    pub spawn: unsafe extern "C" fn(*mut u8, *mut Request) -> Outcome,
    pub process: unsafe fn(&mut Request, u64) -> Step,
    pub abort: unsafe fn(&mut Request, u64, u8) -> Outcome,
}

static OPERATIONS: Operations = Operations {
    spawn: spawn_native,
    process: process_native,
    abort: abort_native,
};

pub(crate) unsafe fn operations(r: *const Request) -> &'static Operations {
    // SAFETY: all Exec requests begin with this callback table.
    unsafe { (*(*r).path.cast::<Call<()>>()).ops }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn cwd(base: &str, path: &str) -> io::Result<OwnedFd> {
    let base = CString::new(base)?;
    // SAFETY: the configured label is a validated absolute host path.
    let root = unsafe {
        libc::open(
            base.as_ptr(),
            crate::host::path::DIRECTORY_HANDLE | libc::O_CLOEXEC,
        )
    };
    if root < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: open returned a fresh descriptor.
    let root = unsafe { OwnedFd::from_raw_fd(root) };
    if path.is_empty() {
        return Ok(root);
    }
    let path = CString::new(path)?;
    hirsel_core_net::unix::open_beneath(root.as_fd(), &path, crate::host::path::DIRECTORY_HANDLE)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
unsafe extern "C" fn spawn_native(_: *mut u8, request: *mut Request) -> Outcome {
    // SAFETY: a native capability pins Grant. Its adapter pins SpawnCall.
    unsafe {
        let r = &mut *request;
        let call = &mut (*r.path.cast_mut().cast::<Call<SpawnCall>>()).data;
        let grant = &*(r.handle as *const Grant);
        let launch = &call.launch;
        let Grant::Native {
            custody, profiles, ..
        } = grant
        else {
            return DENIED;
        };
        let profile = &profiles[launch.program];
        let Ok(cwd) = cwd(&profile.spec.dirs[launch.dir], launch.path) else {
            return DENIED;
        };
        let Ok(argv) = std::iter::once(profile.spec.argv0.as_bytes())
            .chain(launch.args.iter().copied())
            .map(CString::new)
            .collect()
        else {
            return INVALID;
        };
        let mut env: Vec<_> = profile
            .spec
            .fixed
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_bytes()))
            .chain(launch.env.iter().copied())
            .collect();
        env.sort_unstable_by_key(|(key, _)| *key);
        let Ok(envp) = env
            .into_iter()
            .map(|(key, value)| {
                let mut bytes = key.as_bytes().to_vec();
                bytes.push(b'=');
                bytes.extend(value);
                CString::new(bytes)
            })
            .collect()
        else {
            return INVALID;
        };
        let sockets = &mut (*call.files).sockets;
        let slots = match launch.io {
            ChildIo::Terminal { .. } => 1,
            ChildIo::Streams(pipes) => pipes.into_iter().filter(|&p| p).count(),
        };
        if let Err(error) = sockets.reserve(slots) {
            return other(error);
        }
        let result = custody.spawn(SpawnInput {
            image: profile.image.path.clone(),
            pin: Some(profile.image.pin),
            cwd,
            argv,
            envp,
            io: launch.io,
        });
        match result {
            Ok(child) => {
                match launch.io {
                    ChildIo::Terminal { .. } => {
                        let Some((read, write, terminal)) =
                            child.stdin.and_then(|fd| sockets.insert_terminal(fd))
                        else {
                            return failure(4, libc::EMFILE as u32);
                        };
                        call.pipes = [write, read, 0];
                        call.terminal = Some(terminal);
                    }
                    ChildIo::Streams(_) => {
                        for (i, fd) in [child.stdin, child.stdout, child.stderr]
                            .into_iter()
                            .enumerate()
                        {
                            if let Some(fd) = fd {
                                let Some(key) = sockets.insert_pipe(fd, i == 0) else {
                                    // The inserted halves close with the dropped child.
                                    for key in std::mem::take(&mut call.pipes) {
                                        if key != 0 {
                                            let _ = sockets.release(key);
                                        }
                                    }
                                    return failure(4, libc::EMFILE as u32);
                                };
                                call.pipes[i] = key;
                            }
                        }
                    }
                }
                call.process = Some(child.child);
                Outcome {
                    value: 1,
                    ..Outcome::default()
                }
            }
            Err(error) => other(error.error),
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn termination(termination: Termination) -> u64 {
    match termination {
        Termination::Exited(code) => u64::from(code),
        Termination::Signalled(number) => 256 + u64::from(number),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
unsafe fn process_native(r: &mut Request, token: u64) -> Step {
    // SAFETY: the typed, exclusively borrowed Proc pins this call, and only
    // the native provider can reach this function.
    let call = unsafe { &mut (*r.path.cast_mut().cast::<Call<ProcCall>>()).data };
    let outcome = match r.operation {
        CLOSE => {
            drop(call.native.take());
            Outcome::default()
        }
        EXEC_RESIZE => {
            use std::os::fd::AsRawFd;
            let [cols, rows] = call.size;
            if unsafe { hirsel_rt_kernel::provider::cancel_pending(call.context) } {
                ABORTED
            } else if let Some(fd) = call.terminal.and_then(|master| {
                // SAFETY: the live task pins its unit file registry through this call.
                master.descriptor(unsafe { &(*host_file::files(call.context)).sockets })
            }) {
                crate::host::pty::resize(fd.as_raw_fd(), cols, rows)
                    .map_or_else(other, |()| Outcome::default())
            } else {
                failure(4, libc::ENOTTY as u32)
            }
        }
        EXEC_SIGNAL => {
            let signal = match r.mode {
                0 => Signal::Int,
                1 => Signal::Term,
                2 => Signal::Kill,
                _ => {
                    return Step {
                        outcome: INVALID,
                        ..Step::default()
                    };
                }
            };
            // Inspect the cancellation flag under the queue lock. The provider
            // delivers this as an issued, aborted operation.
            let cancelled = || unsafe { hirsel_rt_kernel::provider::cancel_pending(call.context) };
            match call.native.as_mut().map(|p| p.signal(signal, cancelled)) {
                Some(Ok(true)) => Outcome::default(),
                Some(Ok(false)) => ABORTED,
                Some(Err(error)) => other(error),
                None => GONE,
            }
        }
        EXEC_WAIT => {
            use hirsel_rt_kernel::provider::deadline::{DeadlineSite, Due, retire_deadline};
            let Some(process) = call.native.as_mut() else {
                // SAFETY: the request pins the optional clock until this settles.
                unsafe { retire_deadline(call.until, token) };
                return Step {
                    outcome: GONE,
                    ..Step::default()
                };
            };
            // SAFETY: the caller pins that Clock and its designation.
            let due = unsafe { DeadlineSite::Provider.query(call.until, token) };
            let outcome = if due == Due::Passed {
                process.withdraw_wait();
                TIMED_OUT
            } else {
                match process.wait_or_park(Some(token)) {
                    Ok(Some(status)) => Outcome {
                        value: termination(status),
                        ..Outcome::default()
                    },
                    Ok(None) => {
                        return Step {
                            kind: STEP_PENDING,
                            deadline_ns: due.host().unwrap_or(0),
                            ..Step::default()
                        };
                    }
                    Err(error) => {
                        process.withdraw_wait();
                        other(error)
                    }
                }
            };
            // SAFETY: the request still pins the optional clock after the wait settles.
            unsafe { retire_deadline(call.until, token) };
            outcome
        }
        _ => INVALID,
    };
    Step {
        outcome,
        ..Step::default()
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
unsafe fn abort_native(r: &mut Request, token: u64, why: u8) -> Outcome {
    // SAFETY: the pending wait owns its mutable borrow through abort.
    let call = unsafe { &mut (*r.path.cast_mut().cast::<Call<ProcCall>>()).data };
    if let Some(process) = call.native.as_mut() {
        process.withdraw_wait();
    }
    // SAFETY: the pending wait pins its optional clock.
    unsafe { hirsel_rt_kernel::provider::deadline::retire_deadline(call.until, token) };
    if why == ABORT_DEADLINE {
        TIMED_OUT
    } else {
        ABORTED
    }
}

#[repr(C)]
#[derive(Default)]
pub struct SpawnOutcome {
    pub outcome: Outcome,
    pub pipes: [u64; 3],
}

/// # Safety
/// The emitters pin the checked Launch field carriers through delivery.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_exec_spawn(
    context: *mut Context,
    exec: u64,
    program: *const Buffer,
    args: *const Buffer,
    env: *const Buffer,
    dir: *const Buffer,
    path: *const Buffer,
    mode: u8,
    b: u16,
    c: u16,
    site: u64,
) -> SpawnOutcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let text = |view: *const Buffer| std::str::from_utf8(crate::tls::bytes(&*view)).ok();
        let list = |view: *const Buffer| {
            let view = &*view;
            if view.len == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(view.data.cast::<Buffer>(), view.len)
            }
        };
        let env = &*env;
        let pairs = if env.len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(env.data.cast::<[Buffer; 2]>(), env.len)
        };
        let launch = (|| {
            let mut env: Vec<_> = pairs
                .iter()
                .map(|[key, value]| Some((text(key)?, crate::tls::bytes(value))))
                .collect::<Option<_>>()?;
            env.sort_unstable_by_key(|(key, _)| *key);
            Some(LogicalLaunch {
                program: text(program)?,
                args: list(args)
                    .iter()
                    .map(|arg| crate::tls::bytes(arg))
                    .collect(),
                env,
                dir: text(dir)?,
                path: text(path)?,
                io: ChildIo::from_words([mode.into(), b.into(), c.into()])?,
            })
        })();
        let Some(launch) = launch else {
            // The emitters check these carriers; a malformed one is refused.
            return SpawnOutcome {
                outcome: crate::net::DENIED,
                pipes: [0; 3],
            };
        };
        let provider = *hirsel_core_capability_provider(context, exec);
        let handle = hirsel_core_capability_handle(context, exec);
        let mut call = Call {
            ops: &OPERATIONS,
            data: SpawnCall {
                terminal: None,
                launch,
                files: host_file::files(context),
                process: None,
                pipes: [0; 3],
                served_payloads: Default::default(),
            },
        };
        let mut r = request(EXEC_SPAWN, 0, handle, &raw mut call, site);
        let payer = (*context).current.payer();
        let mut charged = 0;
        let mut refusal = None;
        let mut outcome = drive_with(context, &provider, &mut r, None, |provider, r| {
            let launch = &(*r.path.cast::<Call<SpawnCall>>()).data.launch;
            if !launch_permitted(provider, r.handle, launch) {
                return Some(crate::net::DENIED);
            }
            let amount = EXEC_HANDLE
                * (1 + launch.io.halves().into_iter().filter(|&pipe| pipe).count() as u64);
            match payer.admit(Some(amount)) {
                Ok(()) => {
                    charged = amount;
                    None
                }
                Err(capacity) => {
                    refusal = Some(capacity);
                    Some(crate::net::DENIED)
                }
            }
        });
        if let Some(capacity) = refusal {
            // The lowering raises Capacity at the call site with these words.
            outcome = Outcome {
                value: capacity.requested,
                written: capacity.available,
                ..failure(5, 0)
            };
        }
        if outcome.error == IoError::OK && outcome.status == 0 {
            {
                let files = host_file::files(context);
                let served = hirsel_rt_kernel::cell::owns(&provider);
                for key in call.data.pipes.into_iter().filter(|&key| key != 0) {
                    (*files).exec_pipes.insert(key, HandleCharge(payer));
                    if served {
                        (*files).unix_served.insert(key & !3, provider);
                    }
                }
            }
            let proc = Box::new(ProcessHandle {
                terminal: call.data.terminal,
                provider,
                handle: outcome.value,
                native: call.data.process,
                cached: None,
                _charge: HandleCharge(payer),
            });
            outcome.value = Box::into_raw(proc) as u64 | PROC_BIT;
        } else if charged != 0 {
            payer.refund(charged);
        }
        SpawnOutcome {
            outcome,
            pipes: call.data.pipes,
        }
    }
}

/// The caller pins the native or served Grant in key, or supplies a tape key.
unsafe fn launch_permitted(provider: &Provider, key: u64, launch: &LogicalLaunch<'_>) -> bool {
    #[cfg(feature = "record")]
    if hirsel_rt_kernel::recording::owns(provider) {
        return crate::recording::exec_rules(provider, key)
            .is_some_and(|rules| launch.permitted(&rules));
    }
    let _ = provider;
    // SAFETY: the non-tape key points to the pinned grant.
    launch.permitted(unsafe { Grant::from_handle(key).rules() })
}

fn request<T>(operation: u8, mode: u8, handle: u64, call: *mut Call<T>, site: u64) -> Request {
    Request {
        operation,
        mode,
        handle,
        path: call.cast(),
        path_len: size_of::<Call<T>>(),
        buffer: crate::net::empty_buffer(),
        site,
    }
}

pub(crate) fn is_proc(key: u64) -> bool {
    key & PROC_BIT != 0
}

pub unsafe fn drop_proc(context: *mut Context, key: u64) {
    // SAFETY: the tagged carrier has one owner, consumed by this finalizer.
    unsafe {
        let mut proc = Box::from_raw((key & !PROC_BIT) as *mut ProcessHandle);
        (*context).cancel_shield += 1;
        let _ = proc_op(context, &mut proc, CLOSE, PROC_CLOSE, None, [0; 2], 0);
        (*context).cancel_shield -= 1;
    }
}

unsafe fn proc_op(
    context: *mut Context,
    proc: &mut ProcessHandle,
    op: u8,
    mode: u8,
    until: Option<(u64, u64)>,
    size: [u16; 2],
    site: u64,
) -> Outcome {
    let mut call = Call {
        ops: &OPERATIONS,
        data: ProcCall {
            size,
            terminal: proc.terminal.as_ref(),
            context,
            // SAFETY: the caller pins its optional Clock designation.
            until: until
                .and_then(|(clock, at)| unsafe { crate::net::deadline(context, 1, clock, at) }),
            native: &mut proc.native,
        },
    };
    let mut r = request(op, mode, proc.handle, &raw mut call, site);
    // SAFETY: the Proc pins its provider and all operands through delivery.
    unsafe {
        if op == CLOSE {
            drive(context, &proc.provider, &mut r, None)
        } else {
            drive_cancellable(context, &proc.provider, &mut r, ABORTED.error)
        }
    }
}

/// # Safety
/// The caller exclusively borrows this live Proc and the optional Clock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_exec_wait(
    context: *mut Context,
    key: u64,
    until_kind: u8,
    clock: u64,
    at: u64,
    site: u64,
) -> Outcome {
    // SAFETY: the typed carrier pins the record through this exclusive borrow.
    unsafe {
        let proc = &mut *((key & !PROC_BIT) as *mut ProcessHandle);
        if let Some(value) = proc.cached {
            hirsel_rt_kernel::process::deny_describe_capability(context);
            hirsel_rt_kernel::tasks::before_provider_entry();
            if hirsel_rt_kernel::tasks::check_abort(context, site) {
                return ABORTED;
            }
            if !crate::port::socket_live(&proc.provider, proc.handle) {
                return crate::provider::withdrawn(context, site);
            }
            return Outcome {
                value,
                ..Outcome::default()
            };
        }
        let outcome = proc_op(
            context,
            proc,
            EXEC_WAIT,
            0,
            (until_kind != 0).then_some((clock, at)),
            [0; 2],
            site,
        );
        if outcome.error == IoError::OK && outcome.status == 0 {
            proc.cached = Some(outcome.value);
        }
        outcome
    }
}

/// # Safety
/// The caller exclusively borrows this live Proc and supplies a checked Signal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_exec_signal(
    context: *mut Context,
    key: u64,
    signal: u8,
    site: u64,
) -> Outcome {
    // SAFETY: the typed carrier pins the record through this exclusive borrow.
    unsafe {
        let proc = &mut *((key & !PROC_BIT) as *mut ProcessHandle);
        proc_op(context, proc, EXEC_SIGNAL, signal, None, [0; 2], site)
    }
}

/// # Safety
/// The caller exclusively borrows this live Proc through delivery.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_exec_resize(
    context: *mut Context,
    key: u64,
    cols: u16,
    rows: u16,
    site: u64,
) -> Outcome {
    unsafe {
        let proc = &mut *((key & !PROC_BIT) as *mut ProcessHandle);
        proc_op(context, proc, EXEC_RESIZE, 0, None, [cols, rows], site)
    }
}

#[cfg(target_os = "ios")]
const UNSUPPORTED: Outcome = failure(4, libc::ENOTSUP as u32);

#[cfg(target_os = "ios")]
unsafe extern "C" fn spawn_native(_: *mut u8, _: *mut Request) -> Outcome {
    UNSUPPORTED
}

#[cfg(target_os = "ios")]
unsafe fn process_native(_: &mut Request, _: u64) -> Step {
    Step {
        outcome: UNSUPPORTED,
        ..Step::default()
    }
}

#[cfg(target_os = "ios")]
unsafe fn abort_native(_: &mut Request, _: u64, _: u8) -> Outcome {
    UNSUPPORTED
}
