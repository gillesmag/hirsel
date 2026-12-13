//! Closed provider rows. No operation allocates program storage.
use crate::{
    entry::*,
    host_file::{self, *},
    provider::*,
};
use hirsel_core_ids::host_op::{DIR_READ_ONLY, needs_writable_dir};
use hirsel_rt_kernel::{Context, provider::*};
use std::ptr;

fn request(operation: u8, mode: u8, site: u64, buffer: Buffer) -> Request {
    Request {
        operation,
        mode,
        handle: 0,
        path: ptr::null(),
        path_len: 0,
        buffer,
        site,
    }
}

/// Refuse a checked operation at entry, without issuing it to a provider.
///
/// # Safety
/// The context belongs to the currently running task.
pub(crate) unsafe fn refused(context: *mut Context, site: u64, errno: i32) -> Outcome {
    // SAFETY: the caller owns this task's entry and context.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        hirsel_rt_kernel::tasks::before_provider_entry();
        if hirsel_rt_kernel::tasks::check_cancel(context, site) != 0 {
            return Outcome::CANCELLED;
        }
    }
    Outcome {
        error: IoError::from_errno(errno),
        ..Outcome::default()
    }
}

/// # Safety
/// The carrier is live, or null for a row without an operand.
unsafe fn carrier(operand: *mut Buffer) -> Buffer {
    if operand.is_null() {
        Buffer {
            data: ptr::null_mut(),
            len: 0,
            capacity: 0,
        }
    } else {
        // SAFETY: copy the carrier so borrowed bytes remain immutable.
        unsafe { *operand }.appendable()
    }
}

/// Random and stream operations. The checked operation determines the
/// shape of its operands, as for `hirsel_core_host_op`.
///
/// # Safety
/// Context is running and handle designates the checked capability. Operand is
/// a live String or Bytes carrier, or null if the operation needs neither.
#[unsafe(no_mangle)]
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe extern "C" fn hirsel_core_host_io(
    context: *mut Context,
    op: u8,
    handle: u64,
    operand: *mut Buffer,
    mode: u8,
    site: u64,
) -> Outcome {
    #[cfg(all(hirsel_fault_laws, feature = "testing"))]
    if let Some(calls) = crate::host_fixture::CALLS.get() {
        // SAFETY: entry pins the arguments through the fixture callback.
        return unsafe { (calls.io)(host_io, context, op, handle, operand, mode, site) };
    }
    // SAFETY: the checked row supplies the live operand.
    unsafe { host_io(context, op, handle, operand, mode, site) }
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
unsafe extern "C" fn host_io(
    context: *mut Context,
    op: u8,
    handle: u64,
    operand: *mut Buffer,
    mode: u8,
    site: u64,
) -> Outcome {
    // SAFETY: the checked row supplies the correct capability and carrier.
    unsafe {
        let buffer = carrier(operand);
        let mut request = request(op, mode, site, buffer);
        if op == crate::provider::RANDOM {
            // Providers and the recorder append to this private carrier, starting at byte zero.
            request.buffer.len = 0;
        }
        let (provider, handle) = capability_provider_and_handle(context, handle);
        request.handle = handle;
        let result = drive(context, provider, &mut request, None);
        if op == crate::provider::RANDOM && result.status == 0 {
            if result.error != IoError::OK || request.buffer.len != buffer.capacity {
                hirsel_rt_kernel::run_stop::raise(hirsel_rt_kernel::run_stop::Stop::from_static(
                    b"host.random: provider did not fill the requested buffer",
                ));
            }
            (*operand).len = buffer.capacity;
        }
        result
    }
}

/// `stdout.size`, `stderr.size`: zero for a stream that is not a terminal, a
/// virtual port's own size without reaching it, else one TERM_SIZE through the
/// grant's provider, which a tape records and a replay answers.
///
/// # Safety
/// Context is running and handle designates a stream grant in this run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_stream_size(
    context: *mut Context,
    handle: u64,
    kind: u8,
    site: u64,
) -> Outcome {
    // SAFETY: operands designate a valid entry or run-owned virtual grant.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let terminal = if handle & DYNAMIC_GRANT != 0 {
            let Some(terminal) = host_file::resolve_grant(context, handle).terminal else {
                return crate::provider::withdrawn(context, site);
            };
            terminal
        } else {
            Terminal::of((*(*(*context).run).capabilities.add((handle - 1) as usize)).terminal)
        };
        let value = match terminal {
            Terminal::No => 0,
            Terminal::Fixed(size) => size,
            Terminal::Live => {
                let mut request = request(TERM_SIZE, kind, site, carrier(ptr::null_mut()));
                let (provider, resolved) = capability_provider_and_handle(context, handle);
                request.handle = resolved;
                let outcome = drive(context, provider, &mut request, None);
                if outcome.error.tag != 0 {
                    0
                } else {
                    outcome.value
                }
            }
        };
        Outcome {
            value,
            ..Outcome::default()
        }
    }
}

