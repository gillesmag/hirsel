// The report describes implication before native specialization. Count each
// guard once. Carry predicates are components of the word bounds checks.
type SpanSites = std::collections::BTreeMap<String, Vec<(&'static str, bool)>>;

fn span_sites(m: &c::Module, roots: &[FuncId], sites: &mut SpanSites) {
    residue::report(m, roots, |row| {
        let f = &m.functions[row.function.index()];
        let name = &m.instances[f.instance.index()].definition.0.name;
        if matches!(
            name.as_str(),
            "word"
                | "header"
                | "guarded"
                | "four"
                | "single"
                | "via_private"
                | "private_read"
                | "via_public"
                | "public_read"
        ) {
            let b = f.body.as_ref().unwrap();
            let kind = match row.kind {
                "guard" => {
                    let Terminator::Branch { yes, no, .. } = b.terminators[row.block] else {
                        unreachable!()
                    };
                    assert!([yes, no].iter().any(|e| matches!(
                        b.terminators[b.edges[e.index()].target.index()],
                        Terminator::Raise {
                            cause: RaiseCause::Bounds,
                            ..
                        }
                    )));
                    "bounds"
                }
                "arithmetic" => "overflow",
                "checked-arithmetic" => "carry",
                _ => return Ok::<_, ()>(()),
            };
            sites
                .entry(name.clone())
                .or_default()
                .push((kind, row.proven));
        }
        Ok(())
    })
    .unwrap();
}

fn prepare_spans(
    program: &SourceProgram,
    roots: &[FuncId],
) -> (Vec<c::Module>, c::Module, SpanSites, SpanSites) {
    use c::extent::{ViewContracts, share_slots, specialize_view_unit};
    let mut dev = program.modules.clone();
    let mut release = (**program).clone();
    let contracts = ViewContracts::resolve(release.clone()).unwrap();
    let mut open_sites = SpanSites::new();
    for unit in &mut dev {
        let imports = contracts.imports(unit, &unit.link_symbols());
        let recipes = hirsel_core_layout::compute(&unit.types).unwrap();
        specialize_view_unit(unit, &recipes, &imports, None);
        for body in unit.functions.iter_mut().filter_map(|f| f.body.as_mut()) {
            share_slots(body, &unit.signatures);
        }
        // report takes a root set. Every separately linkable function is open.
        let all: Vec<_> = (0..unit.functions.len())
            .map(|i| FuncId(i as u32))
            .collect();
        span_sites(unit, &all, &mut open_sites);
        residue::specialize_unit(unit, &imports);
    }
    let mut closed_sites = SpanSites::new();
    span_sites(&release, roots, &mut closed_sites);
    residue::specialize(&mut release, Some(roots));
    (dev, release, open_sites, closed_sites)
}

#[test]
fn span_residue_baseline_and_replay() {
    let (program, names) = SourceProgram::lower(spans::SOURCE, None);
    let probe = names["probe"];
    let roots = [probe, names["public_read"]];
    let (dev, release, open_sites, closed_sites) = prepare_spans(&program, &roots);

    let bounds = ("bounds", false);
    let overflow = ("overflow", false);
    let carry = ("carry", true);
    let inside = ("bounds", true);
    let safe = ("overflow", true);
    let expected = SpanSites::from([
        ("word".into(), vec![overflow, carry, inside, safe]),
        (
            "header".into(),
            vec![
                overflow, overflow, overflow, inside, inside, safe, carry, inside, safe, carry,
                inside, inside, carry, inside, safe, carry, inside,
            ],
        ),
        ("guarded".into(), vec![overflow, safe, safe, safe, safe]),
        (
            "four".into(),
            vec![
                bounds, safe, bounds, safe, bounds, safe, bounds, safe, safe, safe,
            ],
        ),
        ("single".into(), vec![overflow, inside, safe]),
        ("via_private".into(), vec![overflow, safe]),
        ("private_read".into(), vec![bounds]),
        ("via_public".into(), vec![overflow, safe]),
        ("public_read".into(), vec![bounds]),
    ]);
    assert_eq!(open_sites, expected, "separate units");
    assert_eq!(closed_sites, expected, "closed executable");
    for report in [&open_sites, &closed_sites] {
        let mut totals = [0; 2];
        for &(kind, proven) in report.values().flatten() {
            if kind != "carry" {
                totals[usize::from(proven)] += 1;
            }
        }
        assert_eq!(totals, [14, 26]);
    }
    // Implication and committed rewrites are separate properties. Count
    // residual overflow sites after the independent storage recheck.
    for (name, checked) in [
        ("word", 1),
        ("header", 3),
        ("guarded", 1),
        ("single", 1),
        ("products", 2),
        ("cycle", 0),
        ("count", 1),
    ] {
        let id = names[name].index();
        let original = program.functions[id].body.as_ref().unwrap();
        let unit_body = dev
            .iter()
            .find_map(|m| {
                m.functions.iter().find_map(|f| {
                    (m.instances[f.instance.index()].definition.0.name == name)
                        .then_some(f.body.as_ref())
                        .flatten()
                })
            })
            .unwrap();
        for b in [unit_body, release.functions[id].body.as_ref().unwrap()] {
            let steps = |body: &c::Body| {
                body.insts
                    .iter()
                    .filter(|i| matches!(i, Inst::Step { .. }))
                    .count()
            };
            assert_eq!(steps(b), steps(original), "{name} steps");
            if matches!(name, "word" | "header") {
                assert!(
                    !b.insts.iter().any(|i| matches!(
                        i,
                        Inst::Compare {
                            op: CompareOp::Le,
                            ..
                        }
                    )),
                    "{name} word guard"
                );
            }
            let remaining: Vec<_> = b
                .insts
                .iter()
                .filter(|i| {
                    matches!(
                        i,
                        Inst::Binary {
                            op: BinaryOp::Add | BinaryOp::Mul | BinaryOp::Sub,
                            ..
                        } | Inst::IntArith {
                            mode: ArithMode::Checked,
                            ..
                        }
                    )
                })
                .collect();
            assert_eq!(remaining.len(), checked, "{name} {remaining:?}");
        }
    }
    let checked_adds = |m: &c::Module| {
        m.functions[probe.index()]
            .body
            .as_ref()
            .unwrap()
            .insts
            .iter()
            .filter(|inst| {
                matches!(
                    inst,
                    Inst::Binary {
                        op: BinaryOp::Add,
                        ..
                    }
                )
            })
            .count()
    };
    assert!(checked_adds(&release) < checked_adds(&program));
    let mut replay = (*program).clone();
    residue::specialize(&mut replay, Some(&roots));
    assert_eq!(text::print(&release), text::print(&replay));
}

struct SpanEngine<'a> {
    program: &'a SourceProgram,
    units: &'a [c::Module],
    backend: Backend,
}

