//! Enter a synchronous Place's execution. The operation and result live on the
//! host stack, which a contained stop always returns to.
use hirsel_core_rt::run_stop::{ContainedWorker, Execution};
use hirsel_rt_kernel::{
    Context,
    process::{self, MainResult},
    run_stop::EndReason,
    tasks::SchedulerProvider,
};
use std::ptr;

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
