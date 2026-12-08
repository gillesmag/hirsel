use super::*;

#[test]
fn build_root_budget_refusal_has_a_checked_manifest_edit() {
    use hirsel_envelope::{Applicability, BudgetAmount, RepairFact};
    hirsel_core_eval::validate::install();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(hirsel_pkg::package_dir::MANIFEST);
    let source = r#"pkg_v1.Package(
    name: "local/test",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
    build: Some(Build(root_limit: Some(33554432))),
    place: Some(Place(n_place: Some(67108864))),
)
"#;
    std::fs::write(&path, source).unwrap();
    let failure = place_root(
        "build",
        true,
        Some(33554432),
        Some(67108864),
        Some(directory.path()),
    )
    .unwrap_err();
    let diagnostic = &failure.diagnostics[0];
    assert_eq!(
        diagnostic.repair,
        Some(RepairFact::BudgetExceeded {
            knob: Some("build.root_limit".into()),
            amount: Some(BudgetAmount::Number(67108864)),
            limit: 33554432,
            unit: "bytes".into(),
        })
    );
    let [fix] = diagnostic.fixes.as_slice() else {
        panic!("{diagnostic:?}")
    };
    assert_eq!(fix.applicability, Applicability::Maybe);
    let [edit] = fix.edits.as_slice() else {
        panic!("{fix:?}")
    };
    assert_eq!(edit.module, path.display().to_string());
    assert_eq!(edit.old, "33554432");
    assert_eq!(edit.text, "67108864");
    assert_eq!((edit.line, edit.column), (Some(8), Some(40)));
    let resolved =
        hirsel_core_driver::diagnostics::apply::resolve(fix, |_| Ok(((), source.as_bytes())))
            .unwrap();
    let repaired =
        hirsel_core_driver::diagnostics::apply::splice(source.as_bytes(), &resolved[&()]);
    use hirsel_config_schema::{Config, Limits, pkg_v1};
    let package = pkg_v1::Package::read(&repaired, Limits::default()).unwrap();
    assert!(
        place_root(
            "build",
            true,
            package.build.unwrap().root_limit,
            package.place.unwrap().n_place,
            Some(directory.path())
        )
        .is_ok()
    );
}

#[test]
fn test_timeout_is_accepted_with_eval_and_mixed_backends() {
    for backend in ["eval", "eval,cranelift", "cranelift,eval"] {
        let flags = CompilerFlags::read(
            vec![
                Opt::TestBackend(backend.into()),
                Opt::TestTimeout("300".into()),
            ],
            "test",
        )
        .unwrap_or_else(|e| panic!("backend {backend} rejected --test-timeout: {e}"));
        assert_eq!(flags.test_timeout, Some(Duration::from_secs(300)));
    }
    let err = CompilerFlags::read(vec![Opt::TestBackend("eval".into()), Opt::Sim], "test")
        .err()
        .expect("eval must still refuse --sim");
    assert!(err.to_string().contains("--sim"), "{err}");
}
