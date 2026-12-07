//! A class-install module admits only through its checked recipe and entry rows,
//! and a malformed Prepare carrier is refused at install.
use super::*;
// A borrowed carrier with an incomplete revision length. Only the negative-control
// install resolves the row here. All other cases use the production Execution provider.
unsafe extern "C" fn malformed_prepare_fields(
    _ctx: *const Context,
    out: *mut hirsel_rt_kernel::provider::Buffer,
) {
    static TRUNCATED: [u8; 9] = [0; 9];
    unsafe {
        out.write(hirsel_rt_kernel::provider::Buffer {
            data: TRUNCATED.as_ptr().cast_mut(),
            len: TRUNCATED.len(),
            capacity: 0,
        });
    }
}

/// `bytes`, laid out as `module`, with the table entry of the block that holds
/// `at` rewritten for that block's bytes: the format's block digest over its
/// section, index, offset, length and bytes. The module is sealed again, so only
/// its records can refuse it.
fn resealed(module: &Module<'_>, mut bytes: Vec<u8>, at: usize) -> Vec<u8> {
    let (position, block) = module
        .blocks()
        .enumerate()
        .find(|(_, block)| {
            (block.offset as usize..block.offset as usize + block.len as usize).contains(&at)
        })
        .unwrap();
    let start = block.offset as usize;
    let digest = hirsel_core_ids::ContentHash::of_parts(
        "hirsel.mod.v2.block",
        [
            &(block.section as u32).to_le_bytes()[..],
            &block.index.to_le_bytes(),
            &block.offset.to_le_bytes(),
            &block.len.to_le_bytes(),
            &bytes[start..start + block.len as usize],
        ],
    );
    let entry = module.geometry().file().front + 32 * position;
    bytes[entry..entry + 32].copy_from_slice(&digest.0);
    bytes
}

