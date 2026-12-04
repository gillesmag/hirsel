//! The local port and replay designations of a crossed served Dir.
use crate::tape::*;

#[derive(Clone, Copy)]
pub(in crate::tape) struct LocalDir {
    pub source: Inner,
    pub word: u64,
    pub served: u64,
}

#[derive(Clone, Copy)]
pub(in crate::tape) struct DirBinding {
    pub ordinal: usize,
    pub word: u64,
}

pub(in crate::tape) fn bind(
    live: &mut Live,
    mount: dir_grants::Mount,
    binding: DirBinding,
    source: Option<Inner>,
) {
    live.objects[binding.ordinal - 1].inner = source;
    live.grants.insert(
        binding.ordinal,
        units::item_grants::CrossGrant::ServedDir(mount),
    );
    live.takes.dir_bindings.insert(mount, binding);
    live.takes.dir_objects.insert(binding.ordinal);
}

pub(in crate::tape) fn created(mount: dir_grants::Mount, source: Inner, word: u64, served: u64) {
    if let Some(group) = tasks::current_group() {
        group.with(|live| {
            live.takes.local_dirs.insert(
                mount,
                LocalDir {
                    source,
                    word,
                    served,
                },
            );
        });
    }
}

/// The recorded close policy follows the mount through a derived Dir, File,
/// or listing, even without a source provider in the replay.
#[unsafe(export_name = "hirsel_rt_recording_served_dir")]
pub(in crate::tape) fn recorded_dir(provider: &Provider, h: u64) -> bool {
    if !dispatch::owns(provider) {
        return false;
    }
    let state = cell_of(provider.state).lock();
    state.generation == generation_of(h)
        && state
            .live
            .as_ref()
            .is_some_and(|live| live.takes.dir_objects.contains(&ordinal_of(h)))
}

pub(in crate::tape) fn derived(live: &mut Live, parent: usize, created: usize) {
    if live.takes.dir_objects.contains(&parent) {
        live.takes.dir_objects.insert(created);
    }
}

/// Activate each mount at the first successful check of its crossing frame,
/// including a refused send. A receiver may replay with the home absent.
pub(in crate::tape) fn crossed(
    group: Option<hirsel_rt_kernel::recording::group::Group>,
    mounts: &[dir_grants::Mount],
) {
    let Some(group) = group else { return };
    for &mount in mounts {
        let local = group
            .with(|live| {
                if live.takes.dir_bindings.contains_key(&mount) || live.fault.is_some() {
                    return None;
                }
                live.takes.local_dirs.get(&mount).copied()
            })
            .flatten();
        let Some(local) = local else { continue };
        let Some(tokens) =
            crate::provide::parked_dir_nexts(&local.source.provider, local.source.handle, mount)
        else {
            crossing_failed(
                group,
                "a served Dir crossed with a wait that could not be promoted",
            );
            return;
        };
        // The pre-crossing server ran locally in both modes. Resolve the
        // published carriers in its handle order, before retargeting any.
        let context = tasks::current_context();
        // SAFETY: the active home task owns its live file registry.
        let registry = unsafe { &mut (*hirsel_rt_host::host_file::files(context)).registry };
        let keys = registry.served_file_keys(&local.source.provider);
        let Some(files) =
            crate::provide::dir_file_keys(&local.source.provider, local.source.handle).and_then(
                |files| {
                    files
                        .into_iter()
                        .map(|source| Some((source, *keys.get(&source)?)))
                        .collect::<Option<Vec<_>>>()
                },
            )
        else {
            crossing_failed(
                group,
                "a served Dir crossed with a file or listing still being delivered",
            );
            return;
        };
        let mut bound = None;
        let mut carried = Vec::new();
        // SAFETY: the home is running on its scheduler and tokens came from
        // this exact root in port order. The closure only checks/writes tape.
        let promoted = unsafe {
            tasks::promote_port_nexts(
                local.source.provider,
                local.source.handle,
                &tokens,
                group.cell().provider,
                |waits| {
                    group
                        .with(|live| {
                            let ordinal = live.unit_object() as usize;
                            let binding = DirBinding {
                                ordinal,
                                word: local.word,
                            };
                            let source = (live.mode == Mode::Record).then_some(local.source);
                            bind(live, mount, binding, source);
                            for &(source_handle, key) in &files {
                                let object = live.unit_object() as usize;
                                live.takes.dir_objects.insert(object);
                                live.objects[object - 1] = Object {
                                    inner: source.map(|source| Inner {
                                        handle: source_handle,
                                        ..source
                                    }),
                                    open_resource: true,
                                };
                                carried.push((key, handle(group.generation, object)));
                            }
                            let args = Args::Literal(Vec::new());
                            for (wait, &token) in waits.iter().zip(&tokens) {
                                let frame = Frame::Issue {
                                    task: wait.task,
                                    op: PORT_NEXT,
                                    object: ordinal as u64,
                                    args: args.clone(),
                                };
                                live.schedule.last = live.schedule.events;
                                live.schedule.events += 1;
                                if live.mode == Mode::Record {
                                    let _ = live.recorder.as_mut().unwrap().frame(&frame);
                                    live.pending.insert(
                                        wait.request as usize,
                                        Pending {
                                            inner: local.source,
                                            task: wait.task,
                                            before: 0,
                                            port_next: Some(token),
                                        },
                                    );
                                } else {
                                    let rep = live.replayer.as_mut().unwrap();
                                    match rep.next() {
                                        Ok(actual) if actual == frame => {}
                                        Ok(actual) => {
                                            let fault = rep.compared(
                                                Mismatch::Schedule,
                                                &actual,
                                                format_args!(
                                                    "promoted PORT_NEXT task={} mount={ordinal}",
                                                    wait.task
                                                ),
                                            );
                                            live.stop_replay(fault);
                                            return None;
                                        }
                                        Err(fault) => {
                                            live.stop_replay(fault);
                                            return None;
                                        }
                                    }
                                }
                            }
                            let handle = handle(group.generation, ordinal);
                            bound = Some(handle);
                            Some(handle)
                        })
                        .flatten()
                },
            )
        };
        let Some(h) = bound.filter(|_| promoted) else {
            crossing_failed(
                group,
                "a served Dir crossed with a wait that could not be promoted",
            );
            return;
        };
        let provider = &group.cell().provider;
        registry.designate_in_unit(local.word, provider, h);
        registry.retarget_served(local.served, *provider, h);
        for (key, handle) in carried {
            registry.retarget_served(key, *provider, handle);
        }
    }
}

fn crossing_failed(group: hirsel_rt_kernel::recording::group::Group, reason: &'static str) {
    group.with(|live| {
        if live.mode == Mode::Record {
            live.recorder.as_mut().unwrap().cut(reason);
        } else if live.fault.is_none() {
            live.schedule_fault(None);
        }
    });
}
