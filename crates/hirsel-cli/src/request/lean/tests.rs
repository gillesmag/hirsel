#[test]
fn lean_diagnostic_names_the_file_and_noalloc_signature() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("inputs.json");
    let inputs =
        hirsel_driver_fixtures::request_inputs("// header\n@noalloc fn f() {}\n", dir.path());
    std::fs::write(&manifest, serde_json::to_vec(&inputs).unwrap()).unwrap();
    let output = dir.path().join("Proof.lean");
    let args = [
        "lean",
        "extract",
        "app@1/main",
        "--inputs",
        manifest.to_str().unwrap(),
        "--store",
        dir.path().join("store").to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
        "--",
        "f",
    ]
    .map(str::to_owned)
    .to_vec();
    let result = crate::request::dispatch::run(hirsel_compiler_id::IDENTITY, args);
    let reason = result
        .err()
        .expect("an attribute is invalid here")
        .to_string();
    assert!(reason.contains("main.hirsel:2:2-9: LANG-5"), "{reason}");
    assert!(reason.contains("fn f() noalloc {}"), "{reason}");
    assert!(!output.exists());
}

#[test]
fn lean_probe_batches_definitions_in_one_check() {
    use hirsel_cli_args::{Action, Invocation, parse};

    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("inputs.json");
    let store = dir.path().join("store");
    let source = "\
fn add(a: u64, b: u64) -> u64 {
    a + b
}

fn call_add(x: u64) -> u64 {
    add(x, 1u64)
}

fn bad_indirect(f: fn(u64) -> u64, x: u64) -> u64 {
    f(x)
}

fn bad_float(x: f64) -> f64 {
    x
}
";
    let inputs = hirsel_driver_fixtures::request_inputs(source, dir.path());
    std::fs::write(&manifest, serde_json::to_vec(&inputs).unwrap()).unwrap();

    let parse_lean = |args: &[&str]| {
        let Action::Invoke(Invocation::Lean(req)) =
            parse(args.iter().copied().map(str::to_owned)).unwrap()
        else {
            panic!("expected lean invocation for {args:?}");
        };
        req
    };

    let manifest_str = manifest.to_str().unwrap();
    let store_str = store.to_str().unwrap();

    // The old single-positional form and empty tails are rejected without running check().
    for bad in [
        &[
            "lean",
            "probe",
            "app@1/main/add",
            "--inputs",
            manifest_str,
            "--store",
            store_str,
        ][..],
        &[
            "lean",
            "probe",
            "--inputs",
            manifest_str,
            "--store",
            store_str,
        ][..],
        &[
            "lean",
            "probe",
            "--inputs",
            manifest_str,
            "--store",
            store_str,
            "--",
        ][..],
    ] {
        let mut checks = 0usize;
        let err = super::probe::run_request(parse_lean(bad), |_, _| {
            checks += 1;
            unreachable!("invalid lean probe invocation must not call check()")
        })
        .unwrap_err();
        assert_eq!(checks, 0, "{bad:?}");
        assert!(!err.is_empty(), "{bad:?}");
    }

    let defs = [
        "app@1/main/add",
        "app@1/main/call_add",
        "app@1/main/bad_indirect",
        "app@1/main/bad_float",
    ];
    let mut separate = String::new();
    for def in defs {
        let mut checks = 0usize;
        let out = super::probe::run_request(
            parse_lean(&[
                "lean",
                "probe",
                "--inputs",
                manifest_str,
                "--store",
                store_str,
                "--",
                def,
            ]),
            |inputs, store| {
                checks += 1;
                super::check(hirsel_compiler_id::IDENTITY, inputs, store)
            },
        )
        .unwrap();
        assert_eq!(checks, 1);
        separate.push_str(&out);
    }

    let mut batched_args = vec![
        "lean",
        "probe",
        "--inputs",
        manifest_str,
        "--store",
        store_str,
        "--",
    ];
    batched_args.extend(defs);
    let mut batched_checks = 0usize;
    let batched = super::probe::run_request(parse_lean(&batched_args), |inputs, store| {
        batched_checks += 1;
        super::check(hirsel_compiler_id::IDENTITY, inputs, store)
    })
    .unwrap();

    assert_eq!(batched_checks, 1, "batched probe must run check() once");
    assert_eq!(
        batched, separate,
        "batched probe output must match separate per-definition runs"
    );
    assert!(
        batched.contains("app@1/main/add: 0 refusals\n"),
        "{batched}"
    );
    assert!(
        batched.contains("app@1/main/call_add: 0 refusals\n"),
        "{batched}"
    );
    assert!(
        batched.contains("app@1/main/bad_indirect:") && batched.contains("indirect call"),
        "{batched}"
    );
    assert!(
        batched.contains("app@1/main/bad_float:") && batched.contains("no Lean type for `f64`"),
        "{batched}"
    );
}
