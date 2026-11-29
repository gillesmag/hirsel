//! The native call side of Runner's five closed binding adapters. Only the
//! checked Hirsel caller constructs Store drafts, handles, grants and results.
use crate::packed_place::{Capture, Entry, PackedError};
use hirsel_code::Refusal;
use hirsel_core_rt::run_stop::Execution;
use hirsel_mod::RegistrationKind;
use hirsel_rt_kernel::Context;
use std::ffi::c_void;

/// PACK-15 operand places lent by the checked Runner caller. The write call
/// record carries H by view even when H is empty or has a scalar native ABI.
pub enum RunnerOperands {
    Compute {
        arguments: *const c_void,
    },
    Granted {
        job: *mut c_void,
    },
    Transact {
        draft: *mut c_void,
        indexes: *const c_void,
        call: *const c_void,
    },
    FencedAttempt {
        draft: *mut c_void,
        indexes: *const c_void,
        call: *const c_void,
    },
    Query {
        call: *const c_void,
    },
}

pub struct RunnerCall<'a> {
    execution: &'a Execution,
    entry: &'a Entry,
    capture: Capture,
}

impl<'a> RunnerCall<'a> {
    pub(super) fn new(execution: &'a Execution, entry: &'a Entry, capture: Capture) -> Self {
        Self {
            execution,
            entry,
            capture,
        }
    }

    pub fn execution(&self) -> &'a Execution {
        self.execution
    }

    /// The registration bounds to give this task when starting a granted job.
    pub fn entry(&self) -> &Entry {
        self.entry
    }

    /// Call the selected adapter with its checkout's capture on the current
    /// Runner task. Language failure is reported separately from the typed
    /// result the adapter constructs directly into `out`.
    ///
    /// # Safety
    /// The native caller must use the checked Runner ABI for its closed G and
    /// H. All operand places must satisfy their declared modes and lifetimes.
    /// `out` must be uninitialized space for the kind's exact result. Granted
    /// transfers its packed job only on entry to the adapter. The host holds
    /// this checkout outside the worker and joins the task before returning it.
    pub unsafe fn invoke(
        &mut self,
        ctx: *mut Context,
        out: *mut c_void,
        operands: RunnerOperands,
    ) -> Result<(), PackedError> {
        use RegistrationKind as Kind;
        type Compute =
            unsafe extern "C" fn(*mut Context, *mut c_void, *const c_void, *const c_void) -> u8;
        type Granted =
            unsafe extern "C" fn(*mut Context, *mut c_void, *const c_void, *mut c_void) -> u8;
        type Write = unsafe extern "C" fn(
            *mut Context,
            *mut c_void,
            *const c_void,
            *mut c_void,
            *const c_void,
            *const c_void,
        ) -> u8;
        type Query = unsafe extern "C" fn(
            *mut Context,
            *mut c_void,
            *const c_void,
            *const c_void,
            *const c_void,
        ) -> u8;
        if !self.execution.owns_context(unsafe { &*ctx }) {
            return Err(PackedError::Entry(Refusal::Mismatch("Place execution")));
        }
        let address = self.entry.adapter;
        let capture = self.capture.address as *const c_void;
        // SAFETY: the image directory selects the closed adapter. Store supplies
        // its checked operands, and with_entry pins both the image and capture.
        let status = unsafe {
            match (self.entry.candidate.kind, operands) {
                (Kind::Compute, RunnerOperands::Compute { arguments }) => {
                    std::mem::transmute::<usize, Compute>(address)(ctx, out, capture, arguments)
                }
                (Kind::Granted, RunnerOperands::Granted { job }) => {
                    std::mem::transmute::<usize, Granted>(address)(ctx, out, capture, job)
                }
                (
                    Kind::Transact,
                    RunnerOperands::Transact {
                        draft,
                        indexes,
                        call,
                    },
                )
                | (
                    Kind::FencedAttempt,
                    RunnerOperands::FencedAttempt {
                        draft,
                        indexes,
                        call,
                    },
                ) => std::mem::transmute::<usize, Write>(address)(
                    ctx, out, capture, draft, indexes, call,
                ),
                (Kind::Query, RunnerOperands::Query { call }) => {
                    let declarations = self
                        .capture
                        .declarations
                        .ok_or(PackedError::Activation(crate::ActivationError::Contract))?;
                    std::mem::transmute::<usize, Query>(address)(
                        ctx,
                        out,
                        capture,
                        declarations.get() as *const c_void,
                        call,
                    )
                }
                _ => return Err(PackedError::Entry(Refusal::NoEntry)),
            }
        };
        if status == 0 {
            Ok(())
        } else {
            Err(PackedError::Adapter(status))
        }
    }
}
