use crate::command::{PackageLaw, request};
use crate::runtime::env_record_runtime;
use std::path::{Path, PathBuf};

#[test]
fn law_observation_preserves_native_observations() {
    let law = PackageLaw::property_example();
    PackageLaw::pass(law.run(&["lock", "app"]));
    let observations = |flags: &[&str]| {
        let mut args = vec!["test", "app", "--json", "--rerun"];
        args.extend_from_slice(flags);
        let (status, stdout, stderr) = law.run(&args);
        assert_eq!(status, Some(1), "{stdout}\n{stderr}");
        let mut json = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
        // `--laws` adds its own report and columns; the rest is the native run's.
        if !flags.is_empty() {
            assert!(json.as_object_mut().unwrap().remove("reach").is_some());
        }
        let rows = json["tests"].as_array_mut().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows.iter().filter(|r| r["passed"] == true).count(), 3);
        for row in rows {
            let row = row.as_object_mut().unwrap();
            row.remove("wall_ms");
            if !flags.is_empty() {
                assert_eq!(row.remove("laws").unwrap().as_array().unwrap().len(), 1);
                row.remove("law_strength");
                assert!(row.remove("reach").is_some());
                // The law harness links `--laws` against the recording runtime, and a
                // repro line repeats the typed `--runtime`; every other word must match.
                if let Some(repro) = row.get_mut("repro") {
                    let record = env_record_runtime().display().to_string();
                    let plain = crate::support::workspace()
                        .join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap())
                        .canonicalize()
                        .unwrap()
                        .display()
                        .to_string();
                    let line = repro.as_str().unwrap();
                    assert!(line.contains(&record), "{line}");
                    *repro = line.replace(&record, &plain).into();
                }
            }
        }
        (json, stderr)
    };
    assert_eq!(observations(&[]), observations(&["--laws"]));
}

#[test]
fn foreign_source_replay_refuses_before_reading_tape() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let write = |name, text| std::fs::write(dir.path().join(name), text).unwrap();
    write(
        "hirsel.hcfg",
        r#"pkg_v1.Package(
    name: "local/app",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main"), ("native.hirsel", "native")],
    dependencies: [],
    foreign: Some([("native", Native(symbols: "hfl_", archives: []))]),
)
"#,
    );
    write(
        "main.hirsel",
        r#"
pub opaque type Law {}
fn enter(f: Foreign[Law]) {
    native.zed(f)
    native.alpha(f)
}
pub fn main(f: Foreign[Law]) -> Result[(), Exit] {
    enter(f)
    Ok(())
}
@test
fn touches(f: Foreign[Law]) -> Result[(), ()] {
    enter(f)
    Ok(())
}
"#,
    );
    write(
        "native.hirsel",
        "pub fn zed(f: Foreign[main.Law])\npub fn alpha(f: Foreign[main.Law])\n",
    );
    let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap());
    let runtime = env_record_runtime();
    let run = |command: &str, args: &[&str]| {
        let mut argv = command
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        argv.push(dir.path().display().to_string());
        argv.extend([
            "--runtime".into(),
            runtime.display().to_string(),
            "--cc".into(),
            llvm.join("bin/clang").display().to_string(),
            "--libraries".into(),
            root.join("core").display().to_string(),
            "--source-core".into(),
            "--source-std".into(),
            "--store".into(),
            dir.path().join("cache").display().to_string(),
        ]);
        argv.extend(args.iter().map(|s| (*s).to_owned()));
        request(&argv, dir.path())
    };
    let expected_main = "FFI-8: a recording build cannot reach foreign code: local/app@1/main/main reaches local/app@1/native/alpha";
    let (code, _, error) = run("tape replay", &["--tape", "missing.tape"]);
    assert_eq!(code, Some(2), "{error}");
    let expected_replay = format!("replay: refused: {expected_main}");
    let mut lines = error
        .lines()
        .filter(|line| !line.starts_with("hirsel: created hirsel.lock"));
    assert!(
        lines
            .next()
            .unwrap()
            .starts_with("local/app@1/main.hirsel:5:"),
        "{error}"
    );
    assert_eq!(lines.collect::<Vec<_>>(), [expected_replay], "{error}");
    let (code, _, error) = run("build", &["--set", "build.recording=true"]);
    assert_eq!(code, Some(2), "{error}");
    assert!(
        error
            .lines()
            .any(|line| line == format!("refused: {expected_main}")),
        "{error}"
    );
    let (code, output, error) = run("test", &["--replay", "--set", "tests.root_limit=67108864"]);
    assert_eq!(code, Some(1), "{output}\n{error}");
    assert!(output.lines().any(|line| line.ends_with("refused: FFI-8: a recording build cannot reach foreign code: local/app@1/main/touches reaches local/app@1/native/alpha")), "{output}\n{error}");
    assert!(!dir.path().join("program").exists());
}

