use super::*;
use hirsel_core_ids::launch::GrantKind;

thread_local! {
    /// Active single-unit static capability table (`!run.units`), updated in
    /// place if a static capability crosses a same-unit connection.
    static STATIC_CAPS: std::cell::Cell<(*mut Grant, usize)> =
        const { std::cell::Cell::new((ptr::null_mut(), 0)) };
}

pub(in crate::tape) unsafe fn update_static_grant(
    word: u64,
    provider: *const Provider,
    handle: u64,
) -> bool {
    let Some(idx) = word.checked_sub(1).and_then(|i| usize::try_from(i).ok()) else {
        return false;
    };
    STATIC_CAPS.with(|cell| {
        let (ptr, len) = cell.get();
        if ptr.is_null() || idx >= len {
            return false;
        }
        // SAFETY: `!run.units` runs on this single thread while RestoreRun pins the table.
        let grant = unsafe { &mut *ptr.add(idx) };
        grant.provider = provider;
        grant.handle = if grant.is(GrantKind::Dir) {
            handle | (grant.handle & hirsel_core_ids::host_op::DIR_READ_ONLY)
        } else {
            handle
        };
        true
    })
}

pub(super) struct RestoreRun {
    context: *mut Context,
    saved_run: *const Config,
    saved_caps: (*mut Grant, usize),
}

impl RestoreRun {
    pub(super) unsafe fn enter(
        context: *mut Context,
        substituted: *const Config,
        caps: &mut [Grant],
    ) -> Self {
        // SAFETY: the caller pins context, substituted, and caps for the guard's lifetime.
        let saved_run = unsafe {
            let prev = (*context).run;
            (*context).run = substituted;
            prev
        };
        let saved_caps = STATIC_CAPS.with(|cell| cell.replace((caps.as_mut_ptr(), caps.len())));
        Self {
            context,
            saved_run,
            saved_caps,
        }
    }
}

impl Drop for RestoreRun {
    fn drop(&mut self) {
        STATIC_CAPS.with(|cell| cell.set(self.saved_caps));
        // SAFETY: the context stays pinned through invoke; the original config outlives invoke.
        unsafe { (*self.context).run = self.saved_run };
    }
}

pub(super) fn push_capability(
    providers: &mut Vec<Box<Provider>>,
    capabilities: &mut Vec<Grant>,
    kind: u8,
    provider: Provider,
    handle: u64,
    terminal: bool,
) -> u64 {
    let boxed = Box::new(provider);
    let ptr: *const Provider = &*boxed;
    providers.push(boxed);
    let idx = capabilities.len();
    capabilities.push(Grant {
        kind,
        provider: ptr,
        handle,
        terminal,
    });
    (idx + 1) as u64
}

unsafe fn record_header(
    context: *mut Context,
    config: *const Config,
    run: &Run,
    tape_id: [u8; 16],
) -> Result<Header, &'static str> {
    // SAFETY: startup pins the launch inputs and their owned grants.
    unsafe {
        let mut arg = Vec::new();
        put_varint(&mut arg, (*config).args_len as u64);
        for i in 0..(*config).args_len {
            let b = &*(*config).args.add(i);
            put_varint(&mut arg, b.len as u64);
            if b.len != 0 {
                arg.extend_from_slice(std::slice::from_raw_parts(b.data, b.len));
            }
        }
        write_launch(
            &mut arg,
            &*(*config).launch,
            !run.host.is_null(),
            &run.build,
        );
        let grants = if (*(*config).launch).is_describe() {
            Grants::default()
        } else {
            record_grants(context, config, run)?
        };
        Ok(Header {
            kind: TapeKind::Run(grants),
            tape_id,
            identity: run.identity.clone(),
            revision: run.revision,
            charge_policy: 0,
            limit: (*config).root_limit,
            bound: 0,
            chooser: hirsel_rt_kernel::recording::chooser(),
            arg,
        })
    }
}

