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

#[test]
fn lean_list_updates_write_back_and_return_the_removed_element() {
    let lean = extract_fixture(
        r#"
type Row { items: List[u64] }
type Removed { item: u64, row: Row }

fn clear_items(row: Row) -> Row {
    let mut next = clone(row)
    list.clear(mut next.items)
    take next
}

fn remove_item(row: Row, i: u64, offset: u64) -> Removed {
    let mut next = clone(row)
    let item = list.remove(mut next.items, i + offset)
    Removed(item: item, row: take next)
}
"#,
        &["clear_items", "remove_item"],
        true,
    );
    assert!(
        lean.contains("next := { next with items := Hirsel.list.clear next.items }"),
        "{lean}"
    );
    assert!(
        lean.contains(
            "let «list.removed» ← Hirsel.list.remove next.items (← Hirsel.checkedAdd i offset)\n  \
             next := { next with items := «list.removed».2 }\n  \
             let item := «list.removed».1"
        ),
        "{lean}"
    );
}

#[test]
fn lean_guard_failure_reaches_later_arms_in_statements_and_values() {
    let lean = extract_fixture(
        r#"
type Choice = A(u64) | B(u64) | Unset

fn guarded_stmt(x: Choice) -> u64 {
    let mut result = 0u64
    match x {
        B(b) => { result = b },
        A(a) if a == 1 => { result = 11u64 },
        A(a) if a == 2 => { return 22u64 },
        A(a) => { result = a },
        Unset => {},
    }
    result
}

fn guarded_value(x: Choice) -> u64 {
    let result = match x {
        A(a) | B(a) if a == 1 => 11u64,
        A(a) if a == 2 => 22u64,
        A(a) | B(a) => a,
        Unset => 0u64,
    }
    result
}

fn guarded_effect(x: Choice, offset: u64) -> u64 {
    let result = match x {
        B(b) => b,
        A(a) if a + offset == 1 => 11u64,
        A(a) if a == 2 => 22u64,
        A(a) => a,
        Unset => 0u64,
    }
    result
}
"#,
        &["guarded_stmt", "guarded_value", "guarded_effect"],
        false,
    );
    assert!(
        lean.contains("match _root_.Option.some «match.subject» with"),
        "{lean}"
    );
    assert!(
        lean.contains("| _root_.Option.some (Choice.B b) =>\n      let _ := b\n      return 0"),
        "{lean}"
    );
    assert!(
        lean.contains("if a == (1 : UInt64) then return 2\n    | _ => pure ()"),
        "{lean}"
    );
    assert!(
        lean.contains("| 3, Choice.A a =>\n    let _ := a\n    return (22 : UInt64)"),
        "{lean}"
    );
    assert!(
        lean.contains("| _root_.Option.some (Choice.A a) | _root_.Option.some (Choice.B a) =>"),
        "{lean}"
    );
    assert!(
        lean.contains(
            "| 1, Choice.A a | 1, Choice.B a =>\n      let _ := a\n      pure (11 : UInt64)"
        ),
        "{lean}"
    );
    assert!(
        lean.contains("| _, Choice.A a | _, Choice.B a => pure a"),
        "{lean}"
    );
    assert!(
        lean.contains("let «_match.arm» : _root_.Nat ← (do")
            && lean.contains("(← Hirsel.checkedAdd a offset)"),
        "{lean}"
    );
}

fn extract_fixture(source: &str, names: &[&str], with_std: bool) -> String {
    use hirsel_core_ids::PackageId;

    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("inputs.json");
    let mut inputs = hirsel_driver_fixtures::request_inputs(source, dir.path());
    if with_std {
        let root = super::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut libraries = hirsel_driver_fixtures::langarena_inputs(
            &root,
            &root.join("core/core"),
            &root.join("core/langarena"),
        );
        libraries.packages.pop();
        inputs.packages[0].dependencies = vec![PackageId::v1("core"), PackageId::v1("std")];
        libraries.packages.append(&mut inputs.packages);
        inputs = libraries;
    }
    std::fs::write(&manifest, serde_json::to_vec(&inputs).unwrap()).unwrap();
    let product = super::check(
        hirsel_compiler_id::IDENTITY,
        &manifest,
        &dir.path().join("store"),
    )
    .unwrap();
    let names = names
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    let extracted = super::extract(&product, "app@1/main", &names).unwrap();
    assert!(extracted.refusals.is_empty(), "{}", extracted.report);
    extracted.lean
}
