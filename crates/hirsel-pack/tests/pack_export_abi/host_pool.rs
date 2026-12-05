//! Laws whose guests spawn Units run them on an untied pool, the way production
//! hosts Units; a contained worker has none.
use super::*;
use hirsel_rt_kernel::units::HostPool;
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};

pub(crate) type Ended = Receiver<Result<u8, EndReason>>;

/// Run test `name`'s `body` in a child process. An untied pool is
/// process-global, so a law that installs one never shares a process.
pub(crate) fn in_child(name: &str, body: impl FnOnce()) {
    const CHILD: &str = "HIRSEL_PACK_TEST_HOST_POOL";
    if std::env::var_os(CHILD).is_some() {
        return body();
    }
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
        "{child:?}"
    );
}

/// Admit `body` as the root Unit of `execution`.
pub(crate) fn admit<F>(
    pool: &HostPool,
    execution: &Arc<Execution>,
    root_limit: u64,
    body: F,
) -> Ended
where
    F: FnOnce(*mut Context) -> u8 + Send + 'static,
{
    unsafe extern "C" fn trampoline<F: FnOnce(*mut Context) -> u8>(
        ctx: *mut Context,
        config: *const hirsel_rt_kernel::process::Config,
        _: *mut MainResult,
    ) -> u8 {
        // SAFETY: `state` is the boxed body, live until retirement.
        let body = unsafe { &mut *(*config).state.cast::<Option<F>>() };
        body.take().expect("a root runs once")(ctx)
    }
    struct Body(*mut u8);
    // SAFETY: the admitted root alone calls the body, and retirement alone frees it.
    unsafe impl Send for Body {}
    let held = Body(Box::into_raw(Box::new(Some(body))).cast());
    let (ended, end) = channel();
    let config = hirsel_rt_kernel::process::Config {
        launch: std::ptr::null(),
        describe_output: None,
        root_limit,
        args: std::ptr::null(),
        args_len: 0,
        grants: std::ptr::null(),
        grants_len: 0,
        provider: std::ptr::null(),
        state: held.0,
        diagnostic: report,
        describe: None,
        scheduler: SchedulerProvider::default(),
        stop_fd: 2,
        capabilities: std::ptr::null(),
        capabilities_len: 0,
        close_grants: None,
    };
    // SAFETY: the entry takes no grants; its code and state outlive retirement.
    unsafe {
        pool.admit_entry(
            execution.clone(),
            config,
            trampoline::<F>,
            move |_, result| {
                let held = held;
                // SAFETY: every Unit of the execution has retired.
                drop(unsafe { Box::from_raw(held.0.cast::<Option<F>>()) });
                // The test may have failed and gone.
                let _ = ended.send(result);
            },
        )
    }
    .unwrap();
    end
}
