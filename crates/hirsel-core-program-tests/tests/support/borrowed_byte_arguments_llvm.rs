#[test]
fn static_bytes_preserve_budget_law() {
    let source = include_str!("../../../../core/front/cases/rules/MEM-28-static-bytes.hirsel");
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let cases = [
        ("literal_refusal", vec![0], 1615, 32),
        ("refusal_after_handover", vec![0], 800, 32),
        ("refund_after_handover", vec![0], 90, 0),
        ("refund_after_handover", vec![1], 90, 0),
        ("empty_is_free", vec![], 0, 0),
        ("cloned_and_counted", vec![], 18, 0),
        ("static_and_clone", vec![32], 1, 0),
        ("static_and_clone", vec![0], 1, 0),
        ("inline_capacity", vec![], 311, 0),
    ];
    let runs = cases.each_ref().map(|(name, args, _, _)| Case {
        function: names[*name],
        args: args.clone(),
        limit: 4096,
        injection: None,
    });
    for (report, (name, args, expected, used)) in execute(&program, &runs).iter().zip(cases) {
        assert_eq!(
            report.outcome,
            eval::Outcome::Returned(vec![expected]),
            "{name}{args:?}"
        );
        assert_eq!(report.used, used, "{name}{args:?}");
    }
}

#[test]
fn borrowed_byte_arguments_need_no_heap() {
    let (program, runs) = borrowed_byte_arguments::fixture();
    let cases: Vec<_> = runs
        .iter()
        .map(|(function, args)| Case {
            function: *function,
            args: args.clone(),
            limit: 4096,
            injection: None,
        })
        .collect();
    let object = program.llvm_program(
        Target::X86_64Linux,
        false,
        false,
        &cases.iter().map(|case| case.function).collect::<Vec<_>>(),
    );
    eprintln!(
        "LLVM text: {} bytes",
        borrowed_byte_arguments::text_bytes(&object)
    );
    let reports = execute_object(&program, &cases, "", "", Optimization::Speed, Some(object));
    assert_eq!(reports.len(), cases.len());
    for ((name, args, ..), report) in borrowed_byte_arguments::CASES.iter().zip(&reports) {
        eprintln!(
            "LLVM {name}{args:?}: {:?}, {} admissions",
            report.outcome, report.admissions
        );
    }
    for ((name, args, value, count), report) in borrowed_byte_arguments::CASES.iter().zip(reports) {
        assert_eq!(
            report.outcome,
            eval::Outcome::Returned(vec![*value]),
            "{name}{args:?}"
        );
        assert_eq!(report.used, 0, "{name}{args:?}");
        assert_eq!(report.admissions, *count, "{name}{args:?}");
    }
}
