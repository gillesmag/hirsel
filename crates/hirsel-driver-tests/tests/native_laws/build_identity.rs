// G1 and B1-B2. Use the native launcher to observe the grant and site data.
mod build_identity {
    use super::*;
    use crate::code_store::CodeStore;
    use crate::native::recipe_build::Publication;

    fn checked(source: &str, dir: &Path) -> Arc<CheckProduct> {
        let mut request = source_request(source, dir);
        let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
        request.inputs.packages[1] =
            PackageManifest::directory(&libraries.join("core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        product
    }

    pub(super) fn publish(
        source: &str,
        dir: &Path,
        options: &NativeOptions,
        code: &CodeStore,
    ) -> Publication {
        let product = checked(source, dir);
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let reached = product.reachable(&entry, options.instance_limit).unwrap();
        product
            .publish_release(&entry, &reached, options, code, 16 * 1024 * 1024)
            .unwrap()
    }

    #[test]
    fn grant_binding_order() {
        let dir = tempfile::tempdir().unwrap();
        let code = CodeStore::new(dir.path().join("code"));
        let mut options = native_options(Backend::Cranelift, dir.path());
        // An Args parameter between the two directories takes no directory
        // ordinal, and it receives exactly the user's arguments, zero or two.
        let source = "pub fn main(first: Dir, argv: Args, second: Dir) -> Result[(), Exit] waits {\n\
            let one = result.unwrap(host.open(first, \"first\", CreateNew));\n\
            result.unwrap(host.close(take one));\n\
            let two = result.unwrap(host.open(second, \"second\", CreateNew));\n\
            result.unwrap(host.close(take two));\n\
            if args.len(argv) == 0u64 { Error(Exit(status: 20u8)) }\n\
            else if args.len(argv) == 2u64 { Error(Exit(status: 22u8)) }\n\
            else { Error(Exit(status: 1u8)) }\n}\n";
        for path in ["x", "y"] {
            std::fs::create_dir(dir.path().join(path)).unwrap();
        }
        let mut recipes = Vec::new();
        for paths in [["x", "y"], ["y", "x"]] {
            options.directories = paths.map(str::to_owned).to_vec();
            let release = publish(source, dir.path(), &options, &code);
            recipes.push(release.root());
            let built = release.assemble(&options, Default::default()).unwrap();
            for (argv, status) in [(&[][..], 20), (&["a", "b"][..], 22)] {
                let run = Command::new(&built.executable)
                    .args(argv)
                    .current_dir(dir.path())
                    .output()
                    .unwrap();
                assert_eq!(run.status.code(), Some(status), "{argv:?}: {run:?}");
                assert!(
                    dir.path().join(paths[0]).join("first").is_file(),
                    "first parameter received {}",
                    paths[0]
                );
                assert!(
                    dir.path().join(paths[1]).join("second").is_file(),
                    "second parameter received {}",
                    paths[1]
                );
                std::fs::remove_file(dir.path().join(paths[0]).join("first")).unwrap();
                std::fs::remove_file(dir.path().join(paths[1]).join("second")).unwrap();
            }
        }
        assert_ne!(
            recipes[0], recipes[1],
            "swapping the grant bindings must change R"
        );
    }

    #[test]
    fn assemble_is_build() {
        for (backend, optimize) in [(Backend::Cranelift, false), (Backend::Llvm, true)] {
            assert_agreement(backend, optimize);
        }
    }

    fn assert_agreement(backend: Backend, optimize: bool) {
        let dir = tempfile::tempdir().unwrap();
        let code = CodeStore::new(dir.path().join("code"));
        let mut options = native_options(backend, dir.path());
        options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
        let source = "pub fn main() -> Result[(), Exit] { Error(Exit(status: 7u8)) }\n";
        let release = publish(source, dir.path(), &options, &code);
        let root = release.root();
        let built = release.assemble(&options, Default::default()).unwrap();
        let bytes = std::fs::read(built.executable).unwrap();
        std::fs::remove_file(dir.path().join("main.hirsel")).unwrap();
        options.cas = dir.path().join("cold-cas");
        let reopened = Publication::open(
            hirsel_compiler_id::IDENTITY,
            &code,
            root,
            &crate::code_admission::limits::local_admission_limits(),
        )
        .unwrap();
        let replayed = reopened.assemble(&options, Default::default()).unwrap();
        assert_eq!(
            bytes,
            std::fs::read(replayed.executable).unwrap(),
            "source and published assembly disagree"
        );
    }

    /// A test's Dir slot and its Exec policy directory are the launch's:
    /// identical packages in two places export the same named test binaries,
    /// and each run still uses its own directory.
    #[test]
    fn test_binaries_take_no_place() {
        use hirsel_pkg::package_content::archive_digest;
        let search = std::env::var_os("PATH").unwrap_or_default();
        let image = hirsel_host_tools::find_program(Path::new("true"), &search).unwrap();
        let profile = format!(
            "exec_v1.Policy(profiles: [(\"true\", Profile(image: {:?}, sha256: \"{}\", argv0: \"true\", args: [[]], env: [], dirs: [(\"work\", \"/\")]))])",
            image.to_str().unwrap(),
            hirsel_core_ids::hex::encode(&archive_digest(&std::fs::read(&image).unwrap())),
        );
        let source = "@test\nfn writes_its_directory(d: Dir) -> Result[(), ()] waits {\n\
            let file = result.unwrap(host.open(d, \"probe\", CreateNew))\n\
            result.unwrap(host.close(take file))\n\
            Ok(())\n}\n\
            @test\nfn reads_its_policy(e: Exec) -> Result[(), ()] { Ok(()) }\n";
        let tests = ["writes_its_directory", "reads_its_policy"];
        let places = [PackageLaw::new(), PackageLaw::new()];
        let mut runs = Vec::new();
        for law in &places {
            law.app("app", "");
            law.write("app/main.hirsel", source);
            law.write("profiles.hcfg", &profile);
            std::fs::create_dir(law.path("data")).unwrap();
            let out = law.path("out");
            let (status, stdout, stderr) = law.run(&[
                "test",
                "app",
                "--json",
                "--set",
                "tests.root_limit=67108864",
                "--grant",
                "Exec=profiles.hcfg true",
                "--dir",
                "data",
                "-o",
                out.to_str().unwrap(),
            ]);
            assert_eq!(status, Some(0), "{stdout}\n{stderr}");
            assert!(
                law.path("data/probe").is_file(),
                "the Dir slot is this place's"
            );
            let slots = crate::testing::detached::slot_root(&law.path("cache/hirsel/cas"));
            assert!(
                !slots.exists(),
                "test executables are not retained in link slots"
            );
            let run = tests.map(|test| {
                let test = DefPath::from_full(&format!("local/app@1/main/{test}")).unwrap();
                let name = ContentHash::of_bytes(test.to_string().as_bytes()).to_string();
                let bytes = std::fs::read(out.join(name)).unwrap();
                object::File::parse(bytes.as_slice()).expect("exported test executable");
                bytes
            });
            runs.push(run);
        }
        for (test, (a, b)) in tests.iter().zip(runs[0].iter().zip(&runs[1])) {
            assert!(a == b, "{test}: the binaries differ between places");
        }
    }

    #[test]
    #[ignore = "explicit native integration target"]
    fn release_std_bytes_are_independent_of_jobs_and_metrics() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let probe = Command::new(
            root.join(std::env::var_os("HIRSEL_TEST_TAIL_CONTEXT").expect("tail-context artifact")),
        )
        .arg("--deferred-use-order")
        .env(
            "LD_LIBRARY_PATH",
            hirsel_llvm_lazy::llvm_library().unwrap().parent().unwrap(),
        )
        .output()
        .unwrap();
        assert!(probe.status.success(), "{probe:?}");

        let dir = tempfile::tempdir().unwrap();
        let compiler =
            root.join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").expect("driver artifact"));
        let archive =
            root.join(std::env::var_os("HIRSEL_TEST_STD_RELEASE").expect("std-release artifact"));
        let metrics = dir.path().join("metrics.json");
        let release_std = |store: &Path| {
            let mut prebuilt = std::fs::read_dir(store)
                .unwrap()
                .map(|entry| entry.unwrap().path().join(std_release::PREBUILT))
                .filter(|path| path.is_dir());
            let release = prebuilt
                .next()
                .expect("the request published a release std");
            assert!(
                prebuilt.next().is_none(),
                "the request published one release std"
            );
            release
        };
        let build = |label, measure| {
            let store = dir.path().join(label);
            let mut command = Command::new(&compiler);
            command
                .args(["std-product", "--target", TARGET, "--store"])
                .arg(&store)
                .env("HIRSEL_JOBS", "1")
                .env("HIRSEL_MEMORY_LIMIT", "2G");
            if measure {
                command.arg("--metrics").arg(&metrics);
            }
            let output = command.output().unwrap();
            assert!(output.status.success(), "{label}: {output:?}");
            release_std(&store)
        };
        let plain = build("plain", false);
        let measured = build("meter", true);
        assert!(metrics.is_file(), "the measured request wrote its report");

        // The archive was generated by the production action with its own CPU
        // reservation. The oracle can rebuild serially on a one-CPU executor.
        let parallel = dir.path().join("parallel");
        std::fs::create_dir(&parallel).unwrap();
        let unpack = Command::new("tar")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(&parallel)
            .output()
            .unwrap();
        assert!(unpack.status.success(), "{unpack:?}");

        // Pack names contain a write timestamp and nonce. The packs themselves
        // contain the keyed records, bitcode and objects in canonical order.
        let packs = |root: &Path| {
            let mut bytes = walkdir(&root.join("packs"))
                .into_iter()
                .map(|path| std::fs::read(path).unwrap())
                .collect::<Vec<_>>();
            bytes.sort_unstable();
            bytes
        };
        let serial = packs(&plain);
        assert!(serial.iter().any(|pack| !pack.is_empty()));
        for (arm, release) in [("metrics", measured), ("parallel", release_std(&parallel))] {
            assert!(
                packs(&release) == serial,
                "{arm} release std pack bytes differ"
            );
        }
    }

    fn walkdir(root: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut pending = vec![root.to_owned()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        files
    }

    #[test]
    fn site_only_change() {
        let dir = tempfile::tempdir().unwrap();
        let code = CodeStore::new(dir.path().join("code"));
        let options = native_options(Backend::Cranelift, dir.path());
        let original = "fn overflow(x: u64) -> u64 {\n    x + 1\n}\n\
            pub fn main() -> Result[(), Exit] {\n\
            if overflow(18446744073709551615u64) == 0 { Ok(()) } else { Error(Exit(status: 7)) }\n}\n";
        let edited = format!("// Move the site without changing the code.\n{original}");
        let mut rows = Vec::new();
        for (source, line) in [(original, 2), (edited.as_str(), 3)] {
            let release = publish(source, dir.path(), &options, &code);
            rows.push((release.root(), release.recipe().serve().unwrap().address));
            let artifact = Publication::open(
                hirsel_compiler_id::IDENTITY,
                &code,
                release.root(),
                &crate::code_admission::limits::local_admission_limits(),
            )
            .unwrap()
            .assemble(&options, Default::default())
            .unwrap();
            let run = Command::new(&artifact.executable).output().unwrap();
            assert_eq!(run.status.code(), Some(101), "{run:?}");
            assert_eq!(
                run.stderr,
                format!("Overflow at app@1/main.hirsel:{line}:5\n").as_bytes(),
                "assembled failure reports the annex site"
            );
        }
        assert_eq!(
            rows[0].1, rows[1].1,
            "a moved comment keeps the entry address"
        );
        assert_ne!(rows[0].0, rows[1].0, "a moved site changes R");
    }
}

mod assembly_environment {
    use super::*;
    use crate::{code_store::CodeStore, native::recipe_build::Publication};

    #[test]
    fn release_image_hit_skips_callable_preparation() {
        let dir = tempfile::tempdir().unwrap();
        let code = CodeStore::new(dir.path().join("code"));
        let mut options = native_options(Backend::Llvm, dir.path());
        options.codegen = hirsel_core_ids::CodegenProfile::Speed;
        let assemble = |status, options: &NativeOptions, standalone| {
            let source = format!(
                "fn apply[T: plain](x: T, f: fn(T) -> T) -> T {{ f(x) }}\n\
                fn id(x: u8) -> u8 {{ x }}\npub fn main() -> Result[(), Exit] {{ Error(Exit(status: apply({status}u8, id))) }}"
            );
            let release = build_identity::publish(&source, dir.path(), options, &code);
            let release = Publication::open(
                hirsel_compiler_id::IDENTITY,
                &code,
                release.root(),
                &crate::code_admission::limits::local_admission_limits(),
            )
            .unwrap();
            crate::callable_variants::PREPARE_CALLS.set(0);
            let product = if standalone {
                release.assemble(options, Default::default())
            } else {
                release.assemble_image(options, Default::default(), None)
            }
            .unwrap();
            let calls = crate::callable_variants::PREPARE_CALLS.get();
            assert_eq!(
                Command::new(&product.executable).status().unwrap().code(),
                Some(status)
            );
            (product, calls)
        };
        let (prepared, cold_work) = assemble(7, &options, true);
        assert!(prepared.linked && cold_work > 0 && prepared.private_variants > 0);
        let (shared, host_work) = assemble(7, &options, false);
        assert_eq!(shared.identity, prepared.identity);
        assert_eq!((host_work, shared.compiled, shared.linked), (0, 0, false));
        assert_eq!(shared.private_variants, prepared.private_variants);

        let mut relink = options.clone();
        relink.stack_reserve += 1024 * 1024;
        let (first, host_work) = assemble(7, &relink, false);
        assert_ne!(first.identity, prepared.identity);
        assert!(first.linked);
        assert_eq!((host_work, first.compiled), (0, 0));
        assert_eq!(first.private_variants, prepared.private_variants);

        // With only the exact image available, a late parts probe must miss.
        let store = Store::cas(&options.cas).unwrap();
        let mut removed = 0;
        for key in store.record_keys().unwrap() {
            if store
                .get(key)
                .unwrap()
                .is_some_and(|p| release::is_unit_record(&p))
            {
                store.forget(crate::store::kind::RECORD, key);
                removed += 1;
            }
        }
        assert!(removed > 0);
        let (repeat, warm_work) = assemble(7, &relink, false);
        assert_eq!(repeat.private_variants, prepared.private_variants);
        assert_eq!(repeat.identity, first.identity);
        assert_eq!((warm_work, repeat.compiled, repeat.linked), (0, 0, false));
        let (edited, edit_work) = assemble(8, &relink, false);
        assert_ne!(edited.identity, first.identity);
        assert!(edited.linked && edit_work > 0);
    }

    #[test]
    fn runtime_archive_change() {
        let dir = tempfile::tempdir().unwrap();
        let code = CodeStore::new(dir.path().join("code"));
        let mut options = native_options(Backend::Cranelift, dir.path());
        let mut archive = std::fs::read(&options.runtime).unwrap();
        options.runtime = dir.path().join("runtime.a");
        std::fs::write(&options.runtime, &archive).unwrap();
        let source = "pub fn main() -> Result[(), Exit] { Ok(()) }\n";
        let root = build_identity::publish(source, dir.path(), &options, &code).root();
        let assemble = |options: &NativeOptions| {
            let built = Publication::open(
                hirsel_compiler_id::IDENTITY,
                &code,
                root,
                &crate::code_admission::limits::local_admission_limits(),
            )
            .unwrap()
            .assemble(options, Default::default())
            .unwrap();
            (
                std::fs::read(built.executable).unwrap(),
                built.assembly.unwrap(),
            )
        };
        let original = assemble(&options);
        // Edit a linked startup diagnostic in place. Its bytes reach the image
        // on both object formats, and the archive member offsets remain valid.
        let diagnostic = b"not started: ";
        assert!(
            original
                .0
                .windows(diagnostic.len())
                .any(|word| word == diagnostic)
        );
        let mut remaining = archive.as_mut_slice();
        while let Some(at) = remaining
            .windows(diagnostic.len())
            .position(|word| word == diagnostic)
        {
            remaining[at] = b'N';
            remaining = &mut remaining[at + diagnostic.len()..];
        }
        std::fs::write(&options.runtime, archive).unwrap();
        let warm = assemble(&options);
        options.cas = dir.path().join("cold");
        let cold = assemble(&options);
        assert_eq!(
            warm.0, cold.0,
            "warm runtime assembly must match the cold executable"
        );
        assert!(
            original.0 != cold.0,
            "the runtime edit reaches the executable"
        );
        assert_eq!(original.1.recipe, cold.1.recipe);
        assert_ne!(
            original.1.toolchain, cold.1.toolchain,
            "runtime bytes change the fingerprint"
        );
        assert_eq!(warm.1.toolchain, cold.1.toolchain);
    }
    #[test]
    fn builtin_version_change() {
        let dir = tempfile::tempdir().unwrap();
        let code = CodeStore::new(dir.path().join("code"));
        let mut options = native_options(Backend::Cranelift, dir.path());
        let source = "pub fn main() -> Result[(), Exit] {
            let value = float.widen(7.0f32);
            if float.eq(value, 7.0f64) { Error(Exit(status: 7)) } else { Error(Exit(status: 8)) }
}
";
        let assemble = |options: &NativeOptions, bump: bool| {
            let mut release = build_identity::publish(source, dir.path(), options, &code);
            if bump {
                bump_inline_builtin(&mut release, &code);
            }
            let product = release.assemble(options, Default::default()).unwrap();
            let exit = Command::new(&product.executable).status().unwrap().code();
            (
                std::fs::read(product.executable).unwrap(),
                exit,
                product.assembly.unwrap(),
            )
        };
        let original = assemble(&options, false);
        let warm = assemble(&options, true);
        options.cas = dir.path().join("cold");
        let cold = assemble(&options, true);
        assert_eq!(original.1, Some(7));
        assert_eq!(cold.1, Some(8));
        assert_eq!(
            warm.0, cold.0,
            "warm builtin assembly must match the cold executable"
        );
        assert_ne!(
            original.0, cold.0,
            "the changed inline builtin reaches the executable"
        );
        assert_ne!(original.2.recipe, cold.2.recipe, "builtin numbers enter R");
    }
}

#[test]
fn development_link_recapture_preserves_the_observed_recipe() {
    for after_check in [false, true] {
        for changed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut options = native_options(Backend::Cranelift, dir.path());
            options.standalone = after_check;
            let bin = dir.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            let linker = hirsel_native_link::link_closure::editor_name(
                crate::host::HOST_TARGET.object_format(),
            );
            let first = bin.join("first").join(linker);
            let second = bin.join("second").join(linker);
            for path in [&first, &second] {
                std::fs::create_dir(path.parent().unwrap()).unwrap();
            }
            let clang = options.link.driver();
            let lld = clang.with_file_name(linker);
            let quote =
                |path: &Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
            let editor = format!("#!/bin/sh\nexec {} \"$@\"\n", quote(&lld));
            crate::executable::write(&first, editor.as_bytes(), 0o755).unwrap();
            let replacement = if changed {
                format!("{editor}# different editor bytes\n")
            } else {
                editor.clone()
            };
            crate::executable::write(&second, replacement.as_bytes(), 0o755).unwrap();
            let cc = bin.join("clang");
            let script = format!(
                "#!/bin/sh\neditor={}\nif [ ! -f \"$editor\" ]; then editor={}; fi\n\
                 if [ \"$1\" = -print-prog-name={linker} ]; then printf '%s\\n' \"$editor\"; exit; fi\n\
                 exec {} --ld-path=\"$editor\" \"$@\"\n",
                quote(&first),
                quote(&second),
                quote(clang)
            );
            crate::executable::write(&cc, script.as_bytes(), 0o755).unwrap();
            options.link = Link::Driver(cc);
            let observed =
                crate::tool_inputs::toolchain(&options.link, &options.target, &options.runtime)
                    .unwrap();
            assert_eq!(observed.1.linker.path, first.canonicalize().unwrap());
            set_observed(&mut options, observed);
            let entry = DefPath::from_full("app@1/main/main").unwrap();
            let request = source_request(
                "pub fn main() -> Result[(), Exit] { Error(Exit(status: 7)) }",
                dir.path(),
            );
            let product = Driver::new(hirsel_compiler_id::IDENTITY)
                .check(request, &mut Meter::new(false))
                .unwrap();
            if after_check {
                let first = first.clone();
                AFTER_CHECK.with(|hook| {
                    *hook.borrow_mut() =
                        Some(Box::new(move |_| std::fs::remove_file(&first).unwrap()));
                });
            } else {
                std::fs::remove_file(&first).unwrap();
            }
            let result = product.build(&entry, &options);
            AFTER_CHECK.with(|hook| hook.borrow_mut().take());
            assert!(!first.exists(), "the observed linker was never removed");
            if changed {
                match result {
                    Err(NativeStop::Link(reason)) => {
                        assert_eq!(reason, "link inputs changed during native build")
                    }
                    Err(other) => panic!("unexpected link refusal: {other}"),
                    Ok(_) => panic!("changed recipe linked under the original key"),
                }
                assert!(!options.output.exists());
                crate::executable::write(&first, editor.as_bytes(), 0o755).unwrap();
                let original = product.build(&entry, &options).unwrap();
                assert!(
                    original.linked,
                    "the refused attempt must leave the original key empty"
                );
                run_clean(&original.executable, 7);
            } else {
                let recovered = result.unwrap();
                assert!(recovered.linked);
                run_clean(&recovered.executable, 7);
                assert!(!product.build(&entry, &options).unwrap().linked);
            }
        }
    }
}

