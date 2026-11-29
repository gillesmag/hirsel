mod vectorization;

#[test]
fn llvm_vectorization_remarks_annotate_the_emitted_loops() {
    use hirsel_core_layout::Target;

    match super::host_target() {
        Target::X86_64Linux => vectorization::llvm_vectorization_case(),
        Target::Aarch64Linux
        | Target::Aarch64Darwin
        | Target::Aarch64Ios
        | Target::Aarch64IosSim => {}
    }
}

#[test]
fn llvm_split_preserves_distinct_cie_rules() {
    use gimli::{
        BaseAddresses, CfaRule, EhFrame, LittleEndian, Register, RegisterRule, UnwindContext,
        UnwindSection as _,
    };
    use hirsel_core_ids::ContentHash;
    use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
    use std::{path::PathBuf, process::Command};

    let dir = tempfile::tempdir().unwrap();
    let bin = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin");
    let assembly = dir.path().join("two-cies.s");
    std::fs::write(
        &assembly,
        r#"
.section .text.normal,"ax",@progbits
.globl normal
.type normal,@function
normal:
.cfi_startproc
ret
.cfi_endproc
.size normal, .-normal
.section .text.custom,"ax",@progbits
.globl custom
.type custom,@function
custom:
.cfi_startproc simple
.cfi_def_cfa %rbp, 16
ret
.cfi_endproc
.size custom, .-custom
"#,
    )
    .unwrap();
    let whole = dir.path().join("whole.o");
    assert!(
        Command::new(bin.join("clang"))
            .args(["--target=x86_64-unknown-linux-gnu", "-c"])
            .arg(&assembly)
            .arg("-o")
            .arg(&whole)
            .status()
            .unwrap()
            .success()
    );
    let names = ["normal", "custom"].map(|name| (name, ContentHash::of_bytes(name.as_bytes())));
    let parts = hirsel_llvm_lazy::core::split_native_object(
        &std::fs::read(whole).unwrap(),
        &names,
        false,
        None,
    )
    .unwrap();
    let paths = parts
        .into_iter()
        .zip(names)
        .map(|(part, (name, _))| {
            let path = dir.path().join(format!("{name}.o"));
            std::fs::write(&path, part.bytes).unwrap();
            path
        })
        .collect::<Vec<_>>();
    let image = dir.path().join("image");
    assert!(
        Command::new(bin.join("ld.lld"))
            .args(["--gc-sections", "-e", "normal", "-u", "custom", "-o"])
            .arg(&image)
            .args(paths)
            .status()
            .unwrap()
            .success()
    );
    let bytes = std::fs::read(image).unwrap();
    let elf = object::File::parse(bytes.as_slice()).unwrap();
    let section = elf.section_by_name(".eh_frame").unwrap();
    let base = BaseAddresses::default().set_eh_frame(section.address());
    let frame = EhFrame::new(section.data().unwrap(), LittleEndian);
    for (name, sp, offset, ret) in [
        ("normal", 7, 8, Some(RegisterRule::Offset(-8))),
        ("custom", 6, 16, None),
    ] {
        let address = elf.symbol_by_name(name).unwrap().address();
        let mut ctx = UnwindContext::new();
        let row = frame
            .unwind_info_for_address(&base, &mut ctx, address, EhFrame::cie_from_offset)
            .unwrap();
        assert_eq!(
            *row.cfa(),
            CfaRule::RegisterAndOffset {
                register: Register(sp),
                offset
            }
        );
        assert_eq!(row.register(Register(16)), ret);
    }
}

