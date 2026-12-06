//! Foreign-call descriptors pinned by a native execution, and the common
//! native boundary for the C thunks emitted by the linker.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::host::envelope::HostEnvelope;
use crate::{Context, cause, provider::Outcome, tasks};
use hirsel_core_ids::{ForeignThread, foreign_settings::ForeignSettings};
use hirsel_core_layout::abi_layout::{
    self, FOREIGN_RESULT_F32 as RESULT_F32, FOREIGN_RESULT_F64 as RESULT_F64,
};

pub mod contained;
pub mod handles;
pub mod helpers;

use handles::Argument;

/// A C thunk takes an initialized array of argument words and returns the
/// result bits. Its caller retains custody of the words and every loan.
pub type Thunk = unsafe extern "C" fn(*mut u64) -> u64;

/// A nominal kind owns its release thunk. Each linked image has one
/// descriptor per (interface, kind).
#[repr(C)]
pub struct Kind {
    pub release: Thunk,
    pub waits: bool,
    pub interface: u32,
    /// A contained kind's release call (FFI-12). Its `release` thunk is
    /// never entered, and the run's end releases none of its handles.
    pub contained: *const contained::Call,
}

// SAFETY: a kind is an immutable link-time descriptor, and its contained
// call descriptor is too.
unsafe impl Sync for Kind {}

impl Kind {
    pub fn is_contained(&self) -> bool {
        !self.contained.is_null()
    }
}

/// A slot in the checked foreign signature. A Dir is independent of handle kinds.
#[repr(C)]
pub struct Parameter {
    pub kind: *const Kind,
    pub dir: bool,
}

const _: () = {
    assert!(std::mem::size_of::<Parameter>() == abi_layout::FOREIGN_PARAMETER_BYTES);
    assert!(std::mem::offset_of!(Parameter, dir) == abi_layout::FOREIGN_PARAMETER_DIR);
};

/// The helper protocol uses the scheduler's parking adapter privately.
pub const WAIT_OP: u8 = u8::MAX;
pub const RELEASE_WAIT_OP: u8 = u8::MAX - 1;

/// Foreign execution resources owned by one native run.
pub struct Run {
    pub handles: handles::Handles,
    helpers: Option<helpers::Helpers>,
    lanes: Vec<Option<helpers::Helpers>>,
    initial: Option<usize>,
    pub(crate) stop: fn(&Self, Option<&crate::run_stop::Execution>),
    /// The contained provider's fiber stack bytes and its engine, made on the
    /// run's first contained call. A host without that provider leaves it empty.
    pub wasm_stack: usize,
    pub engine: std::sync::OnceLock<Box<dyn std::any::Any + Send + Sync>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Reservation {
    pub(crate) threads: usize,
    pub(crate) stack_bytes: usize,
}

/// Reached interfaces and the host policy for one native execution.
pub struct Plan<'a> {
    pins: &'a [u8],
    width: usize,
    stack: usize,
    wasm_stack: usize,
    initial: Option<usize>,
    pub pinned: usize,
}

impl<'a> Plan<'a> {
    pub fn new(waits: bool, pins: &'a [u8], settings: ForeignSettings) -> std::io::Result<Self> {
        let settings = settings.check().map_err(std::io::Error::other)?;
        let tag = ForeignThread::Initial as u8;
        let initial = pins.iter().position(|pin| *pin == tag);
        if initial.is_some() {
            let here = 0u8;
            let room = crate::host::sys::stack_bounds()
                .and_then(|(bottom, _)| std::ptr::from_ref(&here).addr().checked_sub(bottom));
            if !crate::host::sys::is_initial_thread() || room.is_none_or(|room| room < 2 << 20) {
                return Err(std::io::Error::other(
                    "initial thread or its native stack unavailable",
                ));
            }
        }
        Ok(Self {
            pins,
            width: if waits {
                settings.helper_width as usize
            } else {
                0
            },
            stack: settings.helper_stack as usize,
            wasm_stack: settings.wasm_stack as usize,
            initial,
            pinned: pins
                .iter()
                .filter(|pin| **pin != ForeignThread::Any as u8)
                .count(),
        })
    }