/// Read a clock through the capability's provider.
///
/// # Safety
/// Context is running, op is WallMs, MonoNs or BootNs, and handle designates the
/// checked Clock capability. Operand follows the common host ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_clock(
    context: *mut Context,
    op: u8,
    handle: u64,
    operand: *mut Buffer,
    mode: u8,
    site: u64,
) -> Outcome {
    // SAFETY: the checked clock row supplies its capability and request.
    unsafe {
        let mut request = request(op, mode, site, carrier(operand));
        let (provider, resolved) = capability_provider_and_handle(context, handle);
        request.handle = resolved;
        crate::provider::clock(context, provider, &mut request)
    }
}

/// # Safety
/// Context is running; op is a HostOp code and handle has that row's checked
/// capability/HostFile type. Operand is the row's live String/Bytes carrier, or
/// null for a row without one. Capacity-0 storage is borrowed and immutable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_op(
    context: *mut Context,
    op: u8,
    handle: u64,
    operand: *mut Buffer,
    mode: u8,
    site: u64,
) -> Outcome {
    #[cfg(all(hirsel_fault_laws, feature = "testing"))]
    // SAFETY: this operation pins its live arguments through the point.
    unsafe {
        hirsel_rt_kernel::fault_fixture::hit(
            hirsel_rt_kernel::fault_fixture::Point::BeforeHostOp,
            context,
            std::ptr::null_mut(),
            op,
        )
    };
    #[cfg(all(hirsel_fault_laws, feature = "testing"))]
    if let Some(calls) = crate::host_fixture::CALLS.get() {
        // SAFETY: entry pins the arguments through the fixture callback.
        return unsafe {
            (calls.op)(
                host_op_with_operand,
                context,
                op,
                handle,
                operand,
                mode,
                site,
            )
        };
    }
    // SAFETY: the checked row provides the live operand.
    unsafe { host_op_with_operand(context, op, handle, operand, mode, site) }
}

unsafe extern "C" fn host_op_with_operand(
    context: *mut Context,
    op: u8,
    handle: u64,
    operand: *mut Buffer,
    mode: u8,
    site: u64,
) -> Outcome {
    // SAFETY: the checked row provides the live operand.
    unsafe { host_op(context, op, handle, operand, mode, site, None) }
}

