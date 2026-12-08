#[test]
fn direct_foreign_build_writes_the_executed_programs_debug_bundle() {
    use hirsel_core_ir::debug_bundle::DebugBundle;

    let law = PackageLaw::new();
    let fixture = law.libraries.join("programs/ffi_laws");
    for file in [
        "hirsel.hcfg",
        "laws.hirsel",
        "native.hirsel",
        "main.hirsel",
        "tests.hirsel",
        "libffi_laws.a",
        "libffi_laws-aarch64-apple-darwin.a",
    ] {
        law.write(
            &format!("ffi_laws/{file}"),
            std::fs::read(fixture.join(file)).unwrap(),
        );
    }
    let build = PackageLaw::pass(law.run(&[
        "build",
        "ffi_laws",
        "--grant",
        "Foreign=hirsel.ai/ffi_laws@1/laws/Laws",
        "--json",
        "-o",
        "program",
    ]));
    let report: serde_json::Value = serde_json::from_str(&build).unwrap();
    let bytes = std::fs::read(law.path("program.hirsel-debug")).unwrap();
    let bundle = DebugBundle::decode(&bytes, hirsel_compiler_id::IDENTITY.0).unwrap();
    assert_eq!(
        report["result"]["native"]["revision"],
        serde_json::to_value(bundle.revision).unwrap()
    );
    let run = Command::new(law.path("program")).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stderr, b"freed 3\nfreed 2\nfreed 1\n");

    let (exit, out, err) = law.run(&[
        "test",
        "ffi_laws",
        "--backend",
        "eval",
        "--exact",
        "hirsel.ai/ffi_laws@1/tests/fl6_reaches_without_calling",
    ]);
    assert_eq!(exit, Some(1), "{out}{err}");
    assert!(
        format!("{out}{err}").contains("foreign code requires a native build"),
        "{out}{err}"
    );
}

#[test]
fn source_executable_can_skip_its_debug_bundle() {
    use hirsel_core_ir::debug_bundle::DebugBundle;

    let law = PackageLaw::new();
    law.write(
        "source/main.hirsel",
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    );
    let build = ["build", "source", "--json", "-o", "program"];
    let result = PackageLaw::pass(law.run(&build));
    let report: serde_json::Value = serde_json::from_str(&result).unwrap();
    let revision = &report["result"]["native"]["revision"];
    let executable = std::fs::read(law.path("program")).unwrap();
    let sibling = law.path("program.hirsel-debug");
    let bytes = std::fs::read(&sibling).unwrap();
    let bundle = DebugBundle::decode(&bytes, hirsel_compiler_id::IDENTITY.0).unwrap();
    assert_eq!(revision, &serde_json::to_value(bundle.revision).unwrap());

    std::fs::remove_file(&sibling).unwrap();
    law.write("program.hirsel-debug/keep", b"existing output");
    let (exit, out, err) = law.run(&build);
    assert_eq!(exit, Some(2), "{out}{err}");
    assert!(
        format!("{out}{err}").contains("Is a directory"),
        "{out}{err}"
    );

    let mut executable_only = build.to_vec();
    executable_only.push("--no-debug-bundle");
    let rebuilt = PackageLaw::pass(law.run(&executable_only));
    let rebuilt: serde_json::Value = serde_json::from_str(&rebuilt).unwrap();
    assert_eq!(rebuilt["result"]["native"]["revision"], *revision);
    assert_eq!(std::fs::read(law.path("program")).unwrap(), executable);
    assert_eq!(
        std::fs::read(sibling.join("keep")).unwrap(),
        b"existing output"
    );

    let explicit = PackageLaw::pass(law.run(&[
        "debug",
        "bundle",
        "source",
        "--out",
        "explicit.hirsel-debug",
        "--libraries",
        law.libraries.to_str().unwrap(),
    ]));
    let bytes = std::fs::read(law.path("explicit.hirsel-debug")).unwrap();
    let explicit_bundle = DebugBundle::decode(&bytes, hirsel_compiler_id::IDENTITY.0).unwrap();
    assert_eq!(explicit_bundle.revision, bundle.revision, "{explicit}");
}