impl NativeInput for SpanEngine<'_> {
    fn module(&self) -> &c::Module {
        self.program
    }
    fn sites(&self) -> Vec<u64> {
        self.program.sites.clone()
    }
    fn object(&self, optimize: bool, debug: bool, observing: bool) -> Vec<u8> {
        let objects = self
            .units
            .iter()
            .enumerate()
            .map(|(i, m)| match self.backend {
                Backend::Cranelift => {
                    hirsel_cranelift::core::emit_object_for_test_observed(
                        m,
                        &hirsel_core_layout::compute(&m.types).unwrap(),
                        &Options {
                            target: NATIVE_TARGET,
                            codegen: hirsel_core_ids::CodegenProfile::Dev,
                            debug_lines: debug,
                        },
                        hirsel_core_ids::ContentHash::of_bytes(&i.to_le_bytes()),
                        observing,
                    )
                    .unwrap()
                    .bytes
                }
                Backend::Llvm => {
                    let ir = hirsel_llvm::core::emit_ir_for_test(m, NATIVE, observing, debug, None)
                        .unwrap();
                    verify_ir(&ir);
                    hirsel_llvm_lazy::compile_ir_for_target(&ir, optimize, NATIVE).unwrap()
                }
            })
            .collect::<Vec<_>>();
        combine(&objects, NATIVE)
    }
}

/// The native harness reads charge observation from the environment, so the
/// opposite mode runs in a child of this test binary. Observation changes the
/// emitted code and adds the peak reservation check, so both modes must pass
/// the same evaluator comparisons on their own.
const CHARGE_OBSERVATION: &str = "HIRSEL_TEST_CHARGE_OBSERVATION";
const SPAN_CHILD: &str = "HIRSEL_TEST_SPAN_OBSERVATION_CHILD";