unsafe fn host_op(
    context: *mut Context,
    op: u8,
    handle: u64,
    operand: *mut Buffer,
    mode: u8,
    site: u64,
    stat: Option<&mut [u8; 8]>,
) -> Outcome {
    // SAFETY: FORM supplies the operation-specific operands; copy the carrier so
    // immutable path/write/argv carriers are never mutably borrowed or rewritten.
    unsafe {
        let buffer = carrier(operand);
        let mode = if op == MKSTEMP { 3 } else { mode }; // CreateNew
        let mut request = request(op, mode, site, buffer);
        if let Some(inode) = stat {
            request.buffer = Buffer {
                data: inode.as_mut_ptr(),
                len: 0,
                capacity: inode.len(),
            };
        }
        let outcome = match op {
            READ | WRITE | CLOSE | TRY_LOCK | TRY_LOCK_SHARED | UNLOCK | SYNC | NEXT_ENTRIES
            | STAT_FILE => hirsel_core_host_file(context, handle, &mut request),
            OPEN | RENAME | RENAME_DIR | MKDIR | MKDTEMP | MKSTEMP | REMOVE | REMOVE_TREE
            | SYNC_DIR | ZERO_EXTENSION | DIR_WINDOWS_BACKED | OPEN_DIR | ENTRIES | STAT => {
                let rights = handle & DIR_READ_ONLY;
                let handle = handle & !DIR_READ_ONLY;
                let provider = hirsel_core_capability_provider(context, handle);
                request.handle = hirsel_core_capability_handle(context, handle);
                if crate::provider::retired(&*provider) {
                    return crate::provider::withdrawn(context, site);
                }
                if rights != 0 && needs_writable_dir(op, mode) {
                    return refused(context, site, libc::EACCES);
                }
                if op == ENTRIES
                    && !operand.is_null()
                    && (buffer.len == 0
                        || !hirsel_core_net::valid_relative_path(std::slice::from_raw_parts(
                            buffer.data,
                            buffer.len,
                        )))
                {
                    return refused(context, site, libc::EACCES);
                }
                if matches!(
                    op,
                    OPEN | MKDIR | REMOVE | REMOVE_TREE | OPEN_DIR | ENTRIES | STAT
                ) {
                    request.path = buffer.data;
                    request.path_len = buffer.len;
                }
                if matches!(op, OPEN | ENTRIES | MKSTEMP) {
                    open_file(context, provider, &mut request, rights != 0)
                } else {
                    let mut result = drive(context, provider, &mut request, None);
                    if matches!(op, MKDTEMP | OPEN_DIR)
                        && result.status == 0
                        && result.error == IoError::OK
                    {
                        result.value = (*host_file::files(context))
                            .registry
                            .grant(*provider, result.value)
                            | rights;
                    }
                    result
                }
            }
            WALL_MS | MONO_NS | BOOT_NS => {
                return hirsel_core_host_clock(context, op, handle, operand, mode, site);
            }
            crate::provider::RANDOM | crate::provider::STDOUT | crate::provider::STDERR => {
                return hirsel_core_host_io(context, op, handle, operand, mode, site);
            }
            _ => return refused(context, site, libc::EINVAL),
        };
        let appended = matches!(op, READ | MKDTEMP)
            || (op == MKSTEMP && outcome.status == 0 && outcome.error == IoError::OK)
            || (op == NEXT_ENTRIES && outcome.status == 0 && outcome.error == IoError::OK);
        if appended && request.buffer.len != buffer.len {
            // Only these rows write the length; spare-capacity checks guarantee
            // owned mutable storage. They never change data or capacity.
            (*operand).len = request.buffer.len;
        }
        outcome
    }
}

#[repr(C)]
pub struct StatOutcome {
    pub outcome: Outcome,
    pub inode: u64,
}

/// Metadata rows expose the kind and inode as additional FORM results.
///
/// # Safety
/// The checked row supplies a Dir and path, or a live HostFile and null operand.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_stat(
    context: *mut Context,
    op: u8,
    handle: u64,
    operand: *mut Buffer,
    mode: u8,
    site: u64,
) -> StatOutcome {
    #[cfg(all(hirsel_fault_laws, feature = "testing"))]
    // SAFETY: this operation pins its live arguments through the point.
    unsafe {
        hirsel_rt_kernel::fault_fixture::hit(
            hirsel_rt_kernel::fault_fixture::Point::BeforeHostStat,
            context,
            std::ptr::null_mut(),
            0,
        )
    };
    let mut inode = [0; 8];
    // SAFETY: the checked stat row supplies the live operand; the extra carrier is pinned.
    let outcome = unsafe { host_op(context, op, handle, operand, mode, site, Some(&mut inode)) };
    StatOutcome {
        outcome,
        inode: u64::from_le_bytes(inode),
    }
}

