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