#[test]
fn llvm_split_parts_share_one_weak_placeholder() {
    use hirsel_core_ids::ContentHash;
    use hirsel_core_layout::Target;
    use hirsel_llvm_lazy::{Lend, Unheld, Unit, core, emit_program_parts};
    use std::path::PathBuf;
    use std::process::Command;

    // The fixture starts with the x86_64 Linux exit syscall in a bare ELF image.
    match super::host_target() {
        Target::X86_64Linux => (),
        Target::Aarch64Linux
        | Target::Aarch64Darwin
        | Target::Aarch64Ios
        | Target::Aarch64IosSim => return,
    }
    // A placeholder another object may define over (as a `$revision`
    // carrier is), read by one part and addressed by two others. Exit code:
    // the value read, plus 10 when both addresses are one address.
    let ir = r#"
        @hirsel_slot = weak constant i64 0, align 8
        define i64 @hirsel_read() noinline nounwind {
            %v = load i64, ptr @hirsel_slot
            ret i64 %v
        }
        define ptr @hirsel_where_a() noinline nounwind { ret ptr @hirsel_slot }
        define ptr @hirsel_where_b() noinline nounwind { ret ptr @hirsel_slot }
        define void @hirsel_entry() noreturn nounwind {
            %v = call i64 @hirsel_read()
            %a = call ptr @hirsel_where_a()
            %b = call ptr @hirsel_where_b()
            %same = icmp eq ptr %a, %b
            %ten = select i1 %same, i64 10, i64 0
            %code = add i64 %v, %ten
            call void asm sideeffect "syscall", "{rax},{rdi},~{rcx},~{r11},~{memory}"(i64 60, i64 %code)
            unreachable
        }"#;
    let exports = [
        "hirsel_entry",
        "hirsel_read",
        "hirsel_where_a",
        "hirsel_where_b",
    ]
    .map(String::from);
    let bin = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin");
    let dir = tempfile::tempdir().unwrap();
    let assembly = dir.path().join("override.s");
    std::fs::write(
        &assembly,
        ".data\n.globl hirsel_slot\n.type hirsel_slot,@object\n.p2align 3\nhirsel_slot:\n.quad 5\n.size hirsel_slot, 8\n",
    )
    .unwrap();
    let defined = dir.path().join("override.o");
    let assembled = Command::new(bin.join("clang"))
        .args(["--target=x86_64-unknown-linux-gnu", "-c"])
        .arg(&assembly)
        .arg("-o")
        .arg(&defined)
        .status()
        .unwrap();
    assert!(assembled.success());
    let mut generated = Vec::new();
    for jobs in [0, 1, 2] {
        let program = emit_program_parts(
            &[Unit::Text(ir)],
            &exports,
            Target::X86_64Linux,
            jobs,
            &mut Unheld,
            Lend::None,
        )
        .unwrap();
        assert_eq!(
            program.parts.len(),
            4,
            "the placeholder kept the module whole"
        );
        let names = program
            .parts
            .iter()
            .map(|p| (p.name.as_str(), ContentHash::of_bytes(p.name.as_bytes())))
            .collect::<Vec<_>>();
        let objects = match program.objects.as_slice() {
            [whole] => core::split_native_object(whole, &names, false, None).unwrap(),
            objects => objects
                .iter()
                .zip(&names)
                .flat_map(|(bytes, name)| {
                    core::split_native_object(bytes, std::slice::from_ref(name), false, None)
                        .unwrap()
                })
                .collect(),
        };
        let paths = objects
            .iter()
            .enumerate()
            .map(|(i, object)| {
                let path = dir.path().join(format!("j{jobs}-part{i}.o"));
                std::fs::write(&path, &object.bytes).unwrap();
                path
            })
            .collect::<Vec<_>>();
        for (overridden, expected) in [(false, 10), (true, 15)] {
            let image = dir.path().join(format!("j{jobs}-{overridden}"));
            let link = Command::new(bin.join("ld.lld"))
                .args(["-e", "hirsel_entry", "-o"])
                .arg(&image)
                .args(&paths)
                .args(overridden.then_some(&defined))
                .output()
                .unwrap();
            assert!(
                link.status.success(),
                "{}",
                String::from_utf8_lossy(&link.stderr)
            );
            let status = Command::new(&image).status().unwrap();
            assert_eq!(
                status.code(),
                Some(expected),
                "jobs {jobs}, override {overridden}"
            );
        }
        if jobs > 0 {
            generated.push(objects.into_iter().map(|o| o.bytes).collect::<Vec<_>>());
        }
    }
    assert_eq!(
        generated[0], generated[1],
        "one and two jobs generate different parts"
    );
}

