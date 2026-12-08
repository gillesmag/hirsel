use crate::request::Outcome;
use serde_json::{Value, json};

#[test]
fn show_settings_reports_compiler_selection_without_touching_inputs_or_stores() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let manifest = dir.join("hirsel.hcfg");
    let content = "deliberately invalid package manifest";
    std::fs::write(&manifest, content).unwrap();
    let store = dir.join("store");
    let packages = dir.join("packages");
    let run = |command: &str, extra: &[&str]| {
        let args = [
            command,
            dir.to_str().unwrap(),
            "--show-settings",
            "--json",
            "--store",
            store.to_str().unwrap(),
            "--package-store",
            packages.to_str().unwrap(),
            "--frozen",
        ];
        let (ran, captured) = hirsel_guard::output::capture(|| {
            super::run(
                hirsel_compiler_id::IDENTITY,
                args.into_iter()
                    .chain(extra.iter().copied())
                    .map(str::to_owned)
                    .collect(),
            )
        });
        assert!(matches!(ran.unwrap().unwrap(), Outcome::Exit(0)));
        assert!(captured.err.is_empty(), "{:?}", captured.err);
        let envelope: Value = serde_json::from_slice(&captured.out).unwrap();
        assert_eq!(envelope["outcome"]["effect"], "none");
        envelope["result"].clone()
    };
    let check = run("check", &[]);
    assert_eq!(check["directory"], json!(dir));
    assert_eq!(check["store"], json!(store));
    assert_eq!(check["package_store"], json!(packages));
    assert_eq!(check["locked"], true);
    assert_eq!(check["offline"], true);
    let mut build = run("build", &["--emit", "staticlib"]);
    assert_eq!(build["output_kind"], "staticlib");
    build["output_kind"] = json!("exe");
    assert_eq!(build, check);

    let changed = run(
        "build",
        &[
            "--target",
            "aarch64-unknown-linux-gnu",
            "--backend",
            "llvm",
            "--grant",
            "Clock",
            "--set",
            "build.workers=2",
        ],
    );
    assert_eq!(changed["target"], "aarch64-unknown-linux-gnu");
    assert_eq!(changed["engines"], json!(["llvm"]));
    assert_ne!(changed["grants"], check["grants"]);
    assert_eq!(changed["settings"]["workers"], 2);
    assert_eq!(
        run("test", &["--backend", "eval"])["engines"],
        json!(["eval"])
    );
    assert_eq!(run("run", &[])["profile"], "development");
    assert_eq!(std::fs::read_to_string(manifest).unwrap(), content);
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
}