/// Positioned I/O carries its offset in the request's eight-byte path operand.
///
/// # Safety
/// The checked operation owns the file key and supplies a live Bytes carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_at(
    context: *mut Context,
    op: u8,
    handle: u64,
    at: u64,
    operand: *mut Buffer,
    site: u64,
) -> Outcome {
    #[cfg(all(hirsel_fault_laws, feature = "testing"))]
    // SAFETY: this operation pins its live arguments through the point.
    unsafe {
        hirsel_rt_kernel::fault_fixture::hit(
            hirsel_rt_kernel::fault_fixture::Point::BeforeHostAt,
            context,
            std::ptr::null_mut(),
            0,
        )
    };
    let offset = at.to_le_bytes();
    // SAFETY: the checked row pins the carrier and the offset through delivery.
    unsafe {
        let buffer = *operand;
        let mut request = request(op, 0, site, buffer);
        request.path = offset.as_ptr();
        request.path_len = offset.len();
        let outcome = hirsel_core_host_file(context, handle, &mut request);
        if op == READ_AT
            && outcome.status == 0
            && outcome.error == IoError::OK
            && request.buffer.len != buffer.len
        {
            (*operand).len = request.buffer.len;
        }
        outcome
    }
}

/// Write a zero range through the owning file provider.
///
/// # Safety
/// Context is live and the file is the checked, exclusively borrowed HostFile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_zero_at(
    context: *mut Context,
    file: u64,
    at: u64,
    len: u64,
    site: u64,
) -> Outcome {
    let mut position = [0; 16];
    position[..8].copy_from_slice(&at.to_le_bytes());
    position[8..].copy_from_slice(&len.to_le_bytes());
    let mut request = request(
        ZERO_AT,
        0,
        site,
        Buffer {
            data: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
        },
    );
    request.path = position.as_ptr();
    request.path_len = position.len();
    // SAFETY: the provider exclusively borrows the file and stack carrier
    // through delivery.
    unsafe { hirsel_core_host_file(context, file, &mut request) }
}

unsafe fn host_rename(
    context: *mut Context,
    operation: u8,
    handle: u64,
    from: *mut Buffer,
    to: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        let rights = handle & DIR_READ_ONLY;
        let handle = handle & !DIR_READ_ONLY;
        let provider = hirsel_core_capability_provider(context, handle);
        if crate::provider::retired(&*provider) {
            return crate::provider::withdrawn(context, site);
        }
        if rights != 0 {
            return refused(context, site, libc::EACCES);
        }
        let a = *from;
        let b = *to;
        let mut path = Vec::with_capacity(a.len + 1 + b.len);
        path.extend_from_slice(std::slice::from_raw_parts(a.data, a.len));
        path.push(0);
        path.extend_from_slice(std::slice::from_raw_parts(b.data, b.len));
        let mut request = Request {
            operation,
            mode: 0,
            handle: hirsel_core_capability_handle(context, handle),
            path: path.as_ptr(),
            path_len: path.len(),
            buffer: Buffer {
                data: std::ptr::null_mut(),
                len: 0,
                capacity: 0,
            },
            site,
        };
        drive(context, provider, &mut request, None)
    }
}

/// Host rename uses two path carriers; the combined request is only an issue-time view.
/// # Safety
/// Context is running and handle designates a checked Dir. `from` and `to` are live String carriers
/// through the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_rename(
    context: *mut Context,
    handle: u64,
    from: *mut Buffer,
    to: *mut Buffer,
    site: u64,
) -> Outcome {
    #[cfg(all(hirsel_fault_laws, feature = "testing"))]
    // SAFETY: this operation pins its live arguments through the point.
    unsafe {
        hirsel_rt_kernel::fault_fixture::hit(
            hirsel_rt_kernel::fault_fixture::Point::BeforeHostRename,
            context,
            std::ptr::null_mut(),
            0,
        )
    };
    #[cfg(all(hirsel_fault_laws, feature = "testing"))]
    if let Some(calls) = crate::host_fixture::CALLS.get() {
        // SAFETY: entry pins the arguments through the fixture callback.
        return unsafe { (calls.rename)(rename_file, context, handle, from, to, site) };
    }
    // SAFETY: the checked row supplies the live operands.
    unsafe { rename_file(context, handle, from, to, site) }
}

