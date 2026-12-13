fn front_case(module: &Module, names: &HashMap<String, FuncId>, run: &str) -> Case {
    let (call, _) = run.split_once(" = ").unwrap();
    let (name, args) = call.strip_suffix(')').unwrap().split_once('(').unwrap();
    let function = names[name];
    let sig = &module.signatures[module.functions[function.index()].signature.index()];
    let args = args
        .split(',')
        .filter(|s| !s.is_empty())
        .zip(&sig.params)
        .map(|(a, t)| {
            let Param::Value(t) = t else {
                panic!("front argument")
            };
            eval::scalar(*t, a)
        })
        .collect();
    Case {
        function,
        args,
        limit: u64::MAX,
        injection: None,
    }
}

fn same_report(what: &str, got: &eval::Report, want: &eval::Report) {
    assert_eq!(got.outcome, want.outcome, "{what}: outcome");
    assert_eq!(got.sites, want.sites, "{what}: failure sites");
    assert_eq!(got.trace, want.trace, "{what}: cleanup and finalizer trace");
    assert_eq!(got.used, want.used, "{what}: used");
    assert_eq!(got.admissions, want.admissions, "{what}: admissions");
    assert_eq!(
        got.peak_reserved, want.peak_reserved,
        "{what}: peak reservation"
    );
    assert_eq!(got.stdout, want.stdout, "{what}: stdout");
    assert_eq!(got.stderr, want.stderr, "{what}: stderr");
}

fn native_target() -> Target {
    if std::env::consts::OS == "macos" {
        Target::Aarch64Darwin
    } else {
        Target::X86_64Linux
    }
}

fn check_result_case_reachability(
    program: &hirsel_core_program_tests::SourceProgram,
    names: &HashMap<String, FuncId>,
    cases: &[(&str, Case)],
    wanted: &[eval::Report],
) {
    use hirsel_core_layout::PhysicalLayout;
    let module: &Module = program;
    let target = native_target();
    let recipes = PhysicalLayout::Native64.recipes(&module.types).unwrap();
    let native = native_layout::resolve(std::borrow::Cow::Borrowed(module), &recipes);
    let result = result_cases::ResultCases::new(&native, &recipes);
    assert!(
        result.only_ok(names["left"]) && result.only_ok(names["right"]),
        "a propagation cycle must get its Error from a reachable constructor"
    );
    assert!(
        !result.only_ok(names["may_error"]),
        "a reachable Error constructor needs its result case"
    );

    let runs: Vec<_> = cases
        .iter()
        .map(|(_, case)| Case {
            function: case.function,
            args: case.args.clone(),
            limit: case.limit,
            injection: None,
        })
        .collect();
    let cranelift = hirsel_cranelift::core::emit_object_for_test(
        module,
        &recipes,
        &hirsel_cranelift::core::Options {
            target: target.triple(),
            codegen: hirsel_core_ids::CodegenProfile::Speed,
            debug_lines: false,
        },
        hirsel_core_ids::ContentHash([0; 32]),
    )
    .unwrap()
    .bytes;
    let mut release = module.clone();
    step_contexts::specialize(&mut release, names["observe"]);
    let sites = source::module_sites(module);
    for (engine, sites, reports) in [
        (
            "Cranelift",
            program.sites.as_slice(),
            execute_object(program, &runs, "", "", Optimization::None, Some(cranelift)),
        ),
        (
            "LLVM release",
            sites.as_slice(),
            execute_optimized(&release, &runs, "", "", Optimization::Speed),
        ),
    ] {
        for (((run, _), want), got) in cases.iter().zip(wanted).zip(reports) {
            let expected_sites: Vec<_> =
                want.sites.iter().map(|a| anchor_word(sites, *a)).collect();
            assert_eq!(got.outcome, want.outcome, "{engine} `{run}`: outcome");
            assert_eq!(got.sites, expected_sites, "{engine} `{run}`: failure sites");
            assert_eq!(got.trace, want.trace, "{engine} `{run}`: cleanup");
        }
    }
}

#[test]
fn inline_list() {
    let source = include_str!("../../../../core/front/cases/body/inline-list.hirsel");
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let cases: Vec<_> = source
        .lines()
        .filter_map(|line| line.strip_prefix("// expect: run "))
        .map(|run| front_case(&program, &names, run))
        .collect();
    assert_eq!(cases.len(), 14);
    agree_cases(&program, &cases, false);
}