#[test]
fn native_fiber_boundary_has_no_caller() {
    use gimli::{
        BaseAddresses, CfaRule, EhFrame, LittleEndian, Register, RegisterRule, UnwindContext,
        UnwindSection as _,
    };
    use hirsel_core_driver::{Backend, CheckRequest, Driver, Link, Meter, NativeOptions};
    use hirsel_driver_fixtures::test_cc;
    use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
    use std::path::Path;

    // This law reads ELF FDE extents and the fiber boundary's DWARF rules.
    match super::host_target().object_format() {
        hirsel_core_layout::ObjectFormat::Elf => (),
        hirsel_core_layout::ObjectFormat::MachO => return,
    }
    let directory = tempfile::tempdir().unwrap();
    let app = directory.path();
    let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    std::fs::write(
        app.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();
    let request = CheckRequest::program(app, &core, &app.join("store")).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = hirsel_core_ids::DefPath::from_full("local/app@1/main/main").unwrap();
    let runtime = core
        .join("..")
        .join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").expect("native runtime archive"));
    let mut options = NativeOptions::development(
        hirsel_compiler_id::IDENTITY,
        super::host_target().triple().into(),
        runtime,
        Link::Driver(test_cc()),
        app.join("program"),
    );
    options.backend = Backend::Llvm;
    options.cas = app.join("cas");
    options.root_limit = 1_048_576;
    options.instance_limit = 256;
    let built = product.build(&entry, &options).unwrap();
    let bytes = std::fs::read(built.executable).unwrap();
    let elf = object::File::parse(bytes.as_slice()).unwrap();
    let section = elf.section_by_name(".eh_frame").unwrap();
    let base = BaseAddresses::default().set_eh_frame(section.address());
    let eh = EhFrame::new(section.data().unwrap(), LittleEndian);
    let launch = ["main", "__hirsel_entry"].map(|name| {
        elf.symbol_by_name(name)
            .unwrap_or_else(|| panic!("missing entry function {name}"))
    });
    let hirsel = elf.symbols().filter(|symbol| {
        symbol.kind() == object::SymbolKind::Text
            && symbol.is_definition()
            && symbol.name().is_ok_and(|name| {
                name.starts_with("hirsel.g.")
                    || name
                        .strip_prefix('h')
                        .and_then(|rest| rest.get(..64))
                        .is_some_and(|hash| hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
            })
    });
    for function in launch.into_iter().chain(hirsel) {
        let name = function.name().unwrap();
        let fde = eh
            .fde_for_address(&base, function.address(), EhFrame::cie_from_offset)
            .unwrap_or_else(|error| panic!("{name} has no FDE: {error}"));
        assert_eq!(
            (fde.initial_address(), fde.len()),
            (function.address(), function.size()),
            "incomplete FDE for {name}"
        );
    }
    let (sp, ra) = match elf.architecture() {
        object::Architecture::X86_64 => (Register(7), Register(16)),
        object::Architecture::Aarch64 => (Register(31), Register(30)),
        arch => panic!("unsupported test host {arch:?}"),
    };
    for marker in ["fiber_start", "switch"] {
        let function = elf
            .symbols()
            .find(|s| {
                s.kind() == object::SymbolKind::Text
                    && s.name()
                        .is_ok_and(|name| name.contains("hirsel_stack") && name.contains(marker))
            })
            .unwrap_or_else(|| panic!("missing {marker}"));
        let fde = eh
            .fde_for_address(&base, function.address(), EhFrame::cie_from_offset)
            .unwrap();
        let mut context = UnwindContext::new();
        let row = fde
            .unwind_info_for_address(
                &eh,
                &base,
                &mut context,
                function.address() + function.size() - 1,
            )
            .unwrap();
        assert_eq!(
            *row.cfa(),
            CfaRule::RegisterAndOffset {
                register: sp,
                offset: 0
            }
        );
        assert_eq!(row.register(ra), Some(RegisterRule::Undefined));
    }
}