    pub fn claims_initial(&self) -> bool {
        self.initial.is_some()
    }

    pub fn reservation(&self, host: HostEnvelope) -> std::io::Result<Reservation> {
        use std::io::Error;
        let threads = self
            .width
            .checked_add(self.pinned - usize::from(self.claims_initial()))
            .ok_or_else(|| Error::other("host.foreign.helper_width plus owned lanes overflows"))?;
        if threads == 0 {
            return Ok(Reservation::default());
        }
        if host.thread_limit.is_some_and(|limit| threads > limit) {
            return Err(Error::other(format!(
                "host.foreign.helper_width and owned lanes need {threads} thread slots"
            )));
        }
        let page = host.page_bytes;
        let stack_bytes = self
            .stack
            .checked_next_multiple_of(page)
            .and_then(|bytes| bytes.checked_add(page))
            .and_then(|guarded| guarded.checked_mul(threads))
            .ok_or_else(|| Error::other("host.foreign.helper_stack plus guards overflows"))?;
        if [host.memory_limit, host.address_space_limit]
            .into_iter()
            .flatten()
            .any(|limit| stack_bytes as u64 > limit)
        {
            return Err(Error::other(format!(
                "host.foreign.helper_stack: {threads} stacks and their guards require {stack_bytes} bytes"
            )));
        }
        Ok(Reservation {
            threads,
            stack_bytes,
        })
    }

    pub fn start(&self) -> std::io::Result<Run> {
        if self.width != 0 || self.pinned != 0 {
            self.reservation(HostEnvelope::observe()?)?;
        }
        self.start_reserved()
    }

    pub(crate) fn start_reserved(&self) -> std::io::Result<Run> {
        let mut lanes = Vec::new();
        lanes
            .try_reserve_exact(self.pins.len())
            .map_err(std::io::Error::other)?;
        for &pin in self.pins {
            let pin = ForeignThread::from_byte(pin).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "foreign thread pin")
            })?;
            let lane = (pin != ForeignThread::Any)
                .then(|| helpers::Helpers::start(1, self.stack, pin == ForeignThread::Initial))
                .transpose()?;
            lanes.push(lane);
        }
        Ok(Run {
            handles: handles::Handles::default(),
            helpers: (self.width != 0)
                .then(|| helpers::Helpers::start(self.width, self.stack, false))
                .transpose()?,
            lanes,
            initial: self.initial,
            stop: Run::stop,
            engine: Default::default(),
            wasm_stack: self.wasm_stack,
        })
    }
}

impl Run {
    #[expect(clippy::expect_used, reason = "a waits call has its pool")]
    fn pool(&self, interface: u32) -> &helpers::Helpers {
        match interface {
            0 => self.helpers.as_ref(),
            index => self.lanes[index as usize - 1].as_ref(),
        }
        .expect("a reached waits call has its helper pool or lane")
    }

    fn initial(&self) -> Option<&helpers::Helpers> {
        self.initial.and_then(|index| self.lanes[index].as_ref())
    }

    pub(crate) fn serve_initial(&self) {
        if let Some(lane) = self.initial() {
            lane.serve_initial();
        }
    }

    pub(crate) fn close_initial(&self) {
        if let Some(lane) = self.initial() {
            lane.close();
        }
    }

    pub fn close_lanes(&self) {
        for lane in self.lanes.iter().flatten() {
            lane.close();
        }
    }

