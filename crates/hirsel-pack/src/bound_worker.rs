//! Enter a synchronous Place's execution. The operation and result live on the
//! host stack, which a contained stop always returns to.
use hirsel_rt_kernel::run_stop::{ContainedWorker, Execution};
use hirsel_rt_kernel::{
    Context,
    process::{self, MainResult},
    run_stop::EndReason,
    tasks::SchedulerProvider,
};
use std::{mem::MaybeUninit, ptr};

#[derive(Debug, PartialEq, Eq)]
pub enum RunError {
    Ended(EndReason),
    Startup(u8),
}

pub(crate) fn run<R, F>(
    worker: &mut ContainedWorker,
    execution: &Execution,
    limit: u64,
    mut operation: F,
) -> Result<R, RunError>
where
    F: FnMut(*mut Context) -> R,
{
    struct Call<'a, F, R> {
        operation: &'a mut F,
        result: Option<R>,
    }
    unsafe extern "C" fn enter<F: FnMut(*mut Context) -> R, R>(
        ctx: *mut Context,
        config: *const process::Config,
        _: *mut MainResult,
    ) -> u8 {
        // SAFETY: run pins this call on the worker's host stack through return.
        let call = unsafe { &mut *(*config).state.cast::<Call<'_, F, R>>() };
        call.result = Some((call.operation)(ctx));
        0
    }
    unsafe extern "C" fn diagnostic(_: *mut u8, _: *const u8, _: usize) {}
    let mut call = Call {
        operation: &mut operation,
        result: None,
    };
    let config = process::Config {
        root_limit: limit,
        args: ptr::null(),
        args_len: 0,
        grants: ptr::null(),
        grants_len: 0,
        provider: ptr::null(),
        state: (&raw mut call).cast(),
        diagnostic,
        describe: None,
        scheduler: SchedulerProvider::default(),
        stop_fd: 2,
        capabilities: ptr::null(),
        capabilities_len: 0,
        close_grants: None,
        launch: ptr::null(),
        describe_output: None,
    };
    // SAFETY: the callback, state and result are borrowed for this synchronous call.
    let status =
        unsafe { worker.run(execution, &config, enter::<F, R>) }.map_err(RunError::Ended)?;
    call.result.ok_or(RunError::Startup(status))
}

/// The live, native capture values of a registration that needs no guest owners.
pub(super) struct FrozenCaptures {
    storage: Box<[MaybeUninit<u8>]>,
}

impl FrozenCaptures {
    /// Each route reserves its native size plus alignment padding at its shared offset.
    pub(super) fn capture(&self, offset: usize, align: usize) -> usize {
        let at = self.storage[offset..].as_ptr();
        at.wrapping_add(at.align_offset(align)).expose_provenance()
    }

    /// Rebind each plain value to aligned host storage. Padding may be uninitialized.
    ///
    /// # Safety
    /// Each address must borrow its candidate's initialized capture from the live table.
    pub(super) unsafe fn from_rows(
        rows: &[crate::BoundRow],
    ) -> Result<Option<Self>, crate::ActivationError> {
        if rows
            .iter()
            .any(|row| !row.candidate.plain || row.declarations.is_some())
        {
            return Ok(None);
        }
        let size = rows
            .iter()
            .try_fold(0usize, |total, row| {
                total
                    .checked_add(row.candidate.size as usize)?
                    .checked_add(row.candidate.align as usize - 1)
            })
            .ok_or(crate::ActivationError::Layout)?;
        let mut storage = Vec::new();
        storage
            .try_reserve_exact(size)
            .map_err(|_| crate::ActivationError::Layout)?;
        storage.resize(size, MaybeUninit::uninit());
        let mut storage = storage.into_boxed_slice();
        let mut remaining = &mut storage[..];
        for row in rows {
            let align = row.candidate.align as usize;
            let size = row.candidate.size as usize;
            let (slot, rest) = remaining.split_at_mut(size + align - 1);
            let padding = slot.as_ptr().align_offset(align);
            let target = &mut slot[padding..padding + size];
            if !target.is_empty() {
                // SAFETY: the plain recipe permits copying padding. The source is
                // live, and this disjoint target has its native size and alignment.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        std::ptr::with_exposed_provenance(row.capture),
                        target.as_mut_ptr(),
                        target.len(),
                    );
                }
            }
            remaining = rest;
        }
        Ok(Some(Self { storage }))
    }
}