unsafe fn record_grants(
    context: *mut Context,
    config: *const Config,
    run: &Run,
) -> Result<Grants, &'static str> {
    // SAFETY: a non-describe launch pins its checked grants through snapshotting.
    unsafe {
        let mut grants = Grants::default();
        let net = entry::hirsel_core_entry_grant(config, GrantKind::Net as u8, 0);
        if net != 0 {
            let handle = entry::hirsel_core_capability_handle(context, net);
            grants
                .net_rules
                .extend_from_slice(hirsel_rt_host::net::Rules::from_handle(handle).as_slice());
            // Only an isolated launch (prepare, install or a Store operation)
            // grants a Net with no rule. Replay cannot reconstruct that grant.
            if grants.net_rules.is_empty() {
                return Err("an isolated launch's empty Net grant is outside every tape");
            }
        }
        for i in 0..run.requirements_len {
            let req = &*run.requirements.add(i);
            if matches!(req.grant(), Some(GrantKind::Secret | GrantKind::Cred)) {
                let source = entry::hirsel_core_entry_grant(config, req.kind, req.ordinal());
                let handle = entry::hirsel_core_capability_handle(context, source);
                if req.is(GrantKind::Secret) {
                    grants.secret_grants.push(
                        (*(handle as *const hirsel_rt_host::secret::Granted))
                            .record
                            .clone(),
                    );
                } else {
                    grants.cred_grants.push(
                        (*(handle as *const hirsel_rt_host::cred::Granted))
                            .record
                            .clone(),
                    );
                }
            }
        }
        let env = entry::hirsel_core_entry_grant(config, GrantKind::Env as u8, 0);
        if env != 0 {
            let handle = entry::hirsel_core_capability_handle(context, env);
            grants.env = Some(hirsel_rt_host::env::from_handle(handle).record());
        }
        Ok(grants)
    }
}

type Helpers = (
    Vec<crate::tape::helper_replay::Stream>,
    crate::tape::helper_replay::Run,
);

pub(super) struct Prepared {
    pub(super) tape: Tape,
    pub(super) startup: crate::tape::Startup,
    pub(super) launch_revision: [u8; 32],
    pub(super) helpers: Option<Helpers>,
    pub(super) abort: ReplayAbort,
}

