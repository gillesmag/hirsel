use super::*;
use hirsel_mod::{BindingOperation, Class, Import, ROWS, RegistrationKind};
use std::process::{Command, Stdio};
#[path = "mixed_place/density.rs"]
mod density;
#[path = "mixed_place/live_directory.rs"]
mod live_directory;
#[path = "mixed_place/placement.rs"]
mod placement;
#[path = "mixed_place/recipe_edits.rs"]
mod recipe_edits;
#[path = "mixed_place/serving.rs"]
mod serving;
#[path = "mixed_place/sibling_liveness.rs"]
mod sibling_liveness;
#[path = "mixed_place/staging.rs"]
mod staging;
use serving::{caller_entry, checked_schema, exercise_checkout};

fn input(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os(name).unwrap());
    path.canonicalize()
        .unwrap_or_else(|error| panic!("{name} {}: {error}", path.display()))
}

pub(super) fn install_toolchain(dir: &Path) -> PathBuf {
    let prefix = dir.join("toolchain");
    std::fs::create_dir(&prefix).unwrap();
    let install = Command::new("tar")
        .arg("-C")
        .arg(&prefix)
        .arg("-xf")
        .arg(input("HIRSEL_PACK_TEST_TOOLCHAIN"))
        .output()
        .unwrap();
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    prefix
}

fn fixture(dir: &Path) -> PathBuf {
    package_fixture(dir, &install_toolchain(dir))
}

fn package_fixture(dir: &Path, prefix: &Path) -> PathBuf {
    for name in ["claim_rule-1.hpkg", "store-1.hpkg", "runner-1.hpkg"] {
        std::fs::copy(
            input("HIRSEL_PLACE_TEST_PACKAGES").join(name),
            prefix.join("core-packages").join(name),
        )
        .unwrap();
    }

    let fixture = dir.join("mixed");
    std::fs::create_dir(&fixture).unwrap();
    for (name, contents) in [
        ("main.hirsel", include_str!("mixed_place/main.hirsel")),
        ("hirsel.hcfg", include_str!("mixed_place/hirsel.hcfg")),
    ] {
        std::fs::write(fixture.join(name), contents).unwrap();
    }

    let driver = dir.join("toolchain/hirsel");
    let locked = Command::new(&driver)
        .arg("lock")
        .arg(&fixture)
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .output()
        .unwrap();
    assert!(
        locked.status.success(),
        "{}",
        String::from_utf8_lossy(&locked.stderr)
    );
    fixture
}

fn compile(
    dir: &std::path::Path,
    fixture: &std::path::Path,
    backend: &str,
    selections: &[hirsel_core_driver::ExportSelection],
) -> Result<Vec<u8>, (String, String)> {
    let driver = dir.join("toolchain/hirsel");
    let request = dir.join("selection");
    let out = std::fs::File::create(&request).unwrap();
    for selection in selections {
        hirsel_compiler::write_export_selection(&out, selection).unwrap();
    }
    let path = dir.join("image.mod");
    let built = Command::new(&driver)
        .arg(hirsel_core_ids::module_build::WORKER)
        .arg(fixture)
        .args(["--backend", backend, "--emit", "module", "-o"])
        .arg(&path)
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .stdin(Stdio::from(std::fs::File::open(request).unwrap()))
        .output()
        .unwrap();
    if built.status.success() {
        Ok(std::fs::read(path).unwrap())
    } else {
        Err((
            String::from_utf8_lossy(&built.stdout).into_owned(),
            String::from_utf8_lossy(&built.stderr).into_owned(),
        ))
    }
}

fn public_place(
    dir: &Path,
    fixture: &Path,
    backend: &str,
    entry: &str,
) -> (Vec<u8>, hirsel_mod::ServingRecipe) {
    let output = dir.join("place.mod");
    let code = dir.join("release");
    let build = Command::new(dir.join("toolchain/hirsel"))
        .arg("build")
        .arg(fixture)
        .args([
            "--locked",
            "--json",
            "--backend",
            backend,
            "--emit",
            "module",
            "--entry",
        ])
        .arg(format!("local/mixed@1/main/{entry}"))
        .arg("--code-store")
        .arg(&code)
        .arg("-o")
        .arg(&output)
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{backend}: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let (bytes, recipe, _) = read_place(&output, &code, &build.stdout, &dir.join("toolchain"));
    (bytes, recipe)
}

