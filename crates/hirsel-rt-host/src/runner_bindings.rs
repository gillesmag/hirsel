//! Runner-only imports on the current Execution's pinned serving installation.
use crate::entry::ServingStartup;
use hirsel_core_ids::ContentHash;
use hirsel_rt_kernel::Context;
use hirsel_rt_kernel::run_stop::Execution;
use std::ffi::c_void;
use std::io;
use std::sync::Arc;
pub mod adopted;
pub mod leases;
mod own;
pub use adopted::{Adapters, RowCall};
pub use leases::{RegistrationLease, StageRefusal, StagedRegistration};

/// Runner's record on one Execution, made at its first use: the serving
/// startup, the installed generations of a hosted Place, and the tables of the
/// Places a Program started itself.
#[derive(Default)]
pub(crate) struct Runner {
    pub(crate) startup: std::sync::OnceLock<std::sync::Arc<ServingStartup>>,
    generations: leases::Generations,
    adopted: std::sync::OnceLock<Box<adopted::Directory>>,
    own: std::sync::OnceLock<Arc<own::Table>>,
}

impl Runner {
    fn adopted(&self) -> &adopted::Directory {
        self.adopted.get_or_init(Default::default)
    }
}

pub(crate) fn runner(execution: &Execution) -> &Runner {
    execution
        .record_or(|| std::sync::Arc::new(Runner::default()))
        .downcast_ref()
        .expect("the Execution's record is Runner's")
}

/// Runner's record, if this Execution ever served, installed or adopted.
#[inline]
pub(crate) fn installed(execution: &Execution) -> Option<&Runner> {
    execution.record()?.downcast_ref()
}

/// Reads back the startup resources this runtime installed on an Execution.
pub trait ServingExecution {
    /// Install startup resources after registration and before entering the factory.
    fn install_serving_startup(&self, startup: Arc<ServingStartup>) -> io::Result<()>;
    fn serving_startup(&self) -> Option<&ServingStartup>;
}
impl ServingExecution for Execution {
    fn install_serving_startup(&self, startup: Arc<ServingStartup>) -> io::Result<()> {
        runner(self)
            .startup
            .set(startup)
            .map_err(|_| io::ErrorKind::AlreadyExists.into())
    }

    fn serving_startup(&self) -> Option<&ServingStartup> {
        let runner = installed(self)?;
        runner.startup.get().map(Arc::as_ref)
    }
}

/// PACK-15 operand places lent by the checked Runner caller. The write call
/// record carries H by view even when H is empty or has a scalar native ABI.
pub enum RunnerOperands {
    Compute {
        arguments: *const c_void,
    },
    Granted {
        job: *mut c_void,
    },
    TransactLocal(WriteOperands),
    TransactServe(WriteOperands),
    TransactResume(WriteOperands),
    TransactTrigger(WriteOperands),
    TransactAttempt(WriteOperands),
    FencedAttempt(WriteOperands),
    Query {
        declarations: *const c_void,
        call: *const c_void,
    },
}

/// The common native operand layout of a Store draft call. The operation's
/// checked signature fixes the Hirsel type of the call record and result.
pub struct WriteOperands {
    pub draft: *mut c_void,
    pub indexes: *const c_void,
    pub call: *const c_void,
}

/// The root pins the callables and capture owners. A Query caller lends the
/// declarations from its own task and the row checks their registration.
pub trait Installed: Send + Sync {
    /// The closed return type of the handoff. The getter verifies it before writing.
    fn handoff(&self) -> (usize, ContentHash);

    /// Whether `witness`, the handoff a factory linked, is this registration's.
    fn admits(&self, witness: (usize, ContentHash)) -> bool {
        self.handoff() == witness
    }

    /// # Safety
    /// The caller owns an uninitialized place of the checked output type. Exactly
    /// one call can move the registration's task owners into it.
    unsafe fn take(&self, context: *mut Context, out: *mut c_void, handle: u64) -> u8;

    /// # Safety
    /// The typed Runner call owns the output and lends the operands with the
    /// modes of its checked adapter. The implementation checks the handle,
    /// slot and operation before entering that adapter.
    unsafe fn invoke(
        &self,
        execution: &Execution,
        context: *mut Context,
        out: *mut c_void,
        slot: u64,
        operands: RunnerOperands,
    ) -> u8;
}

fn owner(context: &Context) -> Option<&Execution> {
    hirsel_rt_kernel::run_stop::current_execution()
        .filter(|execution| execution.owns_context(context))
}

/// Raise the checked Runner refusal on the calling task.
///
/// # Safety
/// The context belongs to the active task.
pub unsafe fn no_entry(context: *mut Context) -> u8 {
    let message = b"NoEntry";
    // A zero capacity denotes static text. The current task owns its cause cell.
    unsafe {
        hirsel_rt_kernel::object_abi::hirsel_core_raise_string(
            context,
            0,
            message.as_ptr().cast_mut(),
            message.len() as u64,
            0,
        );
    }
    1
}

