use super::{Fault, Tape, format};
use hirsel_rt_host::{
    entry::{self, ServingExecution as _, ServingStartup},
    host_file,
};
use hirsel_rt_kernel::{Context, process::Config};

/// Install the logical host control socket and export directory before the
/// generated entry runs. They occupy ordinary tape objects in both modes.
pub(super) unsafe fn install(
    context: *mut Context,
    config: *const Config,
    host: Option<&std::sync::Arc<ServingStartup>>,
    launch: &hirsel_core_ids::launch::Metadata,
    tape: &std::sync::Arc<Tape>,
    register_dir: &mut dyn FnMut(hirsel_rt_kernel::provider::Provider, u64) -> u64,
) -> Result<(), Fault> {
    // SAFETY: the caller pins the run's context, provider and launch handles.
    unsafe {
        let owner = hirsel_rt_kernel::run_stop::current_execution().ok_or(Fault::Corrupt)?;
        let startup = host
            .cloned()
            .unwrap_or_else(|| std::sync::Arc::new(ServingStartup::replay(launch)));
        if let Some(installed) = owner.serving_startup() {
            if !std::ptr::eq(installed, &*startup) {
                return Err(Fault::Corrupt);
            }
        } else {
            owner
                .install_serving_startup(startup)
                .map_err(|_| Fault::Corrupt)?;
        }
        let files = host_file::files(context);
        let provider = *(*config).provider;
        let scratch = match host {
            Some(host) => {
                let scratch = host.take_scratch(&*config);
                if scratch == 0 {
                    return Err(Fault::Corrupt);
                }
                (
                    *entry::hirsel_core_capability_provider(context, scratch),
                    entry::hirsel_core_capability_handle(context, scratch),
                )
            }
            None => (provider, 0),
        };
        let (p, h) = tape.on_tape(format::GrantBody::Dir { read_only: false }, scratch)?;
        let scratch = register_dir(p, h);
        let control = match host {
            Some(host) => {
                let fd = host
                    .control
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                    .ok_or(Fault::Corrupt)?;
                hirsel_rt_host::os_net::adopt_socket(&raw mut (*files).sockets, fd).map_err(
                    |error| {
                        Fault::Io(hirsel_rt_kernel::provider::IoError::from_errno(
                            error.raw_os_error().unwrap_or(libc::EIO),
                        ))
                    },
                )?
            }
            None => 0,
        };
        let (_, handle) = tape.on_tape(format::BareGrant::Net, (provider, control))?;
        (*files).managed_startup = true;
        (*files).managed_control = (u64::from(handle as u32) << 2, scratch);
        let stream = host
            .map(|host| {
                host.front
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                    .ok_or(Fault::Corrupt)
            })
            .transpose()?;
        (*files).managed_front = Some((tape.clone(), stream));
        Ok(())
    }
}

/// Record the socket grant at the private Runner call that takes it. A managed
/// run that never takes its Front stream emits no grant frame for it.
#[expect(clippy::unreachable, reason = "a managed Front holds its run tape")]
pub(crate) unsafe fn take_front(context: *mut Context) -> u64 {
    // SAFETY: the active guest run owns Files and pins its provider.
    unsafe {
        let files = host_file::files(context);
        let Some((tape, stream)) = (*files).managed_front.take() else {
            return 0;
        };
        let tape = tape
            .downcast::<Tape>()
            .unwrap_or_else(|_| unreachable!("a managed Front holds its run's tape"));
        let key = stream.map_or(0, |fd| {
            hirsel_rt_host::os_net::adopt_socket((*context).host_files.open(), fd)
                .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostHandles"))
        });
        let (provider, handle) = tape
            .on_tape(format::BareGrant::Net, (*(*(*context).run).provider, key))
            .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"Tape"));
        (*files).net_tape = Some(hirsel_rt_host::net::SocketTape::new(provider, handle));
        u64::from(handle as u32) << 2
    }
}