fn read_place(
    output: &Path,
    code: &Path,
    audit: &[u8],
    prefix: &Path,
) -> (
    Vec<u8>,
    hirsel_mod::ServingRecipe,
    hirsel_core_driver::code_admission::VerifiedRelease,
) {
    use hirsel_core_driver::code_admission::{
        NativeSemantics, admit_local_installed, limits::local_admission_limits,
    };
    use hirsel_core_driver::code_store::CodeStore;
    let bytes = std::fs::read(output).unwrap();
    let roots: Vec<_> = std::fs::read_dir(code.join("recipes"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    let [root] = roots.as_slice() else {
        panic!("the public fixture publishes one Serve recipe");
    };
    let root =
        hirsel_core_driver::native::recipe_build::parse_root(root.to_str().unwrap()).unwrap();
    let installed = hirsel_core_driver::installation::Installed::at(prefix)
        .unwrap()
        .unwrap();
    let release = admit_local_installed(
        hirsel_compiler_id::IDENTITY,
        &CodeStore::new(code),
        root,
        &local_admission_limits(),
        &NativeSemantics,
        &installed,
    )
    .unwrap();
    let recipe = release.serving_recipe().unwrap().unwrap();
    let definition = |descriptor: hirsel_mod::Descriptor<'_>| {
        hirsel_compiler::ExportSelection::from_descriptor(descriptor.identity)
            .unwrap()
            .definition
            .to_string()
    };
    placement::assert_placement(
        &bytes,
        audit,
        [
            ("registration", definition(recipe.registration.descriptor())),
            (
                "prepare",
                definition(recipe.prepare.descriptor.descriptor()),
            ),
            ("serving_factory", definition(recipe.factory.descriptor())),
            (
                "class_install",
                definition(recipe.install.descriptor.descriptor()),
            ),
        ],
    );
    (bytes, recipe, release)
}

fn place_installer() -> &'static hirsel_code::ServingInstaller {
    static LOADER: OnceLock<&'static hirsel_code::ServingInstaller> = OnceLock::new();
    LOADER.get_or_init(|| installer(Mask::PROVIDER))
}

fn installer(mask: Mask) -> &'static hirsel_code::ServingInstaller {
    hirsel_pack::start_serving(hirsel_pack::config(
        0,
        mask,
        256 << 20,
        256 << 20,
        hirsel_compiler::DEFAULT_RETIRED_BYTES,
    ))
    .unwrap()
}

#[test]
fn closed_generic_registration_keys() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let fixture = fixture(dir.path());
    let generic = hirsel_core_driver::ExportSelection::plain(
        DefPath::from_full("local/mixed@1/main/generic_place").unwrap(),
    );
    for backend in ["cranelift", "llvm"] {
        let mut builds = Vec::new();
        for ty in ["()", "u64"] {
            let selected = hirsel_core_driver::ExportSelection {
                definition: generic.definition.clone(),
                arguments: vec![ty.to_owned()],
                dictionaries: vec![format!("send[{ty}]")],
            };
            let bytes = compile(
                dir.path(),
                &fixture,
                backend,
                std::slice::from_ref(&selected),
            )
            .unwrap();
            let module = Module::parse(&bytes).unwrap();
            for import in module.imports() {
                if let Import::Row(i) = import {
                    let (name, class) = ROWS[i as usize];
                    assert_ne!(
                        class,
                        Class::Launch,
                        "{backend}: {ty} activation imports {name}"
                    );
                }
            }
            let entry = module.entries().next().unwrap();
            assert_eq!(entry.role, hirsel_mod::EntryRole::Activation);
            let loader = place_installer().loader();
            loader.admit_module(&bytes).unwrap();
            let installed = loader.image(&bytes, true).unwrap();
            let ptr = installed.descriptor(&entry.identity).unwrap();
            // SAFETY: installed owns the validated descriptor for this call.
            assert!(unsafe { hirsel_rt_kernel::code::hirsel_core_code_bind(ptr) }.is_null());
            assert!(matches!(
                loader.load_entry_raw(&bytes, &entry.identity, &entry.signature, entry.waits, true),
                Err(hirsel_code::Refusal::NoEntry)
            ));
            let descriptor = module.descriptor(&entry).unwrap().unwrap();
            assert_eq!(
                hirsel_core_driver::ExportSelection::from_descriptor(descriptor.identity),
                Some(selected)
            );
            builds.push((module.header.key(), entry.identity));
        }
        assert_ne!(builds[0].0, builds[1].0);
        assert_ne!(builds[0].1, builds[1].1);
        let (reply, diagnostic) = compile(
            dir.path(),
            &fixture,
            backend,
            std::slice::from_ref(&generic),
        )
        .unwrap_err();
        assert!(reply.contains("Unsupported"), "{reply} {diagnostic}");
    }
}