    fn stop(&self, execution: Option<&crate::run_stop::Execution>) {
        if let Some(stop) = execution.and_then(crate::run_stop::Execution::stop)
            && !crate::run_stop::is_contained()
        {
            self.close_lanes();
            crate::process::uncontained_stop(stop);
        }
        // Embedded teardown keeps issued native operands alive until C returns.
        let pools = self.helpers.iter().chain(self.lanes.iter().flatten());
        for pool in pools.clone() {
            pool.close();
        }
        for pool in pools {
            pool.wait_running();
        }
    }
}

/// An empty loan passes a stable nonnull address aligned for every FFI scalar.
#[unsafe(no_mangle)]
pub static hirsel_core_foreign_empty: u64 = 0;

const NAN32: u32 = 0x7fc0_0000;
const NAN64: u64 = 0x7ff8_0000_0000_0000;

fn is_nan32(bits: u32) -> bool {
    bits & 0x7fff_ffff > 0x7f80_0000
}

fn is_nan64(bits: u64) -> bool {
    bits & 0x7fff_ffff_ffff_ffff > 0x7ff0_0000_0000_0000
}

/// Canonicalize NaNs in an exclusive float loan before delivering it.
///
/// # Safety
/// The checked thunk calls this after C returns. For a nonempty loan, `data`
/// is aligned for `len` initialized elements of `element_bytes` (4 or 8), and
/// the issuing task keeps the range pinned and exclusive through delivery.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_foreign_deliver_float(
    data: *mut u8,
    len: usize,
    element_bytes: usize,
) {
    if len == 0 {
        return;
    }
    // SAFETY: the loan is still exclusive and its typed range is initialized.
    // Integer views accept every IEEE bit pattern without touching FP state.
    unsafe {
        match element_bytes {
            4 => {
                for bits in std::slice::from_raw_parts_mut(data.cast::<u32>(), len) {
                    if is_nan32(*bits) {
                        *bits = NAN32;
                    }
                }
            }
            8 => {
                for bits in std::slice::from_raw_parts_mut(data.cast::<u64>(), len) {
                    if is_nan64(*bits) {
                        *bits = NAN64;
                    }
                }
            }
            #[expect(clippy::unreachable, reason = "the emitter fixes the width")]
            _ => unreachable!("foreign float element width"),
        }
    }
}

/// Enter a bounded, non-suspending C call on this worker's host stack.
///
/// # Safety
/// The thunk and its arguments agree on the C ABI and obey the native
/// contract. The argument frame and the initialized ranges it lends remain
/// live, pinned and appropriately borrowed until the thunk returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_foreign_stack(
    thunk: Thunk,
    args: *mut u64,
    result: u8,
) -> u64 {
    // SAFETY: the thunk is synchronous and the caller pins its arguments.
    unsafe {
        tasks::on_host_stack(
            true,
            #[cfg(feature = "prof")]
            0,
            || invoke(thunk, args, result),
        )
    }
}

/// Enter a C call that may wait on this run's helper pool.
///
/// # Safety
/// The context is the running task in a run with helpers. The result word is
/// writable on success. For the thunk and arguments, see hirsel_core_foreign_stack.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_foreign_wait(
    context: *mut Context,
    thunk: Thunk,
    args: *mut u64,
    result_tag: u8,
    result: *mut u64,
    site: u64,
) -> u8 {
    // SAFETY: the caller pins the task and its run configuration through delivery.
    unsafe {
        crate::process::deny_describe_capability(context);
        tasks::before_provider_entry();
        if tasks::check_cancel(context, site) != 0 {
            return 1;
        }
        let run = &*(*context).foreign.cast::<Run>();
        let outcome = run.pool(0).call(
            context,
            Invocation {
                thunk,
                args,
                result_tag,
                handles: None,
            },
            true,
            site,
        );
        if outcome.status == 0 {
            result.write(outcome.value);
        }
        outcome.status
    }
}

/// One checked foreign call's link-time descriptor, with one parameter row
/// per packed argument.
#[repr(C)]
pub struct Call {
    pub thunk: Thunk,
    pub parameters: *const Parameter,
    pub count: usize,
    pub new_kind: *const Kind,
    pub result_tag: u8,
    pub waits: bool,
    pub release: bool,
    pub interface: u32,
}