#[test]
fn every_front_run_case_survives_the_release_passes() {
    use hirsel_core_ir::{returnable, step_contexts};
    let (mut count, mut free, mut executable, mut native, mut open) = (0, 0, 0, 0, 0);
    let mut failures = Vec::new();
    for path in front_run_paths() {
        let source = std::fs::read_to_string(&path).unwrap();
        let runs = source
            .lines()
            .filter_map(|line| line.trim().strip_prefix("// expect: run "))
            .collect::<Vec<_>>();
        if runs.is_empty() {
            continue;
        }
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (program, names) =
                hirsel_core_program_tests::SourceProgram::lower(&source, Some("main"));
            let module: &Module = &program;
            let held = |run: &str| {
                run.split_whitespace().last().is_some_and(|m| {
                    m.strip_prefix("evaluator-only:")
                        .is_some_and(|e| e.split(',').any(|e| e == "llvm"))
                })
            };
            let cases: Vec<(&str, Case)> = runs
                .iter()
                .map(|run| (*run, front_case(module, &names, run)))
                .collect();
            let oracle = |case: &Case| eval::run(module, case.function, &case.args, case.limit);
            let wanted: Vec<eval::Report> = cases.iter().map(|(_, c)| oracle(c)).collect();
            if path
                .file_stem()
                .is_some_and(|name| name == "result-case-reachability")
            {
                check_result_case_reachability(&program, &names, &cases, &wanted);
            }
            let mut entries: Vec<FuncId> = cases.iter().map(|(_, c)| c.function).collect();
            entries.sort();
            entries.dedup();
            let mut library = module.clone();
            step_contexts::specialize_library(&mut library, &entries);
            for ((run, case), want) in cases.iter().zip(&wanted) {
                let checked = eval::run(&library, case.function, &case.args, case.limit);
                same_report(&format!("library checked `{run}`"), &checked, want);
                if let Some(variant) = library.step_free.get(&case.function) {
                    let got = eval::run(&library, variant.body, &case.args, case.limit);
                    same_report(&format!("library step-free `{run}`"), &got, want);
                    free += 1;
                }
            }
            count += cases.len();
            if !step_contexts::self_contained(module) {
                open += cases.len();
                return;
            }
            for &entry in &entries {
                let mut split = module.clone();
                step_contexts::specialize(&mut split, entry);
                let mut rewritten = split.clone();
                let applied = returnable::apply(&mut rewritten);
                if std::env::var_os("HIRSEL_RETURNABLE_REPORT").is_some() {
                    eprint!(
                        "{}: {}",
                        path.display(),
                        returnable::report(&rewritten, &applied)
                    );
                }
                let rewrote = rewritten != split;
                if rewrote {
                    hirsel_core_ir::wf::specialized_module(&rewritten)
                        .unwrap_or_else(|e| panic!("returnable rewrite is ill-formed: {e}"));
                }
                let mine = cases
                    .iter()
                    .zip(&wanted)
                    .filter(|((_, case), _)| case.function == entry);
                let mut natively = Vec::new();
                for ((run, case), want) in mine {
                    let got = eval::run(&split, entry, &case.args, case.limit);
                    same_report(&format!("executable `{run}`"), &got, want);
                    executable += 1;
                    if rewrote && !held(run) {
                        natively.push((
                            *run,
                            Case {
                                function: entry,
                                args: case.args.clone(),
                                limit: case.limit,
                                injection: None,
                            },
                            want,
                        ));
                    }
                }
                if natively.is_empty() {
                    continue;
                }
                let sites = hirsel_core_ir::source::module_sites(&rewritten);
                let (runs, (lowered, wants)): (Vec<&str>, (Vec<Case>, Vec<&eval::Report>)) =
                    natively.into_iter().map(|(r, c, w)| (r, (c, w))).unzip();
                for ((run, want), got) in runs.iter().zip(wants).zip(execute(&rewritten, &lowered))
                {
                    let what = format!("returnable native `{run}`");
                    assert_eq!(got.outcome, want.outcome, "{what}: outcome");
                    let expected_sites = want
                        .sites
                        .iter()
                        .map(|a| anchor_word(&sites, *a))
                        .collect::<Vec<_>>();
                    assert_eq!(got.sites, expected_sites, "{what}: failure sites");
                    assert_eq!(got.trace, want.trace, "{what}: cleanup and finalizer trace");
                    native += 1;
                }
            }
        }));
        if let Err(error) = attempt {
            let message = error
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| error.downcast_ref::<&str>().copied())
                .unwrap_or("non-string panic");
            failures.push(format!("{}: {message}", path.display()));
        }
    }
    println!(
        "release passes: {count} run cases; {free} step-free library bodies; {executable} executable splits; {native} returnable native runs; {open} in modules that are not self-contained; file failures: {}",
        failures.len()
    );
    assert!(count > 0);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn nested_aggregate_repeats_build_fast_on_release() {
    let source = r#"
type S256 { a: Inline[u64, 32] }
type S8K { a: Inline[S256, 32] }
type S256K { a: Inline[S8K, 32] }
type S2M { a: Inline[S256K, 8] }

fn mk256(v: u64) -> S256 { S256(a: [v; 32]) }
fn mk8k(v: u64) -> S8K { S8K(a: [mk256(v); 32]) }
fn mk256k(v: u64) -> S256K { S256K(a: [mk8k(v); 32]) }
fn mk2m(v: u64) -> S2M { S2M(a: [mk256k(v); 8]) }

fn corner(v: u64) -> u64 { let x = mk256k(v); x.a[31].a[31].a[31] }
fn sum(v: u64) -> u64 {
    let x = mk256k(v)
    x.a[0].a[0].a[0] + x.a[31].a[0].a[17] + x.a[5].a[31].a[0] + x.a[31].a[31].a[31]
}
fn huge(v: u64) -> u64 { let x = mk2m(v); x.a[7].a[31].a[31].a[31] }
"#;
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let exports = ["corner", "sum", "huge"].map(|name| names[name]);
    let started = std::time::Instant::now();
    let llvm = program.llvm_program(Target::X86_64Linux, false, false, &exports);
    let took = started.elapsed();
    assert!(
        took < std::time::Duration::from_secs(10),
        "release build took {took:?}"
    );
    assert!(
        llvm.len() < 1 << 20,
        "release object is {} bytes",
        llvm.len()
    );
    let laws = [("corner", 7, 7), ("corner", 0, 0), ("sum", 9, 36)];
    let cases: Vec<_> = laws
        .iter()
        .map(|&(name, v, _)| Case {
            function: names[name],
            args: vec![v],
            limit: 1_000_000,
            injection: None,
        })
        .collect();
    for ((case, &(name, v, want)), native) in cases.iter().zip(&laws).zip(execute_object(
        &program,
        &cases,
        "",
        "",
        Optimization::Speed,
        Some(llvm),
    )) {
        let evaluated = eval::run(&program, case.function, &case.args, case.limit).outcome;
        assert_eq!(
            evaluated,
            eval::Outcome::Returned(vec![want]),
            "evaluated {name}({v})"
        );
        assert_eq!(native.outcome, evaluated, "release {name}({v})");
    }
}