#[test]
fn mixed_place_registration_uses_its_activation_budget() {
    const CHILD: &str = "HIRSEL_MIXED_PLACE_HOST_POOL";
    if std::env::var_os(CHILD).is_none() {
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "mixed_place::mixed_place_registration_uses_its_activation_budget",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{child:?}"
        );
        return;
    }
    hirsel_rt_kernel::units::HostPool::scope(2, 128 << 20, exercise_mixed_place).unwrap();
}

#[test]
fn packed_starter_switches_its_resident_generation() {
    const CHILD: &str = "HIRSEL_PACKED_STARTER_HOST_POOL";
    if std::env::var_os(CHILD).is_none() {
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "mixed_place::packed_starter_switches_its_resident_generation",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    hirsel_rt_kernel::units::HostPool::scope(2, 256 << 20, |pool| {
        staging::exercise(pool, &input("HIRSEL_MIXED_CRANELIFT_STARTER"));
    })
    .unwrap();
}

/// PACK-17 at assembly: a Place executable's entry activates its registration and
/// its factory takes that table through its handoff, so a factory whose handoff reads
/// another registration's table is refused before anything links.
#[test]
fn own_process_place_refuses_a_factory_of_another_registration() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = fixture(dir.path());
    let output = dir.path().join("mismatched");
    let built = Command::new(dir.path().join("toolchain/hirsel"))
        .arg("build")
        .arg(&fixture)
        .args(["--backend", "cranelift", "--locked", "--entry"])
        .arg("local/mixed@1/main/mismatched_main")
        .args(["--grant", "Net=Listen 127.0.0.0/8 0-65535"])
        .args(["--grant", "Clock", "--grant", "Random", "--grant", "Tasks"])
        .args(["--grant", "Process", "--grant", "Stderr"])
        .args(["--grant", "Telemetry", "-o"])
        .arg(&output)
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&built.stderr);
    assert!(
        !built.status.success()
            && stderr.contains("serving factory requires another registration type"),
        "{:?} {stderr}",
        built.status
    );
    assert!(!output.exists());
}

