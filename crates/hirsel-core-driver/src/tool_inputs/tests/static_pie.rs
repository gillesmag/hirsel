use super::*;
mod closure_review;
use crate::native::Backend;
use hirsel_core_ids::DefPath;
use hirsel_core_ids::launch::GrantKind;
use object::read::elf::{Dyn, ElfFile64, FileHeader, ProgramHeader};
use object::{Object, ObjectSection, ObjectSymbol, RelocationFlags, SymbolKind, elf};
use std::io::{BufRead, BufReader};

fn check_elf(path: &Path, machine: elf::Machine, stripped: bool) {
    let bytes = std::fs::read(path).unwrap();
    let image = ElfFile64::<object::LittleEndian>::parse(&*bytes).unwrap();
    let endian = image.endian();
    let header = image.elf_header();
    assert_eq!(header.e_type(endian), elf::ET_DYN);
    assert_eq!(header.e_machine(endian), machine);
    let segments = image.elf_program_headers();
    assert!(
        !segments
            .iter()
            .any(|ph| ph.p_type(endian) == elf::PT_INTERP),
        "Place requires an interpreter"
    );
    let exec: Vec<_> = segments
        .iter()
        .filter(|ph| {
            ph.p_type(endian) == elf::PT_LOAD && ph.p_flags(endian) & elf::PF_X == elf::PF_X
        })
        .collect();
    assert_eq!(exec.len(), 1);
    assert_eq!(exec[0].p_flags(endian), elf::PF_R | elf::PF_X);
    let tls = segments
        .iter()
        .find(|ph| ph.p_type(endian) == elf::PT_TLS)
        .unwrap();
    assert!(tls.p_filesz(endian) > 0 && tls.p_memsz(endian) > tls.p_filesz(endian));
    for ph in segments {
        if let Some(entries) = ph.dynamic(endian, &*bytes).unwrap() {
            for entry in entries {
                assert_ne!(entry.tag(endian), elf::DT_NEEDED);
                assert_ne!(entry.tag(endian), elf::DT_TEXTREL);
            }
        }
    }
    if stripped {
        assert!(image.section_by_name(".symtab").is_none());
        assert!(image.section_by_name(".strtab").is_none());
    } else {
        let mut tls_symbols = 0;
        for symbol in image
            .symbols()
            .filter(|s| s.kind() == SymbolKind::Tls && !s.is_undefined())
        {
            assert!(
                symbol.address().checked_add(symbol.size()).unwrap() <= tls.p_memsz(endian),
                "{:?}",
                symbol.name()
            );
            tls_symbols += 1;
        }
        assert!(tls_symbols > 0);
    }
    let allowed = match machine {
        elf::EM_X86_64 => [elf::R_X86_64_RELATIVE, elf::R_X86_64_IRELATIVE],
        elf::EM_AARCH64 => [elf::R_AARCH64_RELATIVE, elf::R_AARCH64_IRELATIVE],
        _ => unreachable!(),
    };
    for (_, relocation) in image.dynamic_relocations().into_iter().flatten() {
        assert!(
            matches!(relocation.flags(), RelocationFlags::Elf { r_type } if allowed.contains(&r_type)),
            "{relocation:?}"
        );
    }
}

fn check_no_aws_lc(image: &Path) {
    let bytes = std::fs::read(image).unwrap();
    let elf = object::File::parse(&*bytes).unwrap();
    assert!(elf.symbol_by_name("main").is_some(), "unstripped program");
    let retained: Vec<_> = elf
        .symbols()
        .chain(elf.dynamic_symbols())
        .filter_map(|symbol| symbol.name().ok())
        .filter(|name| {
            name.starts_with("aws_lc_")
                || name.starts_with("jent_")
                || matches!(
                    *name,
                    "do_library_init"
                        | "rand_thread_local_state_clear_all"
                        | "tree_jitter_free_global_drbg"
                )
        })
        .collect();
    assert!(retained.is_empty(), "{}: {retained:?}", image.display());
}

fn check_place(image: &Path, revision: ContentHash) {
    crate::test_fixtures::assert_no_place_resolver(image);
    let file = std::fs::File::open(image).unwrap();
    assert!(hirsel_launch::is_place(&file));
    let bytes = std::fs::read(image).unwrap();
    let elf = object::File::parse(&*bytes).unwrap();
    let actual = if let Some(note) = crate::native_debug::detached::read_revision_note(&elf) {
        note
    } else {
        let symbol = elf.symbol_by_name("hirsel_code_revision").unwrap();
        let section = elf
            .section_by_index(symbol.section_index().unwrap())
            .unwrap();
        section
            .data_range(symbol.address(), 32)
            .unwrap()
            .unwrap()
            .try_into()
            .unwrap()
    };
    assert_eq!(actual, revision.0);
}

fn sample(image: &Path) {
    let mut child = Command::new(image)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready, "ready\n");
    let maps = crate::host::child_maps(child.id());
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    let executable: Vec<_> = maps
        .lines()
        .filter(|row| row.split_whitespace().nth(1).unwrap().as_bytes()[2] == b'x')
        .collect();
    eprintln!(
        "{} raw executable mappings:\n{}",
        executable.len(),
        executable.join("\n")
    );
    assert!(executable.len() <= 4);
}