#[test]
fn paid_loops_preserve_the_written_prefix_and_failure_site() {
    let cases = [
        (6, 0, 0),
        (6, 3, 8),
        (6, 3, 3),
        (6, 3, 1),
        (6, 4, 8),
        (7, 10, 11),
        (7, 10, 7),
        (7, 10, 6),
        (7, 1, 6),
        (7, 1, 5),
        (8, 0, 3),
        (8, 2, 2),
        (8, 3, 2),
        (8, 1, 3),
        (8, 1, u64::MAX),
        (8, 0, u64::MAX),
        (9, 0, 0),
        (9, 6, 20),
        (9, 6, 8),
        (9, 6, 4),
        (9, 6, 3),
        (9, u64::MAX, 1),
        (11, 1, 5),
        (11, 2, 3),
        (11, 2, 1),
        (11, 2, 0),
        (11, 11, 6),
        (11, 11, 5),
        (11, 11, 3),
        (11, 3, 6),
        (11, 3, 4),
        (11, 19, 6),
        (11, 19, 4),
        (11, 20, 9),
        (11, 0, 9),
        (11, 2, 7),
        (11, 19, 13),
        (11, 11, 13),
        (11, 3, 13),
    ];
    compare_loop_prefixes(&cases);
}

#[test]
fn a_fused_copy_keeps_partial_stores_on_both_engines() {
    compare_loop_prefixes(&[
        (10, 0, 0),
        (10, 0, 1),
        (10, 0, 2),
        (10, 0, 6),
        (10, 0, 7),
        (10, 0, 8),
        (10, 65529, 70000),
        (10, 65535, 70000),
    ]);
}