/// Prepare a captured root before handing it to the unit scheduler.
/// # Safety
/// Config and the context's grant registry remain pinned through the run.
#[unsafe(export_name = "hirsel_rt_recording_prepare_root")]
unsafe fn prepare_root(
    context: *mut Context,
    config: *const Config,
    entry: Entry,
) -> Result<hirsel_rt_kernel::tasks::UnitGroup, u8> {
    if !std::ptr::fn_addr_eq(entry, invoke as Entry) {
        return Ok(None);
    }
    // SAFETY: this entry's Config contains a pinned Run.
    unsafe {
        let run = &mut *(*config).state.cast::<Run>();
        let expect = Expect {
            identity: &run.identity,
            charge_policy: 0,
            limit: (*config).root_limit,
            arg: None,
            across: run.mode == 2,
        };
        let abort = ReplayAbort {
            stderr: run.stderr,
            sources: run.sources,
            diagnose: run.mode == 2,
        };
        let mut launch_revision = run.revision;
        let mut helpers = None;
        let opened = if let Some(mut replay) = run.replay.take() {
            if run.mode == PINNED_REPLAY {
                match read_launch(&replay.stored.arg, replay.stored.revision) {
                    Ok((_, _, build)) if build != run.build => {
                        return Err(refused(run, OpenError::Refused(Refusal::Build)));
                    }
                    Err(_) => return Err(refused(run, OpenError::Unreadable(Fault::Corrupt))),
                    _ => (),
                }
            }
            launch_revision = replay.stored.revision;
            crate::tape::units::replay::set_across(replay.stored.revision != run.revision);
            let streams = match replay.helper_streams() {
                Ok(streams) => streams,
                Err(e) => return Err(refused(run, e)),
            };
            if run.launch.is_describe() && !streams.is_empty() {
                return Err(refused(run, OpenError::Unreadable(Fault::Corrupt)));
            }
            let shared = crate::tape::helper_replay::Run::of(&replay);
            if replay.chosen().is_ok_and(|(stream, _)| stream != 0) {
                // `--unit` names a helper: it replays alone, without the root.
                if let Err(e) = replay.admit(run.revision, &expect) {
                    return Err(refused(run, e));
                }
                crate::tape::helper_replay::start(context, streams, &shared, abort);
                let failed = crate::tape::units::verdicts::conclude(run.stderr, None);
                let status = i32::from(crate::tape::replay_delivery::outputs::finish(u8::from(
                    failed,
                )));
                crate::coverage::exiting(status);
                libc::_exit(status);
            }
            helpers = Some((streams, shared));
            Tape::open_with_startup(run.revision, TapeInput::Replay(replay), &expect)
        } else {
            let (dir, name) = match tape_directory(&mut run.sink, &run.path) {
                Ok(place) => place,
                Err(error) => return recording_refused(run, error),
            };
            let mut tape_id = run.record_id.unwrap_or_default();
            if run.record_id.is_none() {
                let n = hirsel_rt_kernel::host::sys::random(tape_id.as_mut_ptr(), tape_id.len(), 0);
                if n != tape_id.len() as isize {
                    return recording_refused(run, std::io::Error::last_os_error());
                }
                // The unit recording law uses a fixed tape id.
                if let Some(v) = std::env::var_os("HIRSEL_TAPE_ID_FIXED") {
                    tape_id = [0; 16];
                    tape_id[..8].copy_from_slice(&(v.len() as u64 + 0x5eed).to_le_bytes());
                }
            }
            let header = match record_header(context, config, run, tape_id) {
                Ok(header) => header,
                Err(error) => return recording_refused(run, error),
            };
            Tape::open_with_limit(
                run.revision,
                TapeInput::Record {
                    dir,
                    name,
                    header: &header,
                },
                &expect,
                run.file_limit,
            )
        };
        let (tape, startup) = match opened {
            Ok(t) => t,
            Err(e) if run.file_limit.is_some() => {
                return recording_refused(run, format_args!("{e:?}"));
            }
            Err(e) => return Err(refused(run, e)),
        };
        if run.mode != 0 {
            tape.set_replay_abort(abort);
        }
        let owner = tape.group();
        run.prepared = Some(Prepared {
            tape,
            startup,
            launch_revision,
            helpers,
            abort,
        });
        Ok(Some(owner))
    }
}

/// The ordinary recording command refuses startup errors; debug reports them
/// as missing evidence and let the original test run without a recorder.
fn recording_refused(
    run: &mut Run,
    error: impl std::fmt::Display,
) -> Result<hirsel_rt_kernel::tasks::UnitGroup, u8> {
    if run.file_limit.is_none() {
        return Err(stopped(run, error));
    }
    let line = format!("record: unavailable: {error}\n");
    // SAFETY: run owns the stderr duplicate through the launch.
    unsafe { hirsel_rt_host::os::diagnostic(run.stderr, line.as_ptr(), line.len()) };
    Ok(None)
}

/// Check END after the root task has finished its final scheduler event.
/// # Safety
/// Config keeps its original state through completion.
#[unsafe(export_name = "hirsel_rt_recording_finish_root")]
unsafe fn finish_root(config: *const Config, entry: Entry, failed: u8, charge: u64) -> u8 {
    if !std::ptr::fn_addr_eq(entry, invoke as Entry) {
        return failed;
    }
    // SAFETY: this entry's Config contains a pinned Run.
    let run = unsafe { &mut *(*config).state.cast::<Run>() };
    let Some((tape, how, outcome)) = run.ending.take() else {
        return failed;
    };
    let ending = Ending::Finished {
        how,
        outcome,
        charge,
    };
    match tape.end_with_truncation(&ending) {
        Ok(None) if run.mode != 0 => {
            run.stop = Some(0);
            0
        }
        Ok(Some(truncated)) => {
            run.record_truncated = Some(truncated);
            failed
        }
        Ok(None) => failed,
        Err(fault) => stopped(run, fault),
    }
}
