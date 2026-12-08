#[test]
fn dashed_names_suggest_valid_underscore_spellings() {
    let manifest = |name: &str, dependencies: &str| {
        format!(
            r#"pkg_v1.Package(name: "{name}", version: "1.0.0", min_hirsel: "0.4.4",
                charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [{dependencies}])"#
        )
    };
    let parse = |text: &str| {
        super::Manifest::parse_tolerant(text.as_bytes(), std::path::Path::new("hirsel.hcfg"))
    };
    for (name, dependencies, field, fixed) in [
        ("local/auth-reopen", "", "package.name", "local/auth_reopen"),
        (
            "my-registry.test/my-tenant/auth-reopen",
            "",
            "package.name",
            "my-registry.test/my-tenant/auth_reopen",
        ),
        (
            "local/demo",
            r#"("auth", Path(package: "local/auth-reopen", major: 1, path: "../auth", authority: []))"#,
            "dependencies.auth.package",
            "local/auth_reopen",
        ),
        (
            "local/demo",
            r#"("auth", Published(package: "my-registry.test/my-tenant/auth-reopen", major: 1, root: "unused", locator: Url("https://example.test/pkg.hpkg"), authority: []))"#,
            "dependencies.auth.package",
            "my-registry.test/my-tenant/auth_reopen",
        ),
        (
            "local/demo",
            r#"("auth-reopen", Path(package: "local/auth_reopen", major: 1, path: "../auth", authority: []))"#,
            "dependencies.auth-reopen",
            "auth_reopen",
        ),
        (
            "local/demo",
            r#"("auth_reopen", Toolchain(package: "auth-reopen", major: 1, authority: []))"#,
            "dependencies.auth_reopen.package",
            "auth_reopen",
        ),
    ] {
        let error = parse(&manifest(name, dependencies)).err().unwrap();
        assert!(error.contains(&format!("{field}:")), "{error}");
        assert!(error.contains("do not allow `-`"), "{error}");
        assert!(error.ends_with(&format!("use `{fixed}`")), "{error}");
    }
    let error = parse(&manifest("local/-auth", "")).err().unwrap();
    assert!(!error.contains("; use"), "{error}");
    assert!(parse(&manifest("my-registry.test/my-tenant/auth_reopen", "")).is_ok());

    let workspace = |identity| {
        format!(
            r#"pkg_v1.Workspace(members: [], selections: Some([
                ("{identity}", Selection(root: "unused", locator: Store))]))"#
        )
    };
    let error = parse(&workspace("my-registry.test/my-tenant/auth-reopen@1"))
        .err()
        .unwrap();
    assert!(error.contains("selections:"), "{error}");
    assert!(
        error.ends_with("use `my-registry.test/my-tenant/auth_reopen@1`"),
        "{error}"
    );
    let error = parse(&workspace("my-registry.test/my-tenant/auth-reopen@01"))
        .err()
        .unwrap();
    assert!(!error.contains("; use"), "{error}");
}

#[test]
fn manifest_parse_errors_show_path_line_column_and_suggestion() {
    let bad = br#"pkg_v1.Package(
name: "local/demo",
version: "0.1.0",
min_hirsel: "0.4.4",
charge: ChargeV1,
sources: [("main.hirsel", "main")],
depndencies: [],
)
"#;
    let err = super::Manifest::parse(bad, std::path::Path::new("demo/hirsel.hcfg"))
        .err()
        .unwrap();
    assert!(
        err.contains("demo/hirsel.hcfg:7:1: unknown field `depndencies`"),
        "{err}"
    );
    assert!(err.contains("did you mean `dependencies`?"), "{err}");
    assert!(err.contains("legal fields:"), "{err}");
    assert!(!err.contains("Invalid("), "{err}");
}