#[test]
fn build_workers_is_absent_from_identity_and_refuses_invalid_or_embedded() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
fn echo(take n: u64) -> u64 { n + 1 }
pub fn main(tasks: Tasks) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 4096, 6u64, echo))
    if result.unwrap(task.join(take h)) == 7 { Ok(()) } else { Error(Exit(status: 3)) }
}
"#;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut base = native_options(Backend::Cranelift, dir.path());
    base.grant_mask = 1 << grant_kind("Tasks").unwrap();

    let mut opts_none = base.clone();
    opts_none.output = dir.path().join("prog-none");
    let built_none = product.build(&entry, &opts_none).unwrap();

    let mut opts1 = base.clone();
    opts1.workers = Some(1);
    opts1.output = dir.path().join("prog-1");
    let built1 = product.build(&entry, &opts1).unwrap();

    let mut opts8 = base.clone();
    opts8.workers = Some(8);
    opts8.output = dir.path().join("prog-8");
    let built8 = product.build(&entry, &opts8).unwrap();

    assert_eq!(built_none.identity, built1.identity);
    assert_eq!(built1.identity, built8.identity);
    assert_eq!(built1.compiled, 0);
    assert_eq!(built8.compiled, 0);

    for (prog, expected) in [(&built1.executable, 1usize), (&built8.executable, 8usize)] {
        let out = Command::new(prog)
            .env("HIRSEL_XSTATS", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert!(
            stderr
                .lines()
                .any(|line| line.starts_with(&format!("untied-stats workers={expected} "))),
            "expected workers={expected} in:\n{stderr}"
        );
    }

    for invalid in [0u32, 1025u32] {
        let mut opts = base.clone();
        opts.workers = Some(invalid);
        opts.output = dir.path().join(format!("prog-bad-{invalid}"));
        assert!(product.build(&entry, &opts).is_err(), "accepted {invalid}");
    }

    let mut embedded = base.clone();
    embedded.output_kind = OutputKind::StaticLibrary;
    embedded.workers = Some(2);
    embedded.output = dir.path().join("libprog.a");
    assert!(product.build(&entry, &embedded).is_err());
}