#[test]
#[ignore = "explicit native integration target"]
fn warm_standalone_links_match_the_link_editor_without_launching_it() {
    use hirsel_core_layout::Target;

    match crate::host::HOST_TARGET {
        Target::X86_64Linux => {}
        Target::Aarch64Linux
        | Target::Aarch64Darwin
        | Target::Aarch64Ios
        | Target::Aarch64IosSim => {
            return;
        }
    }
    let mut launches = Vec::new();
    for foreign in [false, true] {
        let law = PackageLaw::new();
        let (package, main, grants, stderr) = if foreign {
            let fixture = law.libraries.join("programs/ffi_laws");
            for file in [
                "hirsel.hcfg",
                "laws.hirsel",
                "native.hirsel",
                "tests.hirsel",
                "libffi_laws.a",
                "libffi_laws-aarch64-apple-darwin.a",
            ] {
                law.write(
                    &format!("ffi_laws/{file}"),
                    std::fs::read(fixture.join(file)).unwrap(),
                );
            }
            (
                "ffi_laws",
                std::fs::read_to_string(fixture.join("main.hirsel")).unwrap(),
                ["--grant", "Foreign=hirsel.ai/ffi_laws@1/laws/Laws"].as_slice(),
                b"touched\nfreed 3\nfreed 2\nfreed 1\n".as_slice(),
            )
        } else {
            law.app(
                "app",
                "dependencies: [], program: Some(Program(grants: Some([Stdout]))),",
            );
            (
                "app",
                "pub fn main(out: Stdout) -> Result[(), Exit] waits { Ok(()) }\n".into(),
                [].as_slice(),
                b"".as_slice(),
            )
        };
        let source = format!("{package}/main.hirsel");
        let build = |engine, output| {
            let mut args = vec!["build", package, "--backend", engine, "-o", output];
            args.extend_from_slice(grants);
            args.extend(["--metrics", "metrics.json", "--store", "build-store"]);
            PackageLaw::pass(law.run(&args));
            let metrics: serde_json::Value =
                serde_json::from_slice(&std::fs::read(law.path("metrics.json")).unwrap()).unwrap();
            metrics["counters"]["linker_launches"].as_u64().unwrap()
        };
        law.write(&source, &main);
        build("cranelift", "warmup");
        // Reach a new native symbol, then edit the code using that host.
        let action = if foreign {
            "let _ = native.touch(f)"
        } else {
            r#"result.unwrap(stdout.write(out, "changed\n"))"#
        };
        let edited = main.replacen('{', &format!("{{\n    {action}\n"), 1);
        law.write(&source, &edited);
        build("cranelift", "warmup");
        law.write(
            &source,
            edited.replace("Ok(())", "Error(Exit(status: 7u8))"),
        );
        launches.push((package, build("cranelift", "program")));
        assert!(build("llvm", "reference") > 0);

        let delivered = tempfile::tempdir().unwrap();
        for program in ["program", "reference"] {
            std::fs::rename(law.path(program), delivered.path().join(program)).unwrap();
        }
        drop(law);
        let run = |program| {
            let path = delivered.path().join(program);
            let image = std::fs::read(&path).unwrap();
            assert!(image.starts_with(b"\x7fELF"), "{package}: {program}");
            Command::new(path).output().unwrap()
        };
        let bytes = std::fs::read(delivered.path().join("program")).unwrap();
        let image = object::read::elf::ElfFile64::<object::LittleEndian>::parse(&*bytes).unwrap();
        use object::{Object as _, ObjectSection as _};
        let relro = image
            .elf_program_headers()
            .iter()
            .find(|p| p.p_type.get(object::LittleEndian) == object::elf::PT_GNU_RELRO)
            .unwrap();
        let start = relro.p_vaddr.get(object::LittleEndian);
        let end = start + relro.p_memsz.get(object::LittleEndian);
        for name in [
            ".hirsel_launch",
            hirsel_core_layout::source_positions::ELF_SECTION,
        ] {
            let section = image.section_by_name(name).unwrap();
            assert!(
                section.address() >= start && section.address() + section.size() <= end,
                "{package}: {name} lost its read-only protection"
            );
        }
        let reference = std::fs::read(delivered.path().join("reference")).unwrap();
        assert_eq!(
            startup_callbacks(&bytes),
            startup_callbacks(&reference),
            "{package}"
        );
        let (actual, expected) = (run("program"), run("reference"));
        assert_eq!(expected.status.code(), Some(7), "{package}: {expected:?}");
        assert_eq!(
            expected.stdout,
            if foreign {
                b"".as_slice()
            } else {
                b"changed\n"
            },
            "{package}"
        );
        assert_eq!(expected.stderr, stderr, "{package}");
        assert_eq!(actual.status, expected.status, "{package}: {actual:?}");
        assert_eq!(actual.stdout, expected.stdout, "{package}");
        assert_eq!(actual.stderr, expected.stderr, "{package}");
    }
    assert_eq!(launches, [("app", 0), ("ffi_laws", 0)]);
}