unsafe extern "C" fn rename_file(
    context: *mut Context,
    handle: u64,
    from: *mut Buffer,
    to: *mut Buffer,
    site: u64,
) -> Outcome {
    // SAFETY: the checked row supplies the live operands.
    unsafe { host_rename(context, RENAME, handle, from, to, site) }
}

/// Atomic directory move-to-absent beneath one Dir.
/// # Safety
/// As for `hirsel_core_host_rename`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_rename_dir(
    context: *mut Context,
    handle: u64,
    from: *mut Buffer,
    to: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe { host_rename(context, RENAME_DIR, handle, from, to, site) }
}

/// Cancellable clock wait. The deadline is carried in a temporary issue buffer.
/// # Safety
/// Context is running and handle designates its task's checked Clock capability.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_sleep_until(
    context: *mut Context,
    handle: u64,
    deadline: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { clock_wait(context, SLEEP_UNTIL, handle, deadline, site, false) }
}

/// Waits on the same clock row and returns a typed cancellation.
/// # Safety
/// The caller pins the task and its granted Clock designation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_wait_until(
    context: *mut Context,
    handle: u64,
    deadline: u64,
    site: u64,
) -> Outcome {
    // SAFETY: the caller pins both the task and the clock.
    unsafe { clock_wait(context, SLEEP_UNTIL, handle, deadline, site, true) }
}

/// Cancellable wait until the clock's wall time reaches `wall_ms`, carried as
/// SLEEP_UNTIL's deadline is.
/// # Safety
/// As for `hirsel_core_host_sleep_until`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_sleep_until_wall(
    context: *mut Context,
    handle: u64,
    wall_ms: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { clock_wait(context, SLEEP_UNTIL_WALL, handle, wall_ms, site, false) }
}

unsafe fn clock_wait(
    context: *mut Context,
    operation: u8,
    handle: u64,
    at: u64,
    site: u64,
    cancellable: bool,
) -> Outcome {
    unsafe {
        let mut bytes = at.to_ne_bytes();
        let mut request = Request {
            operation,
            mode: 0,
            handle,
            path: std::ptr::null(),
            path_len: 0,
            buffer: Buffer {
                data: bytes.as_mut_ptr(),
                len: 8,
                capacity: 8,
            },
            site,
        };
        let provider = hirsel_core_capability_provider(context, handle);
        request.handle = hirsel_core_capability_handle(context, handle);
        if cancellable {
            drive_cancellable(context, provider, &mut request, IoError { tag: 1, code: 0 })
        } else {
            drive(context, provider, &mut request, None)
        }
    }
}

/// # Safety
/// The checked caller supplies the live Compiler grant and the Unit's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_compiler_library_pipe(
    context: *mut Context,
    compiler: u64,
    site: u64,
) -> Outcome {
    unsafe {
        let mut row = request(COMPILER_LIBRARY_PIPE, 0, site, crate::net::empty_buffer());
        row.path = (&raw mut (*files(context)).sockets).cast();
        let (provider, handle) = capability_provider_and_handle(context, compiler);
        row.handle = handle;
        drive(context, provider, &mut row, None)
    }
}

