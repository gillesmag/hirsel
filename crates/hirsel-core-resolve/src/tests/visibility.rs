#[test]
fn visibility_opaque_construction_and_no_call_labels() {
    let (i, f) = fixture(&[
        (
            "lib",
            "fn hidden() -> u64 { 0 }\npub opaque type Secret { n: u64 }\npub fn visible(x: u64) -> u64 { x }",
        ),
        (
            "main",
            "fn f() { lib.hidden(); lib.Secret(n: 1); lib.visible(x: 1) }",
        ),
    ]);
    let r = run(&i, &f, 1, 0);
    assert_eq!(
        r.diagnostics
            .iter()
            .map(|d| d.rule.as_str())
            .collect::<Vec<_>>(),
        ["PROG-2", "PROG-2", "LANG-9"]
    );
    assert!(
        r.names
            .iter()
            .any(|r| r.target == Target::Definition(def(&i, f[0].0, "visible")))
    );
}
#[test]
fn package_visibility_in_merged_modules_precedes_ambiguity() {
    let (index, files) = packages(
        &[
            ("core", "ext", "pub fn base() {}"),
            ("provider", "ext", "pkg fn extra() {}"),
            ("provider", "ext", "fn private() {}\nfn pkg() { extra() }"),
            ("provider", "sibling", "fn read() { ext.extra() }"),
            ("other", "ext", "pub fn extra() {}"),
            ("app", "app", "fn read() { ext.extra() }"),
        ],
        Symbols::default(),
    );
    for (reader, item, owner) in [(2, 1, 1), (3, 0, 1), (5, 0, 4)] {
        let resolution = run(&index, &files, reader, item);
        assert!(
            resolution.diagnostics.is_empty(),
            "{:?}",
            resolution.diagnostics
        );
        assert!(
            resolution
                .names
                .iter()
                .any(|usage| usage.target
                    == Target::Definition(def(&index, files[owner].0, "extra")))
        );
    }
}
