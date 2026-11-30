use hirsel_rt_kernel::process::Entry;
use hirsel_rt_kernel::{
    Context,
    process::{Config, MainResult},
    run_stop::EndReason,
};

struct RootCall {
    entry: Entry,
    config: *const Config,
}

unsafe extern "C" fn invoke(context: *mut Context, result: *mut u8, argument: *mut u8) -> u8 {
    // SAFETY: enter_root pins RootCall and the MainResult destination.
    unsafe {
        *result.cast::<MainResult>() = MainResult::default();
        let call = &*argument.cast::<RootCall>();
        let timing = crate::law_timing::body();
        let failed = (call.entry)(context, call.config, result.cast());
        if let Some(timing) = timing {
            timing.finish();
        }
        failed
    }
}

/// Install the launcher's providers and admit the root snapshot before guest entry.
/// # Safety
/// The launcher pins the config, grant table, entry and result through the root run.
pub(crate) unsafe fn enter_root(
    context: &mut Context,
    config: &Config,
    entry: Entry,
    result: &mut MainResult,
) -> Result<u8, EndReason> {
    unsafe {
        hirsel_rt_kernel::provider::try_install(config.provider).map_err(EndReason::RunStop)?;
        for i in 0..config.capabilities_len {
            hirsel_rt_kernel::provider::try_install((*config.capabilities.add(i)).provider)
                .map_err(EndReason::RunStop)?;
        }
        let mut call = RootCall { entry, config };
        #[cfg(feature = "record")]
        let tape = match hirsel_rt_kernel::recording::prepare_root(context, config, entry) {
            Ok(tape) => tape,
            Err(status) => return Ok(status),
        };
        crate::tasks::run_root_with_unit_contained(
            context,
            invoke,
            (&raw mut call).cast(),
            std::ptr::from_mut(result).cast(),
            size_of::<RootCall>(),
            size_of::<MainResult>(),
            config.scheduler,
            None,
            #[cfg(feature = "record")]
            tape,
            #[cfg(not(feature = "record"))]
            (),
            #[cfg(feature = "record")]
            Some(&mut |failed| hirsel_rt_kernel::recording::finish_root(config, entry, failed)),
        )
    }
}
