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
    /// The run word replay hands a returning Dir; a Dir its Unit derived
    /// has none until replay mints one where it first returns. That word is a
    /// second designation of the object beside the host's own, as the host
    /// word is not seen where the Dir is derived.
    pub word: Option<u64>,
}

pub(in crate::tape) fn bind(
    live: &mut Live,
    dir: dir_grants::Dir,
    binding: DirBinding,
    source: Option<Inner>,
) {
    live.objects[binding.ordinal - 1].inner = source;
    live.grants.insert(
        binding.ordinal,
        units::item_grants::CrossGrant::ServedDir(dir),
    );
    live.takes.dir_bindings.insert(dir, binding);
    live.takes.dir_objects.insert(binding.ordinal);
}

/// A live object of the port that moves to the home tape with the mount: a
/// File or listing by its source and registry keys, or a derived Dir by its
/// source key, server handle id and the run's words that designate it.
enum Carried {
    File(u64, u64),
    Dir(u64, std::num::NonZeroU64, Vec<u64>),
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
                if live
                    .takes
                    .dir_bindings
                    .contains_key(&dir_grants::Dir::root(mount))
                    || live.fault.is_some()
                {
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
        let mut words = registry.served_dir_words(&local.source.provider);
        let Some(objects) =
            crate::provide::dir_objects_of(&local.source.provider, local.source.handle).and_then(
                |objects| {
                    objects
                        .into_iter()
                        .map(|object| {
                            Some(match object.dir {
                                None => Carried::File(object.key, *keys.get(&object.key)?),
                                Some(id) => Carried::Dir(
                                    object.key,
                                    id,
                                    words.remove(&object.key).unwrap_or_default(),
                                ),
                            })
                        })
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
        let mut designated = Vec::new();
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
                                word: Some(local.word),
                            };
                            let source = (live.side.mode() == Mode::Record).then_some(local.source);
                            bind(live, dir_grants::Dir::root(mount), binding, source);
                            for object in &objects {
                                let ordinal = live.unit_object() as usize;
                                let h = handle(group.generation, ordinal);
                                let from = |handle| source.map(|source| Inner { handle, ..source });
                                match object {
                                    &Carried::File(source_handle, key) => {
                                        live.takes.dir_objects.insert(ordinal);
                                        live.objects[ordinal - 1] = Object {
                                            inner: from(source_handle),
                                            open_resource: true,
                                        };
                                        carried.push((key, h));
                                    }
                                    Carried::Dir(source_handle, id, words) => {
                                        let dir = dir_grants::Dir {
                                            mount,
                                            name: dir_grants::Name::Port(*id),
                                        };
                                        let word = words.first().copied();
                                        let binding = DirBinding { ordinal, word };
                                        bind(live, dir, binding, from(*source_handle));
                                        designated.extend(words.iter().map(|&word| (word, h)));
                                    }
                                }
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
                                if live.side.mode() == Mode::Record {
                                    if let Some(rec) = live.side.record() {
                                        let _ = rec.frame(&frame);
                                    }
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
                                    let Some(rep) = live.side.replay() else {
                                        return None;
                                    };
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
        for (word, handle) in designated {
            registry.designate_in_unit(word, provider, handle);
        }
    }
}

fn crossing_failed(group: hirsel_rt_kernel::recording::group::Group, reason: &'static str) {
    group.with(|live| {
        if live.side.mode() == Mode::Record {
            if let Some(rec) = live.side.record() {
                rec.cut(reason);
            }
        } else if live.fault.is_none() {
            live.schedule_fault(None);
        }
    });
}