const _: () = {
    use hirsel_core_layout::abi_layout::*;
    use std::mem::offset_of;
    assert!(size_of::<Kind>() == FOREIGN_KIND_BYTES);
    assert!(offset_of!(Kind, release) == FOREIGN_KIND_RELEASE as usize);
    assert!(offset_of!(Kind, waits) == FOREIGN_KIND_WAITS);
    assert!(offset_of!(Kind, interface) == FOREIGN_KIND_INTERFACE);
    assert!(offset_of!(Kind, contained) == FOREIGN_KIND_CONTAINED as usize);
    assert!(size_of::<Call>() == FOREIGN_CALL_BYTES);
    assert!(offset_of!(Call, thunk) == FOREIGN_CALL_THUNK as usize);
    assert!(offset_of!(Call, parameters) == FOREIGN_CALL_PARAMETERS as usize);
    assert!(offset_of!(Call, count) == FOREIGN_CALL_COUNT);
    assert!(offset_of!(Call, new_kind) == FOREIGN_CALL_NEW as usize);
    assert!(offset_of!(Call, result_tag) == FOREIGN_CALL_RESULT);
    assert!(offset_of!(Call, waits) == FOREIGN_CALL_WAITS);
    assert!(offset_of!(Call, release) == FOREIGN_CALL_RELEASE);
    assert!(offset_of!(Call, interface) == FOREIGN_CALL_INTERFACE);
};

impl Run {
    /// # Safety
    /// This run's context remains live. The scheduler has joined all tasks
    /// and every issued call was delivered before this orderly exit.
    pub unsafe fn finish(&self, context: *mut Context) {
        while let Some((kind, mut argument)) = self.handles.pop() {
            // FFI-13: a contained handle's instance has gone with its task.
            if kind.is_contained() {
                continue;
            }
            let call = Invocation {
                thunk: kind.release,
                args: argument.as_mut_ptr(),
                result_tag: 0,
                handles: None,
            };
            // SAFETY: the removed table row transfers its release obligation
            // to us, and the call cannot outlive these two argument words.
            unsafe { self.perform(context, call, (kind.interface, kind.waits), false, 0) };
        }
    }

    /// # Safety
    /// The current task (or orderly run end) pins the call through delivery.
    unsafe fn perform(
        &self,
        context: *mut Context,
        call: Invocation,
        (interface, waits): (u32, bool),
        cancellable: bool,
        site: u64,
    ) -> Outcome {
        // SAFETY: perform transfers the unique issued call to the chosen stack.
        unsafe {
            if waits || interface != 0 {
                self.pool(interface).call(context, call, cancellable, site)
            } else {
                tasks::on_host_stack(
                    true,
                    #[cfg(feature = "prof")]
                    site,
                    || call.issue(),
                )
            }
        }
    }

    /// # Safety
    /// The current finalizer exclusively owns its resource and context.
    unsafe fn cleanup_handle(&self, context: *mut Context, ordinal: u64) {
        let Some(kind) = self.handles.kind(ordinal) else {
            return;
        };
        if kind.is_contained() {
            if !self.handles.consume_orphan(ordinal) {
                // SAFETY: as for this function; the release descriptor is static.
                unsafe {
                    let release = &*kind.contained;
                    ((*release.module).operations.release)(context, release, ordinal);
                }
            }
            return;
        }
        let mut argument = [ordinal, 0];
        let parameters = [Parameter {
            kind: std::ptr::from_ref(kind),
            dir: false,
        }];
        let handles = handles::Operands {
            table: &raw const self.handles,
            arguments: &raw mut argument,
            parameters: parameters.as_ptr(),
            count: 1,
            result: None,
            release: true,
            instance: 0,
        };
        // SAFETY: table preflight recognizes a racing use or explicit release.
        // Keep the sole argument and kind table pinned through the cleanup.
        unsafe {
            if handles.prepare(context, 0) == 0 {
                self.perform(
                    context,
                    Invocation {
                        thunk: kind.release,
                        args: argument.as_mut_ptr(),
                        handles: Some(handles),
                        result_tag: 0,
                    },
                    (kind.interface, kind.waits),
                    false,
                    0,
                );
            }
        }
    }
}