// These PIEs resolve the init and fini arrays through RELATIVE relocations.
// Compare the ordered functions by name, independently of their link addresses.
fn startup_callbacks(bytes: &[u8]) -> [Vec<String>; 2] {
    use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
    use std::collections::HashMap;

    let image = object::File::parse(bytes).unwrap();
    let targets: HashMap<_, _> = image
        .dynamic_relocations()
        .unwrap()
        .map(|(slot, r)| (slot, r.addend() as u64))
        .collect();
    let symbols: HashMap<_, _> = image
        .symbols()
        .filter(|s| s.kind() == object::SymbolKind::Text && s.is_definition())
        .map(|s| (s.address(), s.name().unwrap()))
        .collect();
    [".init_array", ".fini_array"].map(|name| {
        let Some(section) = image.section_by_name(name) else {
            return Vec::new();
        };
        (section.address()..section.address() + section.size())
            .step_by(8)
            .map(|slot| symbols[&targets[&slot]].to_owned())
            .collect()
    })
}

#[test]
fn foreign_recipe_build_uses_only_selected_sealed_archive() {
    use crate::code_store::{CodeStore, ObjectKind};
    use hirsel_core_ir::{decode::DecodeBudget, release_recipe::Recipe};

    for engine in ["cranelift", "llvm"] {
        let law = PackageLaw::new();
        for file in [
            "laws.hirsel",
            "native.hirsel",
            "main.hirsel",
            "libffi_laws.a",
            "libffi_laws-aarch64-apple-darwin.a",
        ] {
            let contents =
                std::fs::read(law.libraries.join("programs/ffi_laws").join(file)).unwrap();
            law.write(&format!("ffi_laws/{file}"), contents);
        }
        let store = CodeStore::new(law.path("code-store"));
        let x86 = std::fs::read(law.path("ffi_laws/libffi_laws.a")).unwrap();
        let x86_pin = ObjectKind::ForeignArchive.hash(&x86).to_string();
        let darwin =
            std::fs::read(law.path("ffi_laws/libffi_laws-aarch64-apple-darwin.a")).unwrap();
        let darwin_pin = ObjectKind::ForeignArchive.hash(&darwin);
        let manifest = |arm: Option<&[u8]>| {
            let archives = if let Some(arm) = arm {
                let arm_pin = ObjectKind::ForeignArchive.hash(arm).to_string();
                law.write("ffi_laws/arm.a", arm);
                format!(
                    r#"[
            ArchiveFile(target: "x86_64-unknown-linux-gnu", file: "libffi_laws.a", sha256: "{x86_pin}"),
            ArchiveFile(target: "aarch64-unknown-linux-gnu", file: "arm.a", sha256: "{arm_pin}"),
            ArchiveFile(
                target: "aarch64-apple-darwin",
                file: "libffi_laws-aarch64-apple-darwin.a",
                sha256: "{darwin_pin}",
            ),
        ]"#
                )
            } else {
                "[]".to_owned()
            };
            law.manifest("ffi_laws", "hirsel.ai/ffi_laws", "1.0.0", &format!(r#"sources: [("laws.hirsel", "laws"), ("native.hirsel", "native"), ("main.hirsel", "main")], dependencies: [], foreign: Some([
    ("native", Native(
        symbols: "hfl_",
        archives: {archives},
    )),
]),"#));
        };
        let publish = |arm| {
            manifest(arm);
            PackageLaw::pass(law.run(&[
                "build",
                "--emit",
                "recipe",
                "ffi_laws",
                "--backend",
                engine,
                "--grant",
                "Foreign=hirsel.ai/ffi_laws@1/laws/Laws",
            ]))
            .trim()
            .to_owned()
        };
        let first = publish(Some(b""));
        let second = publish(Some(b"abc"));
        assert_ne!(first, second);
        law.write(
            "ffi_laws/main.hirsel",
            "pub fn main(f: Foreign[laws.Laws]) -> Result[(), Exit] { Ok(()) }\n",
        );
        let grant_only = publish(None);
        manifest(Some(b"abc"));
        law.write(
            "ffi_laws/main.hirsel",
            r#"
fn probe(value: Option[Foreign[laws.Laws]]) -> i32 {
    match value { Some(f) => native.touch(f), None => 0 }
}
pub fn main() -> Result[(), Exit] {
    if probe(None) == 0 { Ok(()) } else { Error(Exit(status: 4)) }
}
"#,
        );
        let without_grant = PackageLaw::pass(law.run(&[
            "build",
            "--emit",
            "recipe",
            "ffi_laws",
            "--backend",
            engine,
        ]));
        std::fs::remove_dir_all(law.path("ffi_laws")).unwrap();
        let build = |root: &str| law.run(&["build", "--recipe", root, "-o", "sealed-program"]);
        for root in [&first, &second] {
            PackageLaw::pass(build(root));
            let run = Command::new(law.path("sealed-program")).output().unwrap();
            assert!(
                run.status.success(),
                "{}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(run.stderr, b"freed 3\nfreed 2\nfreed 1\n");
        }
        PackageLaw::pass(build(without_grant.trim()));
        let run = Command::new(law.path("sealed-program")).output().unwrap();
        assert!(run.status.success(), "{run:?}");
        assert!(run.stderr.is_empty(), "{run:?}");
        let root = crate::native::recipe_build::parse_root(&second).unwrap();
        let bytes = std::fs::read(store.path(ObjectKind::Recipe, root)).unwrap();
        let mut recipe = Recipe::decode(&bytes, &DecodeBudget::fixture().debit()).unwrap();
        assert!(
            recipe
                .foreign_modules
                .iter()
                .flat_map(|leaf| &leaf.functions)
                .any(|function| function
                    .header
                    .starts_with("(core@1/core/Foreign[hirsel%2Eai%2Fffi_laws@1/laws/Laws]")),
            "{engine}: the recipe must reach a function with an escaped interface"
        );
        let launch_lines = |recipe: &Recipe, root| {
            crate::native::recipe_build::foreign_grant_lines(recipe, root).collect::<Vec<_>>()
        };
        let target = &recipe.launch.target;
        use hirsel_core_layout::Target;
        let archive = match Target::from_triple(target).unwrap() {
            Target::X86_64Linux => x86_pin,
            Target::Aarch64Darwin => darwin_pin.to_string(),
            Target::Aarch64Linux | Target::Aarch64Ios | Target::Aarch64IosSim => {
                panic!("no host archive for {target}")
            }
        };
        let prefix = format!(
            "foreign: hirsel.ai/ffi_laws@1/laws/Laws: target {target}, archive sha256 {archive}"
        );
        assert_eq!(
            launch_lines(&recipe, root),
            [format!("{prefix}, thread any, system none, recipe {root}")]
        );
        // A grant for an unreached interface needs no archive row, even on the build target.
        let grant_only = crate::native::recipe_build::parse_root(&grant_only).unwrap();
        let bytes = std::fs::read(store.path(ObjectKind::Recipe, grant_only)).unwrap();
        let grant_only_recipe = Recipe::decode(&bytes, &DecodeBudget::fixture().debit()).unwrap();
        assert!(grant_only_recipe.foreign_modules.is_empty());
        assert!(grant_only_recipe.foreign_archives.is_empty());
        assert_eq!(grant_only_recipe.launch.grants[0].archive, None);
        assert_eq!(
            launch_lines(&grant_only_recipe, grant_only),
            [format!(
                "foreign: hirsel.ai/ffi_laws@1/laws/Laws: target {target}, no archive, not linked, recipe {grant_only}"
            )]
        );
        PackageLaw::pass(build(&grant_only.to_string()));
        let [selected] = recipe.foreign_archives.as_slice() else {
            panic!("one selected target")
        };
        let selected = *selected;
        recipe.foreign_archives.clear();
        let missing = store
            .put(ObjectKind::Recipe, &recipe.encode())
            .unwrap()
            .hash;
        let (status, _, error) = build(&missing.to_string());
        assert_eq!(status, Some(2), "{error}");
        assert!(error.contains("Missing"), "{error}");
        let extra = store.put(ObjectKind::ForeignArchive, b"abc").unwrap();
        recipe.foreign_archives = vec![selected, extra];
        recipe.foreign_archives.sort_by_key(|archive| archive.hash);
        let extra_root = store
            .put(ObjectKind::Recipe, &recipe.encode())
            .unwrap()
            .hash;
        let (status, _, error) = build(&extra_root.to_string());
        assert_eq!(status, Some(2), "{error}");
        assert!(error.contains("Extra"), "{error}");

        // Both objects are now referenced, so the inventory permits the recipe.
        // Admission must refuse the mismatch between the grant and the function.
        let [grant] = recipe.launch.grants.as_mut_slice() else {
            panic!("{engine}: expected one Foreign grant");
        };
        assert_eq!(grant.values.as_slice(), ["hirsel.ai/ffi_laws@1/laws/Laws"]);
        assert_eq!(grant.archive, Some(selected));
        grant.archive = Some(extra);
        let mismatched = store
            .put(ObjectKind::Recipe, &recipe.encode())
            .unwrap()
            .hash;
        let (status, out, error) = build(&mismatched.to_string());
        assert_eq!(status, Some(2), "{engine}: {out}{error}");
        assert!(
            error.contains("Binding(foreign function has no matching archive grant)"),
            "{engine}: {error}"
        );

        recipe.foreign_archives = vec![selected];
        recipe.launch.grants[0].archive = None;
        let omitted = store
            .put(ObjectKind::Recipe, &recipe.encode())
            .unwrap()
            .hash;
        let (status, out, error) = build(&omitted.to_string());
        assert_eq!(status, Some(2), "{engine}: {out}{error}");
        assert!(
            error.contains("Binding(foreign function has no matching archive grant)"),
            "{engine}: {error}"
        );
    }
}