fn foreign_link(
    prefix: &Path,
    target: Target,
    recipe: &LinkRecipe,
    runtime_hash: ContentHash,
    runtime: &Path,
    clang: &Path,
) {
    use crate::foreign_archive::LinkArchives;
    use hirsel_core_ir::decode::DecodeBudget;
    use hirsel_core_ir::release_recipe::{ForeignCode, ForeignLeaf, ObjectRef};
    use hirsel_core_layout::OutputKind;

    let mut archives = LinkArchives::default();
    archives.contain(ContentHash::default(), Vec::new());
    assert_eq!(
        archives
            .link_recipe(
                hirsel_compiler_id::IDENTITY,
                recipe,
                runtime_hash,
                OutputKind::Executable,
            )
            .identity,
        recipe.identity
    );
    let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(
        std::env::var_os(match target {
            Target::X86_64Linux => "HIRSEL_SQLITE_TEST_X86",
            Target::Aarch64Linux => "HIRSEL_SQLITE_TEST_ARM",
            Target::Aarch64Darwin | Target::Aarch64Ios | Target::Aarch64IosSim => unreachable!(),
        })
        .unwrap(),
    );
    let mut bytes = std::fs::read(&archive).unwrap();
    // Change only the ar index member's timestamp. The objects remain
    // linkable, but this is a different, unreviewed SHA-256 on either target.
    assert_eq!(bytes[24], b'0');
    bytes[24] = b'1';
    let pin = ObjectRef {
        hash: crate::code_store::ObjectKind::ForeignArchive.hash(&bytes),
        len: bytes.len() as u64,
    };
    let leaf = ForeignLeaf {
        module: DefPath::from_full("sqlite@1/native").unwrap(),
        symbols: "hsq_".into(),
        code: ForeignCode::Native {
            thread: hirsel_core_ids::ForeignThread::Any,
            targets: Vec::new(),
        },
        functions: Vec::new(),
    };
    archives
        .admit(
            pin,
            &leaf,
            target.triple(),
            archive.file_name().and_then(|name| name.to_str()),
            &DecodeBudget::fixture().debit(),
            || Ok(bytes),
        )
        .unwrap();
    let refused = archives
        .require_place_p3(hirsel_compiler_id::IDENTITY, recipe, runtime_hash)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("no qualified late-load closure audit")
            && refused.contains(&pin.hash.to_string())
    );
    let dynamic = archives.link_recipe(
        hirsel_compiler_id::IDENTITY,
        recipe,
        runtime_hash,
        OutputKind::Executable,
    );
    assert_ne!(dynamic.identity, recipe.identity);
    let c = prefix.join("foreign.c");
    std::fs::write(
        &c,
        "extern int hsq_close(void *); int main(void) { return hsq_close(0); }",
    )
    .unwrap();
    let object = c.with_extension("o");
    crate::native::command(
        Command::new(clang)
            .arg(format!("--target={}", target.triple()))
            .args(["-fPIC", "-c"])
            .arg(&c)
            .arg("-o")
            .arg(&object),
    )
    .unwrap();
    let mut inputs = vec![object];
    archives
        .append_link_inputs(&mut inputs, &[], runtime, dynamic)
        .unwrap();
    inputs.push(runtime.to_owned());
    let output = prefix.join("foreign");
    crate::native::direct_link(dynamic, &inputs, None, &output, false, false, false).unwrap();
    let bytes = std::fs::read(output).unwrap();
    let image = ElfFile64::<object::LittleEndian>::parse(&*bytes).unwrap();
    let segments = image.elf_program_headers();
    assert!(
        segments
            .iter()
            .any(|ph| ph.p_type(image.endian()) == elf::PT_INTERP)
    );
    assert!(
        image
            .import_libraries()
            .unwrap()
            .any(|library| library.unwrap().name() == b"libc.so.6")
    );
}

fn thread_law(
    prefix: &Path,
    target: Target,
    recipe: &LinkRecipe,
    machine: elf::Machine,
    rustc: &Path,
    clang: &Path,
    arm_sysroot: &Path,
) {
    let c = prefix.join("threads.c");
    let rust = prefix.join("threads.rs");
    std::fs::write(&c, include_str!("static_pie/threads.c")).unwrap();
    std::fs::write(&rust, include_str!("static_pie/threads.rs")).unwrap();
    let object = c.with_extension("o");
    let archive = rust.with_extension("a");
    let mut cc = Command::new(clang);
    cc.arg(format!("--target={}", target.triple()))
        .args(["-fPIC", "-O2", "-c"]);
    match target {
        Target::X86_64Linux => {}
        Target::Aarch64Linux => {
            cc.arg(format!("--sysroot={}", arm_sysroot.display()));
        }
        Target::Aarch64Darwin | Target::Aarch64Ios | Target::Aarch64IosSim => unreachable!(),
    }
    crate::native::command(cc.arg(&c).arg("-o").arg(&object)).unwrap();
    crate::native::command(
        Command::new(rustc)
            .args([
                "--edition=2024",
                "--crate-type=staticlib",
                "-Crelocation-model=pic",
                "-Cpanic=abort",
                "--target",
                target.triple(),
            ])
            .arg(&rust)
            .arg("-o")
            .arg(&archive),
    )
    .unwrap();
    let executable = prefix.join("threads");
    crate::native::direct_link(
        recipe,
        &[object, archive],
        None,
        &executable,
        false,
        false,
        false,
    )
    .unwrap();
    check_elf(&executable, machine, false);
    if target == crate::host::HOST_TARGET {
        let run = Command::new(executable).output().unwrap();
        assert!(run.status.success(), "{run:?}");
        eprintln!(
            "{} main and worker TLS, destructors and alternate stacks passed",
            target.triple()
        );
    }
}