#[test]
fn unwrap_payload_provenance_on_both_engines_and_sealed_replay() {
    let law = PackageLaw::new();
    let mut source =
        std::fs::read_to_string(law.libraries.join("core/tests/provide.hirsel")).unwrap();
    source.push_str(r#"
@test
fn unwrap_custody(host_key: Secret) -> Result[(), ()] {
    assert(wrap_round_trip() && unwrap_tampered() && unwrap_widened_denied() && kek_without_wrap_denied())
    let known = kek(string.from("wrap"))
    let mut stored: Bytes = list.with_capacity(128)
    let _ = result.unwrap(secret.wrap(host_key, known, mut stored))
    assert(stored[0] == 2u8)
    let mut private_blob: Bytes = list.with_capacity(128)
    let _ = result.unwrap(secret.wrap(host_key, host_key, mut private_blob))
    assert(private_blob[0] == 3u8)
    let mut forged: Bytes = list.with_capacity(128)
    list.append(mut forged, stored)
    let _ = list.set(mut forged, 0, 3u8)
    let Error(Tampered) = secret.unwrap(host_key, forged, "wrap") else { return Error(()) }
    for _i in 0u64 .. 2 {
        let restored = result.unwrap(secret.unwrap(host_key, stored, "wrap"))
        let private = result.unwrap(secret.unwrap(host_key, private_blob, "wrap"))
        let mut probe: Bytes = list.with_capacity(128)
        let Error(Denied) = secret.wrap(restored, private, mut probe) else { return Error(()) }
        let Error(Denied) = secret.wrap(known, private, mut probe) else { return Error(()) }
        let mut chained: Bytes = list.with_capacity(128)
        let _ = result.unwrap(secret.wrap(restored, known, mut chained))
        let chained_out = result.unwrap(secret.unwrap(restored, chained, "wrap"))
        let mut empty: Bytes = list.with_capacity(128)
        let Error(Denied) = secret.wrap(chained_out, host_key, mut empty) else { return Error(()) }
        let _ = result.unwrap(secret.wrap(known, restored, mut probe))
        let again = result.unwrap(secret.unwrap(known, probe, "wrap"))
        let Error(Denied) = secret.wrap(again, host_key, mut empty) else { return Error(()) }
        assert(list.len(empty) == 0)
    }
    Ok(())
}
"#);
    law.write("wrapping-key", [0x53; 32]);
    let key_path = law.path("wrapping-key");
    law.app(
        "app",
        &format!(
            "dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [Secret(parameter: \"host_key\", source: File({:?}), policy: \"wrap\")], runs: [])),",
            key_path.to_str().unwrap()
        ),
    );
    law.write("app/main.hirsel", source);
    let live = crate::support::workspace()
        .join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap())
        .canonicalize()
        .unwrap();
    for backend in ["cranelift", "llvm"] {
        for replay in [false, true] {
            let runtime = if replay {
                env_record_runtime()
            } else {
                live.clone()
            };
            let mut args = vec![
                "test",
                "app",
                "--backend",
                backend,
                "--exact",
                "local/app@1/main/unwrap_custody",
                "--rerun",
                "--json",
                "--libraries",
                law.libraries.to_str().unwrap(),
                "--source-core",
                "--runtime",
                runtime.to_str().unwrap(),
            ];
            if replay {
                args.extend(["--replay", "--expect-verdict", "Sealed"]);
            }
            let args = args.into_iter().map(str::to_string).collect::<Vec<_>>();
            let json = PackageLaw::pass(request(&args, law.dir.path()));
            let report = serde_json::from_str::<serde_json::Value>(&json).unwrap()["result"].take();
            let tests = report["tests"].as_array().unwrap();
            assert_eq!(tests.len(), 1, "{backend} replay={replay}: {report}");
            assert_eq!(tests[0]["source"], "executed", "{report}");
            assert_eq!(tests[0]["passed"], true, "{report}");
        }
    }
}