pub(super) fn exercise(artifacts: &Path) {
    use hirsel_code::Refusal;
    use hirsel_rt_host::runner_bindings::{ClassInstall, ClassInstallInput};
    use hirsel_rt_kernel::process::Entry;
    let mut previous = None;
    for capture in [37u8, 53] {
        let name = format!("class-{capture}");
        let (bytes, recipe, release) = read_place(
            &artifacts.join(format!("{name}.mod")),
            &artifacts.join(format!("{name}-release")),
            &std::fs::read(artifacts.join(format!("{name}.json"))).unwrap(),
            &input("HIRSEL_PREPARED_INSTALL"),
        );
        let digest = hirsel_mod::digest(&bytes);
        if let Some((prior_digest, factory, install)) = previous {
            assert_ne!(digest, prior_digest);
            assert_eq!(recipe.factory.revision, factory);
            assert_ne!(recipe.install.descriptor.revision, install);
        }
        previous = Some((
            digest,
            recipe.factory.revision,
            recipe.install.descriptor.revision,
        ));
        let installer = place_installer();
        let admit = |recipe: &hirsel_mod::ServingRecipe, bytes: &[u8]| {
            installer.install_place(recipe, bytes, digest)
        };
        let prepare = release.prepare_recipe().unwrap().unwrap();
        let admit_prepare = |recipe: &hirsel_mod::PrepareRecipe, bytes: &[u8]| {
            installer.install_prepare(recipe, bytes, digest)
        };
        let prepared = admit_prepare(&prepare, &bytes).unwrap();
        assert_ne!(prepared.prepare(), prepared.bindings().activator());
        for (mutate, expected) in [
            (0, "release recipe"),
            (1, "serving factory"),
            (2, "Prepare entry"),
            (3, "Prepare entry"),
            (4, "Prepare entry"),
            (5, "Prepare descriptor"),
            (6, "Prepare descriptor"),
        ] {
            let mut wrong = prepare.clone();
            match mutate {
                0 => wrong.root.0[0] ^= 1,
                1 => wrong.factory.revision.0[0] ^= 1,
                2 => wrong.entry.member = recipe.install.member,
                3 => wrong.entry.signature.0[0] ^= 1,
                4 => wrong.entry.waits = !wrong.entry.waits,
                5 => wrong.entry.descriptor.revision.0[0] ^= 1,
                _ => wrong.entry.descriptor.identity.push(0),
            }
            assert_eq!(
                admit_prepare(&wrong, &bytes).err(),
                Some(Refusal::Mismatch(expected))
            );
        }
        let installed = admit(&recipe, &bytes).unwrap();
        assert_ne!(installed.class_install(), prepared.prepare());
        let mut wrong = recipe.clone();
        wrong.install.signature.0[0] ^= 1;
        assert_eq!(
            admit(&wrong, &bytes).err(),
            Some(Refusal::Mismatch("class Install entry"))
        );
        let mut altered = bytes.clone();
        let text = Module::parse(&bytes)
            .unwrap()
            .blocks()
            .find(|block| block.section == hirsel_mod::SectionId::Text)
            .unwrap();
        altered[text.offset as usize] ^= 1;
        assert_eq!(
            admit_prepare(&prepare, &altered).err(),
            Some(Refusal::NotAdmitted)
        );
        // A block that disagrees with its entry is refused when it is read. An
        // edit-density image just installed is the pool's base, whose entry is
        // equal, so the block is not read and the pool keeps serving the verified
        // image; a packed image is no base.
        if Module::parse(&bytes).unwrap().header.density == hirsel_mod::Density::Edit {
            let again = admit(&recipe, &altered).unwrap();
            assert!(Arc::ptr_eq(again.bindings(), installed.bindings()));
        } else {
            assert_eq!(admit(&recipe, &altered).err(), Some(Refusal::NotAdmitted));
        }
        let module = Module::parse(&bytes).unwrap();
        let entries = module.geometry().file().sections[hirsel_mod::SectionId::Entries as usize].0;
        for (old, new) in [
            (
                hirsel_mod::EntryRole::Prepare,
                hirsel_mod::EntryRole::Callable,
            ),
            (
                hirsel_mod::EntryRole::ServingFactory,
                hirsel_mod::EntryRole::Prepare,
            ),
            (
                hirsel_mod::EntryRole::ClassInstall,
                hirsel_mod::EntryRole::Callable,
            ),
            (
                hirsel_mod::EntryRole::ServingFactory,
                hirsel_mod::EntryRole::ClassInstall,
            ),
        ] {
            let at = entries + module.entries().position(|row| row.role == old).unwrap() * 80 + 76;
            let mut changed = bytes.clone();
            changed[at..at + 4].copy_from_slice(&(new as u32).to_le_bytes());
            let changed = resealed(&module, changed, at);
            assert_eq!(
                installer
                    .install_place(&recipe, &changed, hirsel_mod::digest(&changed))
                    .err(),
                Some(Refusal::Malformed(hirsel_mod::Malformed::Entries))
            );
        }
        let installed_prepare = prepared.prepare();
        let prepare_owner = Arc::clone(prepared.bindings());
        let installed_class = installed.class_install();
        drop(prepared);
        drop(installed);
        let mut config = hirsel_pack::config(
            0,
            Mask::PROVIDER,
            256 << 20,
            256 << 20,
            hirsel_compiler::DEFAULT_RETIRED_BYTES,
        );
        let prepare_row = hirsel_mod::row("hirsel_core_prepare_fields").unwrap();
        let original = config.row;
        config.row = Box::new(move |row| {
            if row == prepare_row {
                Some(malformed_prepare_fields as *const () as usize)
            } else {
                original(row)
            }
        });
        let malformed_pool = hirsel_code::ServingInstaller::new(config).unwrap();
        let malformed = malformed_pool
            .install_prepare(&prepare, &bytes, digest)
            .unwrap();
        // None and empty fate entries are two little-endian u32 zeros.
        let valid = [0; 8];
        for (entry, argc, fates, expected_exit, expected_cause) in [
            (installed_class, 0, None, capture, None),
            (
                installed_class,
                1,
                None,
                0,
                Some(b"ClassInstallCallsServingFactory".as_slice()),
            ),
            (installed_prepare, 0, Some(valid.as_slice()), capture, None),
            (
                installed_prepare,
                1,
                Some(valid.as_slice()),
                0,
                Some(b"PrepareCallsServingFactory".as_slice()),
            ),
            (installed_prepare, 2, Some(valid.as_slice()), 89, None),
            (installed_prepare, 2, None, 1, None),
            (installed_prepare, 2, Some(&[0xff][..]), 1, None),
            (malformed.prepare(), 2, None, 1, None),
        ] {
            let execution = Execution::contained();
            let startup = (entry == installed_class).then(|| {
                ClassInstall::bind(
                    &execution,
                    ClassInstallInput {
                        digest,
                        factory_revision: recipe.factory.revision,
                        target: "x86_64-unknown-linux-gnu".into(),
                        allowance: 262144,
                        store_id: (1, 2),
                        claim: vec![],
                        retention: vec![],
                        predecessor_activation: 3,
                        predecessor_binding: ContentHash([4; 32]),
                        candidate_binding: ContentHash([5; 32]),
                    },
                    128,
                )
                .unwrap()
            });
            if let Some(fates) = fates {
                let metadata = hirsel_core_ids::launch::Metadata::embedded(
                    Some(digest.0),
                    "x86_64-unknown-linux-gnu",
                    262144,
                    false,
                )
                .with_launch_identity(Some(recipe.factory.revision.0), true)
                .with_prepare([7; 16], digest.0, fates.to_vec());
                hirsel_rt_host::runner_bindings::bind_prepare_fields(&execution, &metadata)
                    .unwrap();
            }
            let mut result = MainResult::default();
            let mut refusal = Vec::new();
            let status = configured_worker(
                64 << 20,
                &[],
                |ctx| {
                    // The initializer pins the five checked startup words and the Args vector;
                    // the admitted role specifies the same Entry ABI as a program launch.
                    let entry: Entry = unsafe { std::mem::transmute(entry) };
                    let status = unsafe { entry(ctx, (*ctx).run, &mut result) };
                    if status != 0 {
                        let chain = unsafe { &(*ctx).causes };
                        if let Some(message) = chain.iter().find_map(|cause| cause.message()) {
                            refusal.extend_from_slice(unsafe {
                                std::slice::from_raw_parts(message.data, message.len as usize)
                            });
                        }
                    }
                    0
                },
                |cfg, trampoline| {
                    let grants = [0u64; 5];
                    let arg = hirsel_rt_kernel::provider::Buffer {
                        data: b"x".as_ptr().cast_mut(),
                        len: 1,
                        capacity: 0,
                    };
                    let args = [arg; 2];
                    let cfg = hirsel_rt_kernel::process::Config {
                        grants: grants.as_ptr(),
                        grants_len: grants.len(),
                        args: args.as_ptr(),
                        args_len: argc,
                        ..*cfg
                    };
                    unsafe { run_contained_worker(&execution, &cfg, trampoline) }
                },
            );
            assert_eq!(status, Ok(0));
            if let Some(expected) = expected_cause {
                assert_eq!(refusal, expected);
            } else {
                assert!(refusal.is_empty(), "{refusal:?}");
                assert_eq!((result.kind, result.exit), (2, expected_exit));
            }
            assert!(startup.is_none_or(|install| install.answer().is_none()));
        }
        drop(prepare_owner);
    }
}
