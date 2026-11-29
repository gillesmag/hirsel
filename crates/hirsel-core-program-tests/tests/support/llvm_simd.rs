fn simd_test_target() -> Target {
    if std::env::var_os("HIRSEL_TEST_SIMD_AARCH64").is_some() {
        Target::Aarch64Linux
    } else {
        Target::X86_64Linux
    }
}

#[test]
fn simd_llvm_matches_evaluator() {
    let target = simd_test_target();
    let observing = std::env::var_os("HIRSEL_TEST_CHARGE_OBSERVATION").is_some();
    for source in [
        include_str!("../../../../core/front/fixtures/simd-operations.hirsel"),
        include_str!("../../../../core/front/fixtures/simd-differential.hirsel"),
    ] {
        let (module, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
        let cases: Vec<_> = source
            .lines()
            .filter_map(|line| line.strip_prefix("// expect: run "))
            .map(|run| {
                let (call, _) = run.split_once(" = ").unwrap();
                let (name, args) = call.strip_suffix(')').unwrap().split_once('(').unwrap();
                let function = names[name];
                let signature =
                    &module.signatures[module.functions[function.index()].signature.index()];
                let args = args
                    .split(',')
                    .filter(|arg| !arg.is_empty())
                    .zip(&signature.params)
                    .map(|(arg, param)| {
                        let Param::Value(ty) = param else {
                            panic!("scalar run")
                        };
                        eval::scalar(*ty, arg.trim())
                    })
                    .collect();
                Case {
                    function,
                    args,
                    limit: u64::MAX,
                    injection: None,
                }
            })
            .collect();
        for optimization in [Optimization::None, Optimization::Speed] {
            let reports =
                execute_target_object(&module, &cases, "", "", optimization, None, target);
            check_native_reports(&module, &module.sites, &cases, reports, true);
        }

        let units: Vec<_> = module.modules.iter().collect();
        let facts = hirsel_core_ir::roles::Facts::program(&units, &[]);
        let units: Vec<_> = units
            .into_iter()
            .zip(&facts)
            .map(|(module, facts)| hirsel_llvm_lazy::Unit::Core {
                module,
                facts,
                observe_charge: observing,
                debug_lines: false,
            })
            .collect();
        let exports: std::collections::BTreeSet<_> = cases
            .iter()
            .map(|case| symbol(&module, case.function))
            .collect();
        let exports: Vec<_> = exports.into_iter().collect();
        let release = hirsel_llvm_lazy::emit_program_for_target(&units, &exports, target).unwrap();
        let caps: Vec<_> = match target.arch() {
            hirsel_core_layout::Arch::X86_64 => hirsel_core_layout::isa::X86_64_LEVELS
                .iter()
                .map(|level| level.number)
                .collect(),
            hirsel_core_layout::Arch::Aarch64 => vec![0],
        };
        for cap in caps {
            let bindings = if cap == 0 {
                String::new()
            } else {
                format!(
                    r#"
#include <stdatomic.h>
extern int setenv(const char *, const char *, int);
extern _Atomic uint8_t hirsel_core_isa_level;
extern void hirsel_core_init_isa(void);
__attribute__((constructor)) static void simd_test_level(void) {{
    assert(setenv("HIRSEL_ISA_CAP", "{cap}", 1) == 0);
    hirsel_core_init_isa();
    assert(atomic_load(&hirsel_core_isa_level) == {cap});
}}
"#
                )
            };
            let reports = execute_target_object(
                &module,
                &cases,
                &bindings,
                "",
                Optimization::Speed,
                Some(release.clone()),
                target,
            );
            // The production builder has no allocation-injection test hooks.
            // Compare its byte balance and observable bounds/capacity results.
            for (case, report) in cases.iter().zip(&reports) {
                let expected = eval::run(&module, case.function, &case.args, case.limit);
                assert_eq!(
                    report.used, expected.used,
                    "native byte balance at cap {cap}"
                );
            }
            check_native_reports(&module, &module.sites, &cases, reports, false);
        }
    }
}

#[test]
fn float_simd_stored_oracle() {
    let target = simd_test_target();
    use hirsel_core_layout::Arch;

    match target.arch() {
        Arch::X86_64 => {}
        Arch::Aarch64 => {
            for optimization in [Optimization::None, Optimization::Speed] {
                float_simd::verify_fp_controls(|program, exports, caller| {
                    run_float_simd(target, optimization, program, exports, caller)
                });
            }
        }
    }
    float_simd::replay(
        target.triple(),
        &[Optimization::None, Optimization::Speed],
        |optimization, program, exports, caller| {
            run_float_simd(target, optimization, program, exports, caller)
        },
    );
}

fn run_float_simd(
    target: Target,
    optimization: Optimization,
    program: &hirsel_core_program_tests::SourceProgram,
    exports: &[FuncId],
    caller: &str,
) -> std::process::Output {
    let scratch = host_memory::NativeArtifacts::new();
    let object = match optimization {
        Optimization::None => program.llvm_eager_object(target, optimization, false),
        Optimization::Speed => program.llvm_program(target, false, false, exports),
    };
    let native = scratch.path().join("float-simd.o");
    let source = scratch.path().join("caller.c");
    let binary = scratch.path().join("float-simd");
    std::fs::write(&native, object).unwrap();
    std::fs::write(&source, caller).unwrap();
    let mut compiler = c_linker(target, false);
    compiler
        .args(["-D_GNU_SOURCE", "-o"])
        .arg(&binary)
        .arg(source)
        .arg(native);
    use hirsel_core_layout::Arch;
    let mut command = match target.arch() {
        Arch::X86_64 => {
            let fallback =
                std::env::var_os("HIRSEL_BASELINE_FMA").expect("baseline FMA test input");
            compiler.arg(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .join(fallback),
            );
            let mut command = Command::new(std::env::var_os("HIRSEL_QEMU_X86_64").unwrap());
            command.args(["-cpu", "Nehalem"]).arg(&binary);
            command
        }
        Arch::Aarch64 => c_executable(target, false, &binary),
    };
    output(link_runtime(&mut compiler, target));
    command.output().unwrap()
}