fn compare_loop_prefixes(inputs: &[(u32, u64, u64)]) {
    let checked = text::parse(include_str!("../../../hirsel-core-ir/samples/steps.core")).unwrap();
    let mut planned = checked.clone();
    residue::specialize(&mut planned, None);
    residue::version(&mut planned);
    let cases: Vec<_> = inputs
        .iter()
        .copied()
        .map(|(function, count, budget)| Case {
            function: FuncId(function),
            args: vec![count, budget],
            limit: 1_000_000,
            injection: None,
        })
        .collect();
    let layouts = hirsel_core_layout::compute(&planned.types).unwrap();
    let target = native_target();
    let sites = checked.sites();
    let bindings = hirsel_core_program_tests::site_bindings(&checked, &sites, target);
    let cranelift = hirsel_cranelift::core::emit_object_for_test(
        &planned,
        &layouts,
        &hirsel_cranelift::core::Options {
            target: target.triple(),
            codegen: hirsel_core_ids::CodegenProfile::Dev,
            debug_lines: false,
        },
        hirsel_core_ids::ContentHash::of_bytes(b"reservation"),
    )
    .unwrap()
    .bytes;
    for (mode, object, bindings) in [
        (Optimization::None, Some(cranelift), bindings.as_str()),
        (Optimization::Speed, None, ""),
    ] {
        let reports = execute_object(&planned, &cases, bindings, "", mode, object);
        for (case, native) in cases.iter().zip(reports) {
            let reference = eval::run(&checked, case.function, &case.args, case.limit);
            assert_eq!(native.outcome, reference.outcome, "{:?}", case.args);
            let sites: Vec<_> = reference
                .sites
                .iter()
                .map(|a| anchor_word(&sites, *a))
                .collect();
            assert_eq!(native.sites, sites, "{:?}", case.args);
        }
    }
}

#[test]
fn spawned_unit_round_trip_matches_evaluator() {
    let source =
        include_str!("../../../../core/front/cases/body/unit-connection-round-trip.hirsel");
    let (module, names) = hirsel_core_program_tests::SourceProgram::lower(source, Some("main"));
    let run = source
        .lines()
        .find_map(|line| line.strip_prefix("// expect: run "))
        .unwrap();
    let case = front_case(&module, &names, run);
    agree_cases(&module, &[case], false);
}

include!("posted_register_laws.rs");

#[test]
fn posted_register_runtime_laws_llvm() {
    let (module, names) =
        hirsel_core_program_tests::SourceProgram::lower(POSTED_REGISTER_LAWS_SOURCE, Some("main"));
    let cases: Vec<_> = POSTED_REGISTER_LAWS_SOURCE
        .lines()
        .filter_map(|line| line.strip_prefix("// expect: run "))
        .map(|run| front_case(&module, &names, run))
        .collect();
    assert_eq!(cases.len(), 4);
    agree_cases(&module, &cases, false);
}

