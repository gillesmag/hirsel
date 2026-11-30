fn sample_runs(m: &c::Module, text: &str) -> Vec<(FuncId, Vec<u64>)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim().strip_prefix("; run: f")?;
            let (id, rest) = line.split_once('(').unwrap();
            let f = FuncId(id.parse().unwrap());
            let args = rest.split_once(')').unwrap().0;
            let s = &m.signatures[m.functions[f.index()].signature.index()];
            let args = if args.trim().is_empty() {
                vec![]
            } else {
                s.params
                    .iter()
                    .zip(args.split(','))
                    .map(|(p, a)| {
                        let Param::Value(t) = p else { panic!() };
                        eval::scalar(*t, a.trim())
                    })
                    .collect()
            };
            Some((f, args))
        })
        .collect()
}

/// Run each hand-derived sample row, its explicit limits, and both refusal
/// injection modes at every admission, using the same oracle on either ISA.
fn check_sample_with_refusals(source: &str, optimize: bool) {
    let module = text::parse(source).unwrap();
    run_sample_with_refusals(&module, source, optimize);
}
fn run_sample_with_refusals(input: &impl NativeInput, source: &str, optimize: bool) {
    let module = input.module();
    let mut runs: Vec<_> = sample_runs(module, source)
        .into_iter()
        .map(|run| (run, 1_000_000))
        .collect();
    let mut refusals = Vec::new();
    for line in source
        .lines()
        .filter_map(|line| line.trim().strip_prefix("; run limit "))
    {
        let (header, call) = line.split_once(": ").unwrap();
        let mut words = header.split_whitespace();
        let limit: u64 = words.next().unwrap().parse().unwrap();
        if words.next() == Some("refuse") {
            let n = words.next().unwrap();
            let later = n.ends_with('+');
            let n = n.trim_end_matches('+').parse().unwrap();
            let run = sample_runs(module, &format!("; run: {call}"))
                .into_iter()
                .next()
                .unwrap();
            refusals.push((run, limit, (n, later)));
        } else {
            runs.extend(
                sample_runs(module, &format!("; run: {call}"))
                    .into_iter()
                    .map(|run| (run, limit)),
            );
        }
    }
    let mut native = Vec::new();
    for (run, limit) in &runs {
        native.push(NativeCase {
            function: run.0,
            args: &run.1,
            limit: *limit,
            injection: None,
            report: None,
        });
        let baseline = eval::run(module, run.0, &run.1, *limit);
        for n in 1..=baseline.admissions {
            for later in [false, true] {
                native.push(NativeCase {
                    function: run.0,
                    args: &run.1,
                    limit: *limit,
                    injection: Some((n, later)),
                    report: None,
                });
            }
        }
    }
    for (run, limit, injection) in &refusals {
        native.push(NativeCase {
            function: run.0,
            args: &run.1,
            limit: *limit,
            injection: Some(*injection),
            report: None,
        });
    }
    execute_cases(input, optimize, &native);
}