/// The same Place as a process of its own. A host serves it through a Front,
/// so its entry registers under the launch's allowance and enters the factory.
fn exercise_own_process(backend: &str, image: &Path) {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    let serve = |n_place: u64| {
        let scratch = tempfile::tempdir().unwrap();
        let (control, _host) = UnixStream::pair().unwrap();
        let (front, _peer) = UnixStream::pair().unwrap();
        Command::new("sh")
            .args(["-c", r#"exec "$0" "$@" 4<&0 7<&1 </dev/null >/dev/null"#])
            .arg(image)
            .args(["--hirsel-wake", "--hirsel-generation=1"])
            .arg(format!("--hirsel-n-place={n_place}"))
            .env("HIRSEL_CONTROL_FD", "4")
            .env("HIRSEL_HOST_PID", std::process::id().to_string())
            .env("HIRSEL_SCRATCH", scratch.path())
            .stdin(Stdio::from(OwnedFd::from(control)))
            .stdout(Stdio::from(OwnedFd::from(front)))
            .stderr(Stdio::piped())
            .output()
            .unwrap()
    };
    let served = serve(262144);
    assert_eq!(
        served.status.code(),
        Some(71),
        "{backend}: a hosted Place process must enter its factory: {}",
        String::from_utf8_lossy(&served.stderr)
    );
    let refused = serve(16 << 20);
    let diagnostic = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !matches!(refused.status.code(), Some(0 | 71)) && diagnostic.contains("AlreadyRegistered"),
        "{backend}: a refused registration must stop the process before its factory: \
         {:?} {diagnostic}",
        refused.status
    );
}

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

fn exercise_class_install(artifacts: &Path) {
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
        // PACK-2 text starts at the offset in section directory row zero.
        let word = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        altered[word(128)] ^= 1;
        assert_eq!(
            admit_prepare(&prepare, &altered).err(),
            Some(Refusal::NotAdmitted)
        );
        assert_eq!(admit(&recipe, &altered).err(), Some(Refusal::NotAdmitted));
        let module = Module::parse(&bytes).unwrap();
        let entries = word(128 + 8 * 5);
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
            assert_eq!(
                admit(&recipe, &changed).err(),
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

fn exercise_mixed_place(pool: &hirsel_rt_kernel::units::HostPool) {
    let _alone = alone();
    let root = hirsel_core_driver::ExportSelection::plain(
        DefPath::from_full("local/mixed@1/main/place").unwrap(),
    );
    let mut directories = Vec::new();
    let (mut tables, mut images) = (Vec::new(), Vec::new());
    for backend in ["cranelift", "llvm"] {
        let artifact = |kind| input(&format!("HIRSEL_MIXED_{}_{kind}", backend.to_uppercase()));
        exercise_own_process(backend, &artifact("EXE").join("place"));
        let place = artifact("PLACE");
        exercise_class_install(&place);
        let read = |name| std::fs::read(place.join(name)).unwrap();
        placement::assert_placement(
            &read("program.mod"),
            &read("program.json"),
            [("program", "local/mixed@1/main/program".into())],
        );
        let (bytes, recipe, release) = read_place(
            &place.join("place.mod"),
            &place.join("release"),
            &read("place.json"),
            &input("HIRSEL_PREPARED_INSTALL"),
        );
        images.push((bytes.clone(), recipe.clone()));
        let module = Module::parse(&bytes).unwrap();
        let starter = artifact("STARTER");
        let starter_bytes = std::fs::read(starter.join("place.mod")).unwrap();
        let starter_module = Module::parse(&starter_bytes).unwrap();
        for (name, candidate) in [("mixed", &module), ("generated starter", &starter_module)] {
            assert!(
                candidate.registration().unwrap().is_some(),
                "{backend} {name}"
            );
            assert!(
                candidate.serving_factory().unwrap().is_some(),
                "{backend} {name}"
            );
            let table = candidate.binding_table().unwrap().unwrap();
            assert_eq!(
                table.handoff.is_some(),
                name == "generated starter",
                "{backend} {name}: only the factory consuming installed_bindings retains its registration for handoff"
            );
        }
        for (name, candidate) in [("mixed", &module), ("generated starter", &starter_module)] {
            for import in candidate.imports() {
                if let Import::Row(i) = import {
                    let (symbol, _) = ROWS[i as usize];
                    assert!(
                        Mask::PROVIDER.admits_row(i, true),
                        "{backend} {name} linked {symbol} outside the PACK-7 serving mask"
                    );
                }
            }
        }
        let mut roots = module
            .entries()
            .map(|row| {
                let descriptor = module.descriptor(&row).unwrap().unwrap();
                let selected =
                    hirsel_compiler::ExportSelection::from_descriptor(descriptor.identity).unwrap();
                (selected.definition.0.name.clone(), row.role)
            })
            .collect::<Vec<_>>();
        roots.sort_by_key(|(name, role)| (name.clone(), *role as u32));
        assert_eq!(
            roots,
            [
                ("main".into(), hirsel_mod::EntryRole::ClassInstall),
                ("main".into(), hirsel_mod::EntryRole::Prepare),
                ("place".into(), hirsel_mod::EntryRole::Activation),
                ("serve".into(), hirsel_mod::EntryRole::ServingFactory),
            ],
            "{backend} must bind the mixed Place roots to their checked members"
        );
        let candidates = module
            .binding_candidates()
            .unwrap()
            .unwrap_or_else(|| panic!("{backend} mixed Place has no private binding directory"))
            .collect::<Vec<_>>();
        for kind in RegistrationKind::ALL {
            for &operation in kind.operations() {
                assert!(
                    candidates.iter().any(|row| row.operation == operation),
                    "{backend} missing {operation:?} for {kind:?}"
                );
            }
        }
        directories.push(
            candidates
                .iter()
                .map(|r| {
                    (
                        r.operation,
                        r.identity,
                        r.signature,
                        r.capture_type,
                        r.size,
                        r.align,
                        r.waits,
                    )
                })
                .collect::<Vec<_>>(),
        );

        use RegistrationKind::{Compute, FencedAttempt, Granted, Query, Transact};
        let loader = place_installer().loader();

        let image = hirsel_pack::packed_place::PackedImage::open(
            place_installer(),
            &recipe,
            &bytes,
            hirsel_mod::digest(&bytes),
        )
        .unwrap();
        assert_eq!(image.registration(), &root);
        let slot = hirsel_pack::packed_place::PackedSlot::new(loader);
        // Reject a different schema revision before registration, even when that
        // registration would refuse for its own reason.
        let mut stale = recipe.clone();
        stale.schema.0[0] ^= 1;
        let mismatch = hirsel_pack::packed_place::PackedImage::open(
            place_installer(),
            &stale,
            &bytes,
            hirsel_mod::digest(&bytes),
        )
        .err();
        assert_eq!(
            mismatch,
            Some(hirsel_code::Refusal::Mismatch("Store schema"))
        );
        let caller = std::fs::read(artifact("CALLERS").join("callers.mod")).unwrap();
        loader.admit_module(&caller).unwrap();
        let schema_word = caller_entry(loader, &caller, "schema_word");
        let probes = serving::Probes::load(loader, &caller);
        let (identity, revision) = checked_schema(&schema_word);
        let schema_descriptor = hirsel_mod::Descriptor {
            identity: &identity,
            revision: Some(&revision),
        };
        assert_eq!(schema_descriptor.schema_fingerprint(), Some(recipe.schema));
        serving::exercise_factory(pool, loader, &image, &release);
        {
            let evaluated = release.evaluator_place().unwrap();
            let installed = place_installer()
                .install_place(&recipe, &bytes, hirsel_mod::digest(&bytes))
                .unwrap();
            let (front, _front_peer) = std::os::unix::net::UnixStream::pair().unwrap();
            let (control, _control_peer) = std::os::unix::net::UnixStream::pair().unwrap();
            let metadata = hirsel_core_ids::launch::Metadata::source(
                "x86_64-unknown-linux-gnu",
                262144,
                false,
            );
            let mut result = [0u8; 2];
            evaluated
                .run(
                    &installed,
                    &[0, 1, 2],
                    64 << 20,
                    hirsel_core_driver::native::recipe_build::ServingInput {
                        front,
                        control,
                        scratch: 4.try_into().unwrap(),
                        metadata: &metadata,
                        argv: &[],
                    },
                    &mut result,
                )
                .unwrap();
            assert_eq!(
                result,
                [1, 71],
                "{backend}: evaluator must open and close the same Store"
            );
        }
        exercise_checkout(loader, &slot, &image, &probes);

        // The serving install does not create an ordinary Loader admission.
        let row = module
            .private_runner_import()
            .expect("checked Prepare preflight imports its fields");
        assert_eq!(
            loader.admit_module(&bytes).err(),
            Some(hirsel_code::Refusal::Import(row))
        );
        for server in module.entries().filter(|row| {
            matches!(
                row.role,
                hirsel_mod::EntryRole::ClassInstall
                    | hirsel_mod::EntryRole::Prepare
                    | hirsel_mod::EntryRole::ServingFactory
            )
        }) {
            assert_eq!(
                loader
                    .load_entry_raw(
                        &bytes,
                        &server.identity,
                        &server.signature,
                        server.waits,
                        true
                    )
                    .err(),
                Some(hirsel_code::Refusal::Import(row))
            );
        }
        drop(slot);
        drop(image);
        let installed = place_installer()
            .install(&bytes, hirsel_mod::digest(&bytes))
            .unwrap();
        assert!(installed.descriptor(&recipe.prepare.member).is_none());
        let bindings = || installed.bindings(&bytes).unwrap().unwrap();
        let text = bindings().activator();
        let mut budgets = Vec::new();
        for (n_place, order, steps) in [
            (
                262144u64,
                [Transact, FencedAttempt, Query, Granted, Compute, Query],
                719u64,
            ),
            (
                4194304,
                [Compute, Transact, FencedAttempt, Query, Granted, Query],
                917,
            ),
        ] {
            let (first, second) = (bindings(), bindings());
            let mut seen = None;
            let status = run_in_worker(64 << 20, |ctx| {
                // SAFETY: ctx is this worker's and the image is in its loader's pool.
                unsafe {
                    let held = hirsel_pack::BoundTable::activate(first, ctx, n_place).unwrap();
                    let before = held.rows(ctx).unwrap();
                    let other = hirsel_pack::BoundTable::activate(second, ctx, n_place).unwrap();
                    let again = other.rows(ctx).unwrap();
                    other.release(ctx).unwrap();
                    let after = held.rows(ctx).unwrap();
                    held.release(ctx).unwrap();
                    seen = Some((before, again, after));
                }
                0
            });
            assert_eq!(status, Ok(0), "{backend} at {n_place}");
            let (before, again, after) = seen.unwrap();
            assert_eq!(
                before, after,
                "{backend} at {n_place}: a second table moved the first"
            );
            let facts = |rows: &[hirsel_pack::BoundRow]| {
                rows.iter()
                    .map(|r| {
                        (
                            r.candidate.operation.kind(),
                            r.bytes,
                            r.steps,
                            r.key.clone(),
                            r.candidate,
                        )
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(facts(&before), facts(&again), "{backend} at {n_place}");
            assert_eq!(
                before
                    .iter()
                    .map(|r| (r.candidate.operation.kind(), r.bytes, r.steps))
                    .collect::<Vec<_>>(),
                order.map(|kind| (kind, 65536, steps)),
                "{backend} at {n_place}"
            );
            for (a, b) in before.iter().zip(&again) {
                assert_ne!(
                    a.capture, b.capture,
                    "{backend}: two tables share a capture"
                );
                assert_eq!(a.capture % a.candidate.align as usize, 0);
            }
            let keys: std::collections::BTreeSet<_> = before.iter().map(|r| &r.key).collect();
            assert_eq!(
                keys.len(),
                order.len(),
                "{backend} at {n_place}: entry keys collide"
            );
            budgets.push(
                before
                    .into_iter()
                    .map(|r| {
                        let c = r.candidate;
                        (
                            c.operation.kind(),
                            c.identity,
                            c.signature,
                            r.key,
                            r.bytes,
                            r.steps,
                        )
                    })
                    .collect::<Vec<_>>(),
            );
        }
        let duplicate = bindings();
        let mut refused = None;
        let status = run_in_worker(64 << 20, |ctx| {
            // SAFETY: the worker holds the installed activation through its return.
            refused = unsafe { hirsel_pack::BoundTable::activate(duplicate, ctx, 16 << 20) }.err();
            0
        });
        assert_eq!(status, Ok(0), "{backend}: registration stopped the worker");
        assert_eq!(
            refused,
            Some(hirsel_pack::ActivationError::Refused(
                hirsel_pack::RegisterRefusal::AlreadyRegistered
            )),
            "{backend}: a duplicate after five insertions must refuse the whole table"
        );
        tables.push(budgets);
        drop(installed);
        loader.reclaim().unwrap();
        assert!(
            loader.resolve(text).is_none(),
            "{backend}: a released table kept its image"
        );
    }
    assert_eq!(tables[0], tables[1], "backends disagree on bound rows");
    live_directory::exercise(&images);
    assert_eq!(
        directories[0], directories[1],
        "backends disagree on checked candidates"
    );
}