/// # Safety
/// The caller consumes the whole receiver and lends the manifest and empty
/// reply carrier through delivery or cancellation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_compiler_check_library_input(
    context: *mut Context,
    compiler: u64,
    receiver: u64,
    manifest: *const hirsel_rt_kernel::process::View,
    reply: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        let unit = files(context);
        let sockets = &raw mut (*unit).sockets;
        let call = crate::host::compiler::Call::library_input(sockets, receiver);
        let staged = Box::new(crate::host::compiler::StagedCall(call));
        let id = ptr::from_ref(&*staged).addr() as u64;
        (*unit).compiler_inputs.insert(id, staged);
        // Only this task borrows the boxed call. Other tasks may grow the map
        // while it parks. Unit teardown owns it if the stack never returns.
        #[expect(clippy::unwrap_used, reason = "id was inserted just above")]
        let call = &mut (*unit).compiler_inputs.get_mut(&id).unwrap().0;
        let outcome = compiler_call(
            context,
            compiler,
            COMPILER_CHECK_LIBRARY_INPUT,
            *manifest,
            reply,
            site,
            call,
        );
        (*unit).compiler_inputs.remove(&id);
        if (*sockets).is_library_receiver(receiver) {
            (*sockets).release(receiver);
        }
        outcome
    }
}

/// Dispatch the private compiler row and install the exact-sized owned answer.
/// # Safety
/// The checked caller borrows the input and lends a fresh empty Bytes carrier
/// until the explicit Compiler provider has delivered its result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_check_library(
    context: *mut Context,
    compiler: u64,
    input: *const hirsel_rt_kernel::process::View,
    output: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        compiler_call(
            context,
            compiler,
            CHECK_LIBRARY,
            *input,
            output,
            site,
            &mut crate::host::compiler::Call::default(),
        )
    }
}

/// Dispatch the private compiler row and install the exact-sized owned answer.
/// # Safety
/// The checked caller borrows the input and lends a fresh empty Bytes carrier
/// until the explicit Compiler provider has delivered its result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_compile_module(
    context: *mut Context,
    compiler: u64,
    input: *const hirsel_rt_kernel::process::View,
    output: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        compiler_call(
            context,
            compiler,
            COMPILE_MODULE,
            *input,
            output,
            site,
            &mut crate::host::compiler::Call::default(),
        )
    }
}

/// PACK-3 `evaluate`: run a guest export on the hook executor in a worker.
/// The steps it took are debited from the caller's step bound.
/// # Safety
/// The checked caller borrows the input and lends a fresh empty Bytes carrier
/// until the explicit Compiler provider has delivered its result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_compiler_evaluate(
    context: *mut Context,
    compiler: u64,
    input: *const hirsel_rt_kernel::process::View,
    output: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        compiler_call(
            context,
            compiler,
            COMPILER_EVALUATE,
            *input,
            output,
            site,
            &mut crate::host::compiler::Call::default(),
        )
    }
}

/// Resolve a compiler binding for the named pool. The loader operand comes from its grant.
/// # Safety
/// The checked caller supplies two readable 32-byte identities.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_admit_module(
    context: *mut Context,
    compiler: u64,
    loader: u64,
    key: *const [u8; 32],
    digest: *const [u8; 32],
    site: u64,
) -> Outcome {
    let mut call = crate::host::compiler::Call::default();
    call.loader = loader;
    // SAFETY: both digests are live Inline[u8, 32] arguments. The call owns its request
    // until delivery and admission returns its status without a guest reply buffer.
    unsafe {
        let binding = [*key, *digest];
        let input = hirsel_rt_kernel::process::View {
            data: binding.as_ptr().cast(),
            len: 64,
        };
        compiler_call(
            context,
            compiler,
            ADMIT_MODULE,
            input,
            ptr::null_mut(),
            site,
            &mut call,
        )
    }
}

/// Read an archive member through the Compiler provider.
/// # Safety
/// The checked caller borrows the archive and path and lends an empty output
/// carrier until delivery or cancellation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_compiler_read_source(
    context: *mut Context,
    compiler: u64,
    content: *const hirsel_rt_kernel::process::View,
    path: *const hirsel_rt_kernel::process::View,
    limit: u64,
    output: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        let mut call = crate::host::compiler::Call::default();
        call.source = Some((*path, limit));
        compiler_call(
            context,
            compiler,
            COMPILER_READ_SOURCE,
            *content,
            output,
            site,
            &mut call,
        )
    }
}