#[test]
fn span_residue_native_parity() {
    if std::env::var_os(SPAN_CHILD).is_some() {
        span_parity();
        return;
    }
    let observing = std::env::var_os(CHARGE_OBSERVATION).is_some();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "span_residue_native_parity",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(SPAN_CHILD, "1");
    if observing {
        child.env_remove(CHARGE_OBSERVATION);
    } else {
        child.env(CHARGE_OBSERVATION, "1");
    }
    let child = child
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    span_parity();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    print!("{stdout}");
    assert!(
        output.status.success(),
        "observation={}: {:?}\n{stdout}{}",
        !observing,
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    // An exact filter that matches nothing also exits successfully.
    let cases = format!("native cases: {}", spans::CASES.len());
    assert_eq!(stdout.matches(&cases).count(), 2, "{stdout}");
    assert!(stdout.contains(" 1 passed;"), "{stdout}");
}

fn span_parity() {
    let started = std::time::Instant::now();
    let (program, names) = SourceProgram::lower(spans::SOURCE, None);
    let probe = names["probe"];
    let roots = [probe, names["public_read"]];
    let (dev, mut release, _, _) = prepare_spans(&program, &roots);
    let runs: Vec<_> = spans::CASES
        .iter()
        .map(|&(which, p, _)| (probe, vec![which, p]))
        .collect();
    for ((f, args), &(_, _, causes)) in runs.iter().zip(spans::CASES) {
        let want = eval::run_injected(&program, *f, args, 1_000_000, None);
        match &want.outcome {
            Outcome::Returned(values) => {
                assert_eq!(causes, "", "{args:?}");
                match args.as_slice() {
                    [3..=5, 0] => assert_eq!(values, &[32 ^ u64::from(b'0')]),
                    [14, 31] => assert_eq!(values, &[63]),
                    [15, 0] => assert_eq!(values, &[4]),
                    [18, stride] => assert_eq!(values, &[2 * stride]),
                    [19, stride] => assert_eq!(values, &[3 * stride]),
                    [21, 7] => assert_eq!(values, &[7]),
                    [21, _] | [22, u64::MAX] => assert_eq!(values, &[u64::MAX]),
                    [22, _] => assert_eq!(values, &[1]),
                    [23, n] => assert_eq!(values, &[n % 8]),
                    [24, 0] => assert_eq!(values, &[1]),
                    [24, 2] => assert_eq!(values, &[111203]),
                    [24, 4] => assert_eq!(values, &[11121314]),
                    [25, n @ 0..=3] => assert_eq!(values, &[1000 + n]),
                    [25, _] => assert_eq!(values, &[128]),
                    [26, 0] => assert_eq!(values, &[42]),
                    _ => {}
                }
            }
            Outcome::Failed(chain) => {
                assert_eq!(chain.join(","), causes, "{args:?}");
                assert_eq!(want.sites.len(), chain.len());
                assert!(want.sites.iter().all(Option::is_some));
            }
            Outcome::Stopped(s) => panic!("{args:?}: {s}"),
        }
        if args[0] == 9 {
            assert!(!want.trace.is_empty());
        }
        let got = eval::run_injected(&release, *f, args, 1_000_000, None);
        assert_eq!(
            (
                got.outcome,
                got.sites,
                got.trace,
                got.steps,
                got.used,
                got.admissions,
                got.peak_reserved
            ),
            (
                want.outcome,
                want.sites,
                want.trace,
                want.steps,
                want.used,
                want.admissions,
                want.peak_reserved
            ),
            "{args:?}"
        );
    }
    let recipes = hirsel_core_layout::compute(&release.types).unwrap();
    c::extent::specialize_view_results(&mut release, &recipes);
    for (backend, units, optimize) in [
        (Backend::Cranelift, dev.as_slice(), false),
        (Backend::Llvm, std::slice::from_ref(&release), true),
    ] {
        let engine = SpanEngine {
            program: &program,
            units,
            backend,
        };
        execute_reports_checked(
            &engine,
            &runs,
            optimize,
            1_000_000,
            None,
            None,
            NativeCheck::Differential,
        );
    }
    println!(
        "span parity observation={}: {:?}",
        std::env::var_os(CHARGE_OBSERVATION).is_some(),
        started.elapsed()
    );
}
