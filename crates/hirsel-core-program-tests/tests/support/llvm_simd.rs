fn simd_test_target() -> Target {
    if std::env::var_os("HIRSEL_TEST_SIMD_AARCH64").is_some() {
        Target::Aarch64Linux
    } else {
        Target::X86_64Linux
    }
}

fn emit_simd_release(
    program: &hirsel_core_program_tests::SourceProgram,
    target: Target,
    exports: &[String],
    observing: bool,
) -> Vec<u8> {
    let units: Vec<_> = program.modules.iter().collect();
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
    hirsel_llvm_lazy::emit_program_for_target(&units, exports, target).unwrap()
}

#[test]
fn simd_llvm_matches_evaluator() {
    let target = simd_test_target();
    let observing = std::env::var_os("HIRSEL_TEST_CHARGE_OBSERVATION").is_some();
    for source in [
        include_str!("../../../../core/front/fixtures/simd-operations.hirsel"),
        include_str!("../../../../core/front/fixtures/simd-differential.hirsel"),
        include_str!("../../../../core/front/fixtures/simd-stored.hirsel"),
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

        let exports: std::collections::BTreeSet<_> = cases
            .iter()
            .map(|case| symbol(&module, case.function))
            .collect();
        let exports: Vec<_> = exports.into_iter().collect();
        let release = emit_simd_release(&module, target, &exports, observing);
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
                        .pop()
                        .unwrap()
                        .1
                });
            }
        }
    }
    float_simd::replay(target.triple(), |program, exports, caller| {
        [Optimization::None, Optimization::Speed]
            .into_iter()
            .flat_map(|optimization| run_float_simd(target, optimization, program, exports, caller))
            .collect()
    });
}

#[derive(Clone, Copy, Debug)]
enum FloatSimdRun {
    Development,
    Release,
    ReleaseCap2,
    ReleaseCap3,
    ReleaseNehalem,
}

fn run_float_simd(
    target: Target,
    optimization: Optimization,
    program: &hirsel_core_program_tests::SourceProgram,
    exports: &[FuncId],
    caller: &str,
) -> Vec<(FloatSimdRun, std::process::Output)> {
    let scratch = host_memory::NativeArtifacts::new();
    let object = match optimization {
        Optimization::None => program.llvm_eager_object(target, optimization, false),
        Optimization::Speed => {
            let exports: Vec<_> = exports.iter().map(|&f| symbol(program, f)).collect();
            emit_simd_release(program, target, &exports, false)
        }
    };
    let x86 = match target.arch() {
        hirsel_core_layout::Arch::X86_64 => true,
        hirsel_core_layout::Arch::Aarch64 => false,
    };
    let dispatch = x86 && matches!(optimization, Optimization::Speed);
    let native = scratch.path().join("float-simd.o");
    let source = scratch.path().join("caller.c");
    let binary = scratch.path().join("float-simd");
    std::fs::write(&native, object).unwrap();
    if dispatch {
        // The release writer may rename the private level bodies after lowering.
        let objdump =
            PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").expect("pinned LLVM prefix"))
                .join("bin/llvm-objdump");
        let dump = output(
            Command::new(objdump)
                .args(["-dr", "--no-show-raw-insn"])
                .arg(&native),
        );
        assert!(
            dump.lines().any(|line| {
                line.split_whitespace().nth(1).is_some_and(|opcode| {
                    opcode.starts_with("vfmadd")
                        && ["ps", "pd"]
                            .iter()
                            .any(|&precision| opcode.ends_with(precision))
                })
            }),
            "release omitted the packed FMA body for ISA level 3"
        );
        assert!(
            dump.contains("hirsel_core_isa_level"),
            "release omitted the ISA selector"
        );
    }
    let cap_entry = r#"
#include <assert.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
extern _Atomic uint8_t hirsel_core_isa_level;
extern void hirsel_core_init_isa(void);
int main(int argc, char **argv) {
    assert(argc == 2);
    hirsel_core_init_isa();
    uint8_t level = atomic_load(&hirsel_core_isa_level);
    assert(level == argv[1][0] - '0');
    fprintf(stderr, "selected ISA %u\n", level);
    return replay_words();
}
"#;
    if dispatch {
        std::fs::write(
            &source,
            format!("#define main replay_words\n{caller}\n#undef main\n{cap_entry}"),
        )
        .unwrap();
    } else {
        std::fs::write(&source, caller).unwrap();
    }
    let mut compiler = c_linker(target, false);
    if x86 {
        compiler.arg(format!(
            "--sysroot={}",
            float_simd::x86_64_floor::sysroot().display()
        ));
    }
    compiler
        .args(["-D_GNU_SOURCE", "-o"])
        .arg(&binary)
        .arg(source)
        .arg(native);
    let nehalem = || float_simd::x86_64_floor::run(&binary);
    if x86 {
        let fallback = std::env::var_os("HIRSEL_BASELINE_FMA").expect("baseline FMA test input");
        compiler.arg(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(fallback),
        );
    }
    output(link_runtime(&mut compiler, target));
    if dispatch {
        let cap2 = Command::new(&binary)
            .env("HIRSEL_ISA_CAP", "2")
            .arg("2")
            .output()
            .unwrap();
        let cap3 = Command::new(&binary)
            .env("HIRSEL_ISA_CAP", "3")
            .arg("3")
            .output()
            .unwrap();
        let v2_cpu = nehalem()
            .env("HIRSEL_ISA_CAP", "3")
            .arg("2")
            .output()
            .unwrap();
        let results = [
            (FloatSimdRun::ReleaseCap2, cap2),
            (FloatSimdRun::ReleaseCap3, cap3),
            (FloatSimdRun::ReleaseNehalem, v2_cpu),
        ];
        for (mode, run) in &results {
            let log = String::from_utf8_lossy(&run.stderr);
            assert!(run.status.success(), "{mode:?}: {}: {log}", run.status);
            println!("{mode:?}: {}", log.trim_end());
        }
        for (mode, run) in &results[1..] {
            assert!(
                run.stdout == results[0].1.stdout,
                "{mode:?} changed result words, failure sites, steps, or charge balance",
            );
        }
        return Vec::from(results);
    }
    let mode = match optimization {
        Optimization::None => FloatSimdRun::Development,
        Optimization::Speed => FloatSimdRun::Release,
    };
    let mut command = if x86 {
        nehalem()
    } else {
        c_executable(target, false, &binary)
    };
    vec![(mode, command.output().unwrap())]
}

#[test]
fn pqc_simd_value_laws() {
    let source = include_str!("../../../../core/front/fixtures/simd-crypto.hirsel");
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let cases: Vec<_> = source
        .lines()
        .filter_map(|s| s.strip_prefix("// expect: run "))
        .map(|s| {
            let f = names[s.strip_suffix("() = true").unwrap()];
            let result = eval::run(&program, f, &[], u64::MAX);
            assert_eq!(result.outcome, eval::Outcome::Returned(vec![1]), "{s}");
            Case {
                function: f,
                args: vec![],
                limit: u64::MAX,
                injection: None,
            }
        })
        .collect();
    assert_eq!(cases.len(), 7);
    for optimization in [Optimization::None, Optimization::Speed] {
        let reports = execute_target_object(
            &program,
            &cases,
            "",
            "",
            optimization,
            None,
            simd_test_target(),
        );
        check_native_reports(&program, &program.sites, &cases, reports, true);
    }
}