#[test]
fn frozen_cursor_preserves_the_failure_index_and_written_prefix() {
    let source = include_str!("../../../../core/front/cases/body/frozen-cursor.hirsel");
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let checked: &Module = &program;
    let mut planned = checked.clone();
    residue::specialize(&mut planned, None);
    let cursor = names["cursor"];
    let checked_subtractions = |module: &Module| {
        let body = module.functions[cursor.index()].body.as_ref().unwrap();
        body.insts
            .iter()
            .filter(|inst| {
                matches!(
                    inst,
                    Inst::Binary {
                        op: BinaryOp::Sub,
                        ..
                    }
                )
            })
            .count()
    };
    assert_eq!(checked_subtractions(checked), 1);
    assert_eq!(checked_subtractions(&planned), 0);
    let mut cases = Vec::new();
    let pass = |v| eval::Outcome::Returned(vec![v]);
    let bounds = || eval::Outcome::Failed(vec!["Bounds".into()]);
    for (name, args, expected, trace) in [
        ("edges", vec![0, 0, 0, 9], pass(0), vec![0]),
        ("edges", vec![3, 3, 0, 9], pass(9), vec![209]),
        ("edges", vec![4, 3, 0, 9], bounds(), vec![209]),
        ("edges", vec![3, 1, 0, 9], bounds(), vec![105]),
        ("edges", vec![3, 3, 1, 9], bounds(), vec![105]),
        ("edges", vec![3, 2, 0, 4], pass(5), vec![105]),
        ("edges", vec![3, 0, 0, 0], pass(2), vec![2]),
        ("tail", vec![0], pass(4), vec![]),
        ("invalidate", vec![1, 0, 0], pass(1), vec![]),
        ("invalidate", vec![1, 0, 1], bounds(), vec![]),
        ("invalidate", vec![1, 1, 0], bounds(), vec![]),
        ("tail", vec![2], pass(0), vec![]),
        ("tail", vec![3], pass(19), vec![]),
        ("tail", vec![u64::MAX], pass(19), vec![]),
    ] {
        let function = names[name];
        let reference = eval::run(checked, function, &args, 1_000_000);
        assert_eq!(reference.outcome, expected, "{name} {args:?}");
        assert_eq!(reference.trace, trace, "{name} {args:?}");
        for limit in [1_000_000, 0] {
            cases.push(Case {
                function,
                args: args.clone(),
                limit,
                injection: None,
            });
        }
    }
    for budget in 0..=32 {
        cases.push(Case {
            function: names["metered"],
            args: vec![budget],
            limit: 1_000_000,
            injection: None,
        });
    }
    for case in &cases {
        let want = eval::run(checked, case.function, &case.args, case.limit);
        let got = eval::run(&planned, case.function, &case.args, case.limit);
        same_report("planned cursor", &got, &want);
        assert_eq!(got.steps, want.steps);
        assert_eq!(got.step_floor, want.step_floor);
        assert_eq!(got.step_refusal, want.step_refusal);
    }
    let layouts = hirsel_core_layout::compute(&planned.types).unwrap();
    let target = native_target();
    let sites = source::module_sites(checked);
    let bindings = hirsel_core_program_tests::site_bindings(checked, &sites, target);
    let cranelift = hirsel_cranelift::core::emit_object_for_test(
        &planned,
        &layouts,
        &hirsel_cranelift::core::Options {
            target: target.triple(),
            codegen: hirsel_core_ids::CodegenProfile::Speed,
            debug_lines: false,
        },
        hirsel_core_ids::ContentHash::of_bytes(b"frozen cursor"),
    )
    .unwrap()
    .bytes;
    for (mode, object, bindings) in [
        (Optimization::None, Some(cranelift), bindings.as_str()),
        (Optimization::Speed, None, ""),
    ] {
        let native = execute_object(&planned, &cases, bindings, "", mode, object);
        check_native_reports(checked, &sites, &cases, native, true);
    }
}

#[test]
fn lazy_failure_expressions() {
    let source = include_str!("../../../../core/front/cases/body/lazy-failure-expressions.hirsel");
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let cases: Vec<_> = source
        .lines()
        .filter_map(|line| line.strip_prefix("// expect: run "))
        .map(|run| front_case(&program, &names, run))
        .collect();
    assert_eq!(cases.len(), 11);
    agree_cases(&program, &cases, true);
}

#[test]
fn record_move_update() {
    let path =
        hirsel_core_program_tests::repo().join("core/front/cases/own/record-move-update.hirsel");
    let source = std::fs::read_to_string(path).unwrap();
    let (module, names) = hirsel_core_program_tests::SourceProgram::lower(&source, Some("main"));
    let cases: Vec<_> = source
        .lines()
        .filter_map(|line| line.strip_prefix("// expect: run "))
        .map(|run| front_case(&module, &names, run))
        .collect();
    assert_eq!(cases.len(), 8);
    agree_cases(&module, &cases, true);
}