/// Release the foreign owners that remain in a resource after its finalizer.
///
/// # Safety
/// The descriptor is the exact layout's foreign cleanup paths, and the
/// exclusive payload stays pinned until cleanup completes. Context belongs
/// to its task, under the finalizer's shield.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_foreign_cleanup(
    context: *mut Context,
    payload: *const u8,
    paths: *const u64,
    len: usize,
) {
    // SAFETY: the current task pins the table or the run has no foreign owners.
    let Some(run) = (unsafe { (*context).foreign.cast::<Run>().as_ref() }) else {
        return;
    };
    // SAFETY: this is the emitted immutable cleanup descriptor.
    let paths = unsafe { std::slice::from_raw_parts(paths, len) };
    let mut before = None;
    loop {
        let ordinal = hirsel_core_layout::next_foreign_handle(paths, before, |offset, width| {
            // SAFETY: each active path names an initialized tag or ordinal.
            unsafe {
                let ptr = payload.add(offset as usize);
                match width {
                    1 => u64::from(ptr.read()),
                    2 => u64::from(ptr.cast::<u16>().read_unaligned()),
                    4 => u64::from(ptr.cast::<u32>().read_unaligned()),
                    8 => ptr.cast::<u64>().read_unaligned(),
                    #[expect(clippy::unreachable, reason = "the emitter fixes the width")]
                    _ => unreachable!("foreign cleanup tag width"),
                }
            }
        });
        if ordinal == 0 {
            break;
        }
        // SAFETY: emitter pins the released resource under its finalizer shield.
        unsafe { run.cleanup_handle(context, ordinal) };
        before = Some(ordinal);
    }
}

#[derive(Clone, Copy)]
pub struct Invocation {
    thunk: Thunk,
    args: *mut u64,
    result_tag: u8,
    handles: Option<handles::Operands>,
}

impl Invocation {
    /// # Safety
    /// On a host or helper stack. This is the sole issue of a prepared call.
    pub unsafe fn issue(self) -> Outcome {
        // SAFETY: the task pins loaned storage and the compiler's ABI frame.
        unsafe {
            if let Some(handles) = self.handles {
                handles.issue();
            }
            let bits = invoke(self.thunk, self.args, self.result_tag);
            self.handles.map_or_else(
                || Outcome {
                    value: bits,
                    ..Outcome::default()
                },
                |handles| handles.deliver(bits),
            )
        }
    }

    /// # Safety
    /// The sole cancellation of a prepared call, before issue.
    pub unsafe fn rollback(self) {
        if let Some(handles) = self.handles {
            // SAFETY: the winning cancellation owns the prepared arguments.
            unsafe { handles.rollback() };
        }
    }
}