unsafe fn compiler_call(
    context: *mut Context,
    compiler: u64,
    operation: u8,
    buffer: hirsel_rt_kernel::process::View,
    output: *mut Buffer,
    site: u64,
    call: &mut crate::host::compiler::Call,
) -> Outcome {
    unsafe {
        let mut row = request(
            operation,
            0,
            site,
            Buffer {
                data: buffer.data.cast_mut(),
                len: buffer.len,
                capacity: 0,
            },
        );
        row.path = ptr::from_mut(call).cast();
        row.handle = hirsel_core_capability_handle(context, compiler);
        let provider = hirsel_core_capability_provider(context, compiler);
        let outcome = crate::provider::hirsel_core_host(context, provider, &mut row);
        if outcome.status != 0 {
            return outcome;
        }
        let reply = &mut call.reply;
        if operation == COMPILER_EVALUATE
            && outcome.error == IoError::OK
            && matches!(outcome.value, 0 | 12 | 13 | 14)
        {
            // The worker's steps count against this caller like its own.
            let Some((steps, _)) = reply.split_first_chunk::<8>() else {
                return Outcome {
                    value: 10,
                    ..Default::default()
                };
            };
            if !hirsel_rt_kernel::steps::take_many(context, u64::from_le_bytes(*steps), site) {
                return Outcome::CANCELLED;
            }
            reply.drain(..8);
        }
        if outcome.error != IoError::OK
            || (matches!(
                operation,
                CHECK_LIBRARY | COMPILER_CHECK_LIBRARY_INPUT | COMPILE_MODULE
            ) && outcome.value == 0
                && reply.is_empty())
        {
            return Outcome {
                value: 9,
                ..Default::default()
            };
        }
        install_reply(context, reply, output, outcome)
    }
}

/// Install an owned copy of `reply` in the empty Bytes carrier `output` and
/// answer `outcome`, or the capacity failure.
///
/// # Safety
/// `output` is null or a fresh empty Bytes carrier lent by the running task.
pub(crate) unsafe fn install_reply(
    context: *mut Context,
    reply: &[u8],
    output: *mut Buffer,
    outcome: Outcome,
) -> Outcome {
    unsafe {
        if output.is_null() || reply.is_empty() {
            return outcome;
        }
        let len = reply.len();
        let ctx = &*context;
        let charge = hirsel_core_layout::charge::seq(len as u64, 1);
        match hirsel_rt_kernel::block::allocate(
            ctx,
            unsafe { ctx.current.payer() },
            charge,
            len,
            8,
            hirsel_rt_kernel::block::PLAIN,
        ) {
            Ok(data) => {
                std::ptr::copy_nonoverlapping(reply.as_ptr(), data.as_ptr(), len);
                *output = Buffer {
                    data: data.as_ptr(),
                    len,
                    capacity: len,
                };
                outcome
            }
            Err(capacity) => Outcome {
                value: capacity.requested,
                written: capacity.available,
                error: IoError { tag: 1, code: 0 },
                ..Default::default()
            },
        }
    }
}

/// Query the immutable terminal bit on a granted or virtual stream.
/// # Safety
/// Context is running and handle designates a stream grant in this run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_stream_is_terminal(
    context: *mut Context,
    handle: u64,
    _kind: u8,
    site: u64,
) -> hirsel_rt_kernel::provider::Outcome {
    // SAFETY: operands designate a valid entry or run-owned virtual grant.
    let terminal = unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        if handle & host_file::DYNAMIC_GRANT != 0 {
            let Some(terminal) = host_file::resolve_grant(context, handle).terminal else {
                return crate::provider::withdrawn(context, site);
            };
            terminal != host_file::Terminal::No
        } else {
            (*(*(*context).run).capabilities.add((handle - 1) as usize)).terminal
        }
    };
    hirsel_rt_kernel::provider::Outcome {
        value: u64::from(terminal),
        ..Default::default()
    }
}