fn add_runner_host(request: &mut crate::CheckRequest, dir: &Path) {
    // Keep the launch root in the link fixture's 256-instance test budget.
    let file = dir.join("runner.hirsel");
    std::fs::write(
        &file,
        "pub fn describe_launch() -> Result[(), Exit] { Ok(()) }",
    )
    .unwrap();
    request.inputs.packages.push(crate::PackageManifest {
        namespace: None,
        package: crate::package("runner"),
        sources: vec![hirsel_core_resolve::ModuleSource {
            package_path: None,
            file,
            modules: vec!["runner".into()],
            signatures: false,
            captured: None,
            foreign: None,
        }],
        dependencies: vec![crate::package("core")],
        toolchain: true,
    });
}

#[test]
#[ignore = "runs on the Linux link-kit executor"]
fn ordinary_linux_place_static_pie() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let input = |name| {
        root.join(std::env::var_os(name).unwrap())
            .canonicalize()
            .unwrap()
    };
    let kit = input("HIRSEL_LINK_KIT");
    let llvm = input("LLVM_SYS_231_PREFIX").join("bin");
    let linker = std::fs::read(kit.join("ld.lld")).unwrap();
    let source = r#"pub fn main(i: Stdin, out: Stdout) -> Result[(), Exit] waits {
        runner.describe_launch()?
        result.unwrap(stdout.write(out, "ready\n"))
        let mut go: Bytes = list.with_capacity(1)
        let _ = result.unwrap(stdin.read(i, mut go, Never))
        Ok(())
    }"#;
    let mut request =
        crate::CheckRequest::libraries(&root.join("core"), &dir.join("store")).unwrap();
    add_runner_host(&mut request, dir);
    let mut app = hirsel_driver_fixtures::request_inputs(source, dir)
        .packages
        .remove(0);
    app.dependencies = vec![crate::package("core"), crate::package("runner")];
    request.inputs.packages.push(app);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    request.entry = Some(entry.clone());
    let product = crate::Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut crate::Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    for (target, runtime, machine) in [
        (
            Target::X86_64Linux,
            "HIRSEL_CORE_RT_ARCHIVE",
            elf::EM_X86_64,
        ),
        (Target::Aarch64Linux, "HIRSEL_ARM_RUNTIME", elf::EM_AARCH64),
    ] {
        let prefix = dir.join(target.triple());
        let installed = install_recipe(&kit, &linker, &llvm, target.triple(), &prefix).unwrap();
        let runtime = input(runtime);
        let (tools, recipe) =
            installed_toolchain(&prefix.join(&installed), target.triple(), &runtime).unwrap();
        foreign_link(
            &prefix,
            target,
            &recipe,
            tools.runtime,
            &runtime,
            &llvm.join("clang"),
        );
        thread_law(
            &prefix,
            target,
            &recipe,
            machine,
            &input("HIRSEL_ARCHIVE_RUST").join("bin/rustc"),
            &llvm.join("clang"),
            &input("HIRSEL_TOOLCHAIN_ARM").join("aarch64-none-linux-gnu/libc"),
        );
        for (backend, optimize) in [
            (Backend::Cranelift, false),
            (Backend::Cranelift, true),
            (Backend::Llvm, false),
            (Backend::Llvm, true),
        ] {
            let mut options =
                crate::test_fixtures::native_options(hirsel_compiler_id::IDENTITY, backend, dir);
            options.root_limit = hirsel_config_schema::launch::DEVELOPMENT_ROOT;
            options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
            options.link = Link::Installed(prefix.join(&installed));
            options.target = target.triple().into();
            options.runtime = runtime.clone();
            options.grant_mask = GrantKind::Stdout.bit() | GrantKind::Stdin.bit();
            let built = product.build(&entry, &options).unwrap();
            check_elf(&built.executable, machine, optimize);
            check_place(&built.executable, built.revision);
            if !optimize {
                check_no_aws_lc(&built.executable);
            }
            eprintln!(
                "{} {backend:?} optimize={optimize} ordinary Place passed the ELF law",
                target.triple()
            );
            if target == crate::host::HOST_TARGET {
                sample(&built.executable);
            }
        }
    }
}