/// The shared Hirsel-side entry to the FFI-5 to FFI-7 protocol.
///
/// # Safety
/// Context belongs to the current foreign-enabled run. The checked descriptor
/// and its parameter table are pinned through the call. The kind descriptors are
/// static. The argument words and loans remain live and pinned through
/// delivery. The thunk follows the native contract. The result word is an
/// exclusive destination, written only on success.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_foreign_call(
    context: *mut Context,
    call: *const Call,
    arguments: *mut Argument,
    result: *mut u64,
    site: u64,
) -> u8 {
    // SAFETY: the generated bridge pins the run, descriptor and operands.
    unsafe {
        crate::process::deny_describe_capability(context);
        let call = &*call;
        let cancellable = (call.waits || call.interface != 0) && !call.release;
        if cancellable && tasks::check_cancel(context, site) != 0 {
            return 1;
        }
        let run = &*(*context).foreign.cast::<Run>();
        let handles = handles::Operands {
            table: &raw const run.handles,
            arguments,
            parameters: call.parameters,
            count: call.count,
            result: call.new_kind.as_ref(),
            release: call.release,
            instance: 0,
        };
        let status = handles.prepare(context, site);
        if status != 0 {
            return refuse(context, site, status);
        }
        let invocation = Invocation {
            thunk: call.thunk,
            args: arguments.cast(),
            result_tag: call.result_tag,
            handles: Some(handles),
        };
        let outcome = run.perform(
            context,
            invocation,
            (call.interface, call.waits),
            cancellable,
            site,
        );
        if outcome.status == 0 {
            result.write(outcome.value);
        } else if outcome.status != 1 {
            return refuse(context, site, outcome.status);
        }
        outcome.status
    }
}

/// # Safety
/// The current task owns its prepaid cause cell.
pub unsafe fn refuse(context: *mut Context, site: u64, status: u8) -> u8 {
    let text: &[u8] = match status {
        handles::RELEASED => b"foreign handle released",
        handles::IN_USE => b"foreign handle in use",
        handles::WRONG_KIND => b"foreign handle of another kind",
        handles::ALREADY_HELD => b"foreign pointer already held",
        handles::NEEDS_HOST_DIR => b"foreign call needs a host Dir",
        handles::DISCARDED => b"foreign instance discarded",
        #[expect(clippy::unreachable, reason = "handles emit only these codes")]
        _ => unreachable!("foreign handle refusal"),
    };
    // SAFETY: the literal is static.
    unsafe { fail(context, site, text) };
    1
}

/// Record `Fail(text)` at `site`.
///
/// # Safety
/// The current task owns its prepaid cause cell.
pub unsafe fn fail(context: *mut Context, site: u64, text: &'static [u8]) {
    // SAFETY: the literal lends a permanent String carrier to the cause.
    unsafe {
        crate::causes::record(
            &mut *context,
            cause::Cause::fail(
                cause::StringMessage {
                    data: text.as_ptr().cast_mut(),
                    len: text.len() as u64,
                    capacity: 0,
                },
                site,
            ),
        );
    }
}

/// The caller is already on a host or helper stack.
///
/// # Safety
/// As hirsel_core_foreign_stack, with at least 1 MiB of stack available.
pub unsafe fn invoke(thunk: Thunk, args: *mut u64, result: u8) -> u64 {
    restore_floats();
    // SAFETY: the checked thunk and pinned arguments are the caller's contract.
    let bits = unsafe { thunk(args) };
    restore_floats();
    // Classify the raw bits so a signaling NaN cannot set FP status again.
    match result {
        RESULT_F32 if is_nan32(bits as u32) => u64::from(NAN32),
        RESULT_F64 if is_nan64(bits) => NAN64,
        _ => bits,
    }
}

#[cfg(target_arch = "x86_64")]
fn restore_floats() {
    let mxcsr: u32 = 0x1f80;
    // SAFETY: the memory operand is a readable MXCSR word. The defaults mask
    // traps, clear status and flush-to-zero, and select round to nearest.
    unsafe {
        core::arch::asm!(
            "fninit",
            "ldmxcsr [{mxcsr}]",
            mxcsr = in(reg) &mxcsr,
            options(nostack, preserves_flags, readonly),
        );
    }
}

#[cfg(target_arch = "aarch64")]
fn restore_floats() {
    // SAFETY: zero is the AArch64 FPCR/FPSR default and these registers are
    // writable in user mode.
    unsafe {
        core::arch::asm!(
            "msr fpcr, xzr",
            "msr fpsr, xzr",
            options(nomem, nostack, preserves_flags),
        );
    }
}
