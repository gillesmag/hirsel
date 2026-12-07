use super::*;

#[test]
fn every_memory_sample_admission_refusal_matches_the_evaluator() {
    let mut executions = 0;
    // Each baseline contributes one run, plus a one-shot and persistent
    // refusal for every attempted admission. The two f5 index probes in
    // variants allocate nothing.
    for (source, runs, attempts) in [
        (
            include_str!("../../../../hirsel-core-ir/samples/admission.core"),
            11,
            27,
        ),
        (
            include_str!("../../../../hirsel-core-ir/samples/cleanup.core"),
            13,
            26,
        ),
        (
            include_str!("../../../../hirsel-core-ir/samples/counted.core"),
            3,
            6,
        ),
        (
            include_str!("../../../../hirsel-core-ir/samples/failure.core"),
            5,
            4,
        ),
        (
            include_str!("../../../../hirsel-core-ir/samples/variants.core"),
            9,
            10,
        ),
    ] {
        let module = text::parse(source).unwrap();
        wf::module(&module).unwrap();
        let mut cases = Vec::new();
        let baseline_cases = sample_cases(&module, source);
        assert_eq!(baseline_cases.len(), runs);
        for case in baseline_cases {
            let baseline = eval::run(&module, case.function, &case.args, case.limit);
            for nth in 1..=baseline.admissions {
                for later in [false, true] {
                    cases.push(Case {
                        function: case.function,
                        args: case.args.clone(),
                        limit: case.limit,
                        injection: Some((nth, later)),
                    });
                }
            }
            cases.push(case);
        }
        assert_eq!(cases.len(), runs + 2 * attempts);
        executions += cases.len();
        agree_cases(&module, &cases, true);
    }
    assert_eq!(executions, 187);
    println!("whole memory sample executions including every admission refusal: {executions}");
}

/// Bug: an engine that hands out a block or an inline-array slot without
/// zeroing it shows a dead value's words where nothing was written, so an
/// unwritten holder word reads as a wild pointer and its cleanup frees it.
#[test]
fn unwritten_holder_words_read_null_after_dirty_memory() {
    let source = include_str!("../../../../hirsel-core-ir/samples/zeroed.core");
    let module = text::parse(source).unwrap();
    wf::module(&module).unwrap();
    agree_cases(&module, &sample_cases(&module, source), true);
}
