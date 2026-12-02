use super::*;

#[test]
fn build_refuses_an_unreached_ill_typed_definition_as_check_does() {
    // Bug: `main` never reaches `f`, so the build walked past its LANG-11 refusal,
    // reported `accepted: true` and delivered an executable that `check` refuses.
    // docs/spec/cli.md: build exits as check does, and `accepted` covers every
    // checked definition. `true` is at line 2, column 21.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(
        root.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\npub fn f() -> u64 { true }\n",
    )
    .unwrap();
    for (action, code) in [("check", "CheckRefused"), ("build", "BuildRefused")] {
        let output = Command::new(hirsel_bin())
            .current_dir(&root)
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .args([action, ".", "--json"])
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(1),
            "{action}: {}",
            stderr(&output)
        );
        let document: Value = serde_json::from_slice(&output.stdout).unwrap();
        let result = &document["result"];
        assert_eq!(document["error"]["code"], code, "{action}");
        assert_eq!(result["accepted"], false, "{action}");
        assert_eq!(result["native"], Value::Null, "{action}");
        let [refusal] = result["diagnostics"].as_array().unwrap().as_slice() else {
            panic!("{action}: {result}")
        };
        assert_eq!(refusal["rule"], "LANG-11", "{action}");
        let site = &refusal["primary"];
        assert_eq!((&site["line"], &site["column"]), (&2.into(), &21.into()));
    }
}