/// # Safety
/// The checked Runner supplies its fresh output place and its closed type hash.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_installed_bindings(
    context: *mut Context,
    out: *mut c_void,
    descriptor: usize,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
) -> u8 {
    let Some(execution) = owner(unsafe { &*context }) else {
        return unsafe { no_entry(context) };
    };
    let hash = [a, b, c, d]
        .map(u64::to_le_bytes)
        .as_flattened()
        .try_into()
        .unwrap();
    let status = unsafe { leases::take(execution, context, out, (descriptor, ContentHash(hash))) };
    if status == 0 && hirsel_rt_kernel::wake_phases::enabled() {
        hirsel_rt_kernel::wake_phases::record_phase_once(
            Some(std::ptr::from_ref(execution) as usize),
            "activation_bound",
        );
    }
    status
}

unsafe fn invoke(
    context: *mut Context,
    out: *mut c_void,
    handle: u64,
    slot: u64,
    operands: RunnerOperands,
) -> u8 {
    let Some(execution) = owner(unsafe { &*context }) else {
        return unsafe { no_entry(context) };
    };
    if handle & adopted::ADOPTED != 0 {
        let table = installed(execution).and_then(|runner| runner.adopted.get()?.find(handle));
        return match table {
            // SAFETY: the task that adopted the table holds it through this call.
            Some(table) => unsafe { (*table).invoke(context, out, slot, operands) },
            None => unsafe { no_entry(context) },
        };
    }
    let Some(installed) = leases::dispatch(execution, handle) else {
        return unsafe { no_entry(context) };
    };
    unsafe { (&*installed).invoke(execution, context, out, slot, operands) }
}

/// Adopt the registered table of a Place this Program starts, and write its
/// handle. The table's rows then answer the Runner calls that name the handle.
///
/// # Safety
/// The linked Runner supplies its `BoundTable`, that table's `fact` descriptor
/// and a place for the handle, and holds the table until it releases the handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_adopt_bindings(
    context: *mut Context,
    out: *mut u64,
    table: u64,
    fact: u64,
) -> u8 {
    let Some(execution) = owner(unsafe { &*context }) else {
        return unsafe { no_entry(context) };
    };
    unsafe { adopted::adopt(execution, context, out, table as *const u8, fact) }
}

/// Forget a handle: an adopted table, or the draining generation of this
/// resident head, which the host then reaps. A handle this Execution does not
/// hold is ignored.
///
/// # Safety
/// The context belongs to the active task, and no task can still call the handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_release_bindings(context: *mut Context, handle: u64) {
    let Some(execution) = owner(unsafe { &*context }) else {
        return;
    };
    if handle & adopted::ADOPTED == 0 {
        return leases::retire(execution, handle);
    }
    if let Some(directory) = installed(execution).and_then(|runner| runner.adopted.get()) {
        directory.release(handle);
    }
}

macro_rules! runner_call {
    ($name:ident ($($arg:ident : $ty:ty),+) => $operands:expr) => {
        /// # Safety
        /// The admitted Runner supplies the operand places in this operation's checked ABI.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(context: *mut Context, out: *mut c_void, handle: u64, slot: u64,
            $($arg: $ty),+) -> u8 {
            unsafe { invoke(context, out, handle, slot, $operands) }
        }
    };
}

runner_call!(hirsel_core_runner_compute(arguments: *const c_void) => RunnerOperands::Compute { arguments });
runner_call!(hirsel_core_runner_granted(job: *mut c_void) => RunnerOperands::Granted { job });
runner_call!(hirsel_core_runner_query(declarations: *const c_void, call: *const c_void) => RunnerOperands::Query { declarations, call });
runner_call!(hirsel_core_runner_transact_local(draft: *mut c_void, indexes: *const c_void, call: *const c_void) =>
    RunnerOperands::TransactLocal(WriteOperands {draft, indexes, call}));
runner_call!(hirsel_core_runner_transact_serve(draft: *mut c_void, indexes: *const c_void, call: *const c_void) =>
    RunnerOperands::TransactServe(WriteOperands {draft, indexes, call}));
runner_call!(hirsel_core_runner_transact_resume(draft: *mut c_void, indexes: *const c_void, call: *const c_void) =>
    RunnerOperands::TransactResume(WriteOperands {draft, indexes, call}));
runner_call!(hirsel_core_runner_transact_trigger(draft: *mut c_void, indexes: *const c_void, call: *const c_void) =>
    RunnerOperands::TransactTrigger(WriteOperands {draft, indexes, call}));
runner_call!(hirsel_core_runner_transact_attempt(draft: *mut c_void, indexes: *const c_void, call: *const c_void) =>
    RunnerOperands::TransactAttempt(WriteOperands {draft, indexes, call}));
runner_call!(hirsel_core_runner_fenced_attempt(draft: *mut c_void, indexes: *const c_void, call: *const c_void) =>
    RunnerOperands::FencedAttempt(WriteOperands {draft, indexes, call}));
