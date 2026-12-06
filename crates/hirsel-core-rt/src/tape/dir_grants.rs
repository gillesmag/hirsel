//! Names of the root directories constructed by `provide.dir`.
use super::{Inner, Live, cell_of, dispatch, generation_of, ordinal_of};
use super::{schedule::TapeState, tasks, units};
use hirsel_core_ids::host_op::DIR_READ_ONLY;
use hirsel_rt_kernel::provider::Provider;
use std::num::NonZeroU64;

#[path = "dir_grants/mounts.rs"]
pub(super) mod mounts;
pub(crate) use hirsel_tape_format::DirMount as Mount;
pub(super) use hirsel_tape_format::{DirName as Name, ServedDir as Dir, ServedDirGrant as Grant};

/// A served Dir word's grant as its port names it: the root, or a Dir the
/// home derived through the port before the mount crossed.
pub(super) fn resolve(word: u64, provider: &Provider, handle: u64) -> Option<Grant> {
    let (mount, id) = crate::provide::served_dir(provider, handle)?;
    Some(Grant {
        dir: Dir {
            mount,
            name: id.map_or(Name::Root, Name::Port),
        },
        read_only: word & DIR_READ_ONLY != 0,
    })
}

/// Number a successful construction without allocating an object slot in
/// the Unit's tape. Capture still refuses to export the mount.
pub(crate) fn created(provider: Provider, root: u64, word: u64, served: u64) -> Option<Mount> {
    let mount = tasks::current_group()?.with(|live| {
        let ordinal = live
            .takes
            .dir_mounts
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .unwrap_or_else(|| hirsel_rt_kernel::run_stop::stop_static(b"TapeSlots"));
        live.takes.dir_mounts = ordinal.get();
        Mount {
            stream: units::stream(live),
            ordinal,
        }
    })?;
    mounts::created(
        mount,
        Inner {
            provider,
            handle: root,
        },
        word,
        served,
    );
    Some(mount)
}

pub(crate) fn source(provider: &Provider, h: u64) -> Option<(Provider, u64)> {
    if !dispatch::owns(provider) {
        return None;
    }
    let state = cell_of(provider.state).lock();
    if state.generation != generation_of(h) {
        return None;
    }
    let live = state.live.as_ref()?;
    let inner = live.objects.get(ordinal_of(h).checked_sub(1)?)?.inner?;
    Some((inner.provider, inner.handle))
}

pub(super) fn derived(live: &mut Live, parent: usize, created: usize) {
    mounts::derived(live, parent, created);
}

#[cfg(test)]
mod promotion_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provide::{hirsel_core_provide_dir, hirsel_core_provide_net, served_dir};
    use crate::tape::{Ending, Mode, Tape, tests::*, units::item_grants};
    use hirsel_core_layout::cross::CAPABILITY;
    use hirsel_rt_host::entry::{hirsel_core_capability_handle, hirsel_core_capability_provider};
    use hirsel_rt_kernel::{Context, provider::Provider};

    /// Resolve a live capability as its host operation would.
    unsafe fn resolve(context: *mut Context, word: u64) -> (Provider, u64) {
        // SAFETY: the test runs with the context and the grant both pinned.
        unsafe {
            (
                *hirsel_core_capability_provider(context, word),
                hirsel_core_capability_handle(context, word),
            )
        }
    }

    fn dir_mount(provider: &Provider, generation: u64) -> Option<Mount> {
        served_dir(provider, generation).map(|(mount, _)| mount)
    }

    #[test]
    fn served_dir_mounts_keep_aliases_and_reject_reused_generations() {
        let mut store = Store::default();
        let mut capture = header(REVISION);
        capture.kind = hirsel_tape_format::TapeKind::Run(hirsel_tape_format::Grants::default());
        for mode in [Mode::Record, Mode::Replay] {
            in_task(mode == Mode::Record, &mut |context| {
                // SAFETY: the task owns its context and balances its limits.
                unsafe {
                    let (tape, _) =
                        Tape::open(REVISION, store.dir(), b"t", mode, &capture, &expect()).unwrap();
                    let refused = hirsel_core_provide_dir(context, u64::MAX, 0);
                    assert_eq!(refused.value, 0);
                    let a = hirsel_core_provide_dir(context, 64, 0).value;
                    let net = hirsel_core_provide_net(context, 64, 0).value;
                    let (net, net_root) = resolve(context, net);
                    assert!(dir_mount(&net, net_root).is_none());

                    (*context).limit_enter(4096).unwrap();
                    let b = hirsel_core_provide_dir(context, 64, 0).value;
                    let (port, generation) = resolve(context, b);
                    assert_eq!(dir_mount(&port, generation).unwrap().ordinal.get(), 2);
                    (*context).limit_exit();
                    assert!(dir_mount(&port, generation).is_none());

                    let c = hirsel_core_provide_dir(context, 64, 0).value;
                    let (reused, replacement) = resolve(context, c);
                    assert_eq!(reused.state, port.state);
                    assert!(dir_mount(&reused, generation).is_none());
                    assert_eq!(dir_mount(&reused, replacement).unwrap().ordinal.get(), 3);

                    let (port, root) = resolve(context, a);
                    let expected = Mount {
                        stream: 0,
                        ordinal: NonZeroU64::MIN,
                    };
                    assert_eq!(dir_mount(&port, root), Some(expected));
                    let alias = a | hirsel_core_ids::host_op::DIR_READ_ONLY;
                    assert_eq!(
                        super::resolve(a, &port, root),
                        Some(Grant {
                            dir: Dir::root(expected),
                            read_only: false,
                        }),
                    );
                    assert_eq!(
                        super::resolve(alias, &port, root),
                        Some(Grant {
                            dir: Dir::root(expected),
                            read_only: true,
                        }),
                    );
                    let registry = &(*hirsel_rt_host::host_file::files(context)).registry;
                    let grants = item_grants::resolve(
                        context,
                        registry,
                        &[(CAPABILITY, a), (CAPABILITY, alias)],
                    );
                    for (word, read_only) in [(a, false), (alias, true)] {
                        let snapshot = item_grants::sent(&grants, CAPABILITY, word).unwrap();
                        let mut cursor = crate::tape::format::Cursor::new(&snapshot);
                        assert_eq!(cursor.u8(), Ok(crate::tape::format::SERVED_DIR_CAPABILITY));
                        assert_eq!(cursor.varint(), Ok(0));
                        assert_eq!(
                            Grant::read(&mut cursor),
                            Ok(Grant {
                                dir: Dir::root(expected),
                                read_only
                            })
                        );
                        assert!(cursor.done());
                    }
                    tape.end(&Ending::returned(&[])).unwrap();
                }
            });
        }
    }
}
