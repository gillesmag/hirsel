// D2-01: Shared compiler-store concurrent publication race across real CLI processes.

/// Law (D2-01): Two real CLI processes compiling divergent worktrees with the
/// same package and definition names (`17` vs `29`) against one shared store
/// keep their own bodies, emitted executables, and test verdicts when pack
/// publication overlaps in either release order, while an open reader holds
/// the previous pack generation and fresh CLIs subsequently reopen the warm
/// store.
#[test]
#[ignore = "explicit native integration target"]
fn cli_shared_compiler_store_concurrent_publication_race() {
    use crate::store::hpack;
    use hirsel_native_fixtures::process::{CHILD_MARK, tape_request_command, tape_request_output};
    use std::time::{Duration, Instant};

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let runtime = root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap());
    let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap());

    let project_source = |literal: u8| {
        format!(
            r#"
fn value() -> u8 {{ {literal}u8 }}
fn label(v: u8) -> String {{ if v == 17u8 {{ "17" }} else if v == 29u8 {{ "29" }} else {{ "other" }} }}
pub fn main(out: Stdout) -> Result[(), Exit] waits {{
    result.unwrap(stdout.write(out, label(value())))
    Ok(())
}}
@test
fn checks_value(out: Stdout) -> Result[(), ()] waits {{
    let v = value()
    result.unwrap(stdout.write(out, label(v)))
    if v == 17u8 {{ Ok(()) }} else {{ Error(()) }}
}}
"#
        )
    };

    let make_project = |slot: &str, literal: u8| {
        let app = dir.path().join(slot).join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("main.hirsel"), project_source(literal)).unwrap();
        app
    };
    let app_a = make_project("root_a", 17);
    let app_b = make_project("root_b", 29);
    let app_seed = make_project("root_seed", 5);

    let cli_command = |cmd: &str, app: &Path, store: &Path, extra: &[&str]| {
        let mut args = vec![
            cmd.to_owned(),
            app.display().to_string(),
            "--libraries".into(),
            root.join("core").display().to_string(),
            "--source-core".into(),
            "--store".into(),
            store.display().to_string(),
        ];
        if cmd != "check" {
            args.extend([
                "--runtime".into(),
                runtime.display().to_string(),
                "--cc".into(),
                llvm.join("bin/clang").display().to_string(),
            ]);
        }
        args.extend(extra.iter().map(|s| (*s).to_owned()));
        let mut command = tape_request_command(&args, dir.path());
        command
            .env("XDG_CACHE_HOME", store.with_extension("xdg-cache"))
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("HIRSEL_HOST_PID")
            .env_remove("HIRSEL_CONTROL_FD")
            .env_remove("HIRSEL_SCRATCH");
        command
    };

    let after_mark = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        let at = text.find(CHILD_MARK).expect("request child started") + CHILD_MARK.len();
        text[at..].to_owned()
    };

    let assert_clean_stderr = |label: &str, err: &str| {
        assert!(
            !err.contains("damaged") && !err.contains("corrupt") && !err.contains("repair"),
            "{label} reported store damage or repair: {err}"
        );
    };

    let parse_test_json = |label: &str, out: &str, err: &str| -> serde_json::Value {
        let doc: serde_json::Value = serde_json::from_str(out)
            .unwrap_or_else(|e| panic!("{label}: invalid test JSON ({e}): {out}\n{err}"));
        doc.get("result").cloned().unwrap_or(doc)
    };

    let assert_test_verdict = |label: &str,
                               code: Option<i32>,
                               out: &str,
                               err: &str,
                               expect_pass: bool,
                               expect_stdout: &str,
                               require_fresh_exec: bool| {
        assert_clean_stderr(label, err);
        assert_eq!(
            code,
            Some(if expect_pass { 0 } else { 1 }),
            "{label}: unexpected exit code\nstdout:\n{out}\nstderr:\n{err}"
        );
        let report = parse_test_json(label, out, err);
        let tests = report["tests"]
            .as_array()
            .unwrap_or_else(|| panic!("{label}: missing tests array: {report}"));
        assert_eq!(tests.len(), 1, "{label}: expected one test body: {report}");
        let row = &tests[0];
        assert_eq!(
            row["definition"].as_str(),
            Some("local/app@1/main/checks_value"),
            "{label}: {row}"
        );
        assert_eq!(row["passed"].as_bool(), Some(expect_pass), "{label}: {row}");
        if require_fresh_exec {
            assert_ne!(
                row.get("cached").and_then(|v| v.as_bool()),
                Some(true),
                "{label}: expected executed body, got cached: {row}"
            );
        }
        assert_eq!(
            row["stdout"].as_str(),
            Some(expect_stdout),
            "{label}: {row}"
        );
    };

    let build_and_run_binary = |label: &str, app: &Path, store: &Path, out_bin: &Path| -> Vec<u8> {
        let (code, out, err) = tape_request_output(cli_command(
            "build",
            app,
            store,
            &[
                "--grant",
                "Stdout",
                "--output",
                &out_bin.display().to_string(),
            ],
        ));
        assert_clean_stderr(label, &err);
        assert_eq!(code, Some(0), "{label} build failed:\n{out}\n{err}");
        std::fs::read(out_bin).unwrap()
    };

    let run_binary_stdout = |bin: &Path| -> String {
        let out = Command::new(bin).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "built binary {} failed: {:?}",
            bin.display(),
            out
        );
        String::from_utf8(out.stdout).unwrap()
    };

    // Independent cold controls establish A passes ("17") and B fails ("29"),
    // with distinct built binaries.
    let cold_a = dir.path().join("cold-store-a");
    let cold_b = dir.path().join("cold-store-b");
    let cold_bin_a = dir.path().join("cold-a-bin");
    let cold_bin_b = dir.path().join("cold-b-bin");
    let cold_bytes_a = build_and_run_binary("cold-a", &app_a, &cold_a, &cold_bin_a);
    let cold_bytes_b = build_and_run_binary("cold-b", &app_b, &cold_b, &cold_bin_b);
    assert_eq!(run_binary_stdout(&cold_bin_a), "17");
    assert_eq!(run_binary_stdout(&cold_bin_b), "29");
    assert_ne!(
        cold_bytes_a, cold_bytes_b,
        "divergent bodies must emit distinct binaries"
    );

    let test_extra = [
        "--json",
        "--grant",
        "Stdout",
        "--set",
        "tests.root_limit=1048576",
        "-j",
        "1",
    ];
    let (code, out, err) = tape_request_output(cli_command("test", &app_a, &cold_a, &test_extra));
    assert_test_verdict("cold-a-test", code, &out, &err, true, "17", true);
    let (code, out, err) = tape_request_output(cli_command("test", &app_b, &cold_b, &test_extra));
    assert_test_verdict("cold-b-test", code, &out, &err, false, "29", true);

    let wait_for_file = |path: &Path, who: &str| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !path.exists() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {who} to reach pack publication barrier ({})",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };

    let assert_packs_intact = |store: &Path| {
        let packs_root = store.join("packs");
        let key = hpack::Key::user().unwrap();
        let tmp_dir = packs_root.join("tmp");
        if tmp_dir.is_dir() {
            let leftover: Vec<_> = std::fs::read_dir(&tmp_dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.path().extension().is_some_and(|ext| ext == "hpack"))
                .collect();
            assert!(
                leftover.is_empty(),
                "leftover staged packs in tmp: {leftover:?}"
            );
        }
        let mut pack_count = 0usize;
        for entry in std::fs::read_dir(&packs_root).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if !name.to_str().is_some_and(|s| s.starts_with('g')) {
                continue;
            }
            for pack_entry in std::fs::read_dir(entry.path()).unwrap() {
                let path = pack_entry.unwrap().path();
                if path.extension().is_some_and(|ext| ext == "hpack") {
                    let file = hpack::open(&path).unwrap();
                    let pack = hpack::Pack::open(&file, &path, &key)
                        .unwrap()
                        .expect("published pack must authenticate cleanly");
                    assert!(
                        pack.well_formed(),
                        "published pack {} is truncated or malformed",
                        path.display()
                    );
                    pack_count += 1;
                }
            }
        }
        assert!(
            pack_count >= 2,
            "expected published packs in shared store, found {pack_count}"
        );
    };

    // Exercise both publication release orders against fresh shared stores.
    for (arm, a_first) in [("a-then-b", true), ("b-then-a", false)] {
        let shared = dir.path().join(format!("shared-{arm}"));
        let packs_dir = shared.join("packs");

        // Seed g0 with a neutral third body so both A and B read an existing
        // generation and still must publish their own divergent bodies.
        let (seed_code, seed_out, seed_err) =
            tape_request_output(cli_command("check", &app_seed, &shared, &["--json"]));
        assert_clean_stderr(&format!("{arm}-seed"), &seed_err);
        assert_eq!(
            seed_code,
            Some(0),
            "{arm}-seed failed:\n{seed_out}\n{seed_err}"
        );

        // Hold an open reader on the seeded pack generation across both publications.
        let old_reader = Store::cas(&shared).unwrap();
        let seeded_records = old_reader.record_keys().unwrap();
        assert!(
            !seeded_records.is_empty(),
            "{arm}: seeded store must contain records"
        );

        let ready_a = dir.path().join(format!("{arm}-a.ready"));
        let release_a = dir.path().join(format!("{arm}-a.release"));
        let ready_b = dir.path().join(format!("{arm}-b.ready"));
        let release_b = dir.path().join(format!("{arm}-b.release"));

        let mut cmd_a = cli_command("test", &app_a, &shared, &test_extra);
        cmd_a
            .env("HIRSEL_TEST_PACK_PUBLISH_STORE", &packs_dir)
            .env("HIRSEL_TEST_PACK_PUBLISH_READY", &ready_a)
            .env("HIRSEL_TEST_PACK_PUBLISH_RELEASE", &release_a)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mut cmd_b = cli_command("test", &app_b, &shared, &test_extra);
        cmd_b
            .env("HIRSEL_TEST_PACK_PUBLISH_STORE", &packs_dir)
            .env("HIRSEL_TEST_PACK_PUBLISH_READY", &ready_b)
            .env("HIRSEL_TEST_PACK_PUBLISH_RELEASE", &release_b)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let child_a = cmd_a.spawn().unwrap();
        let child_b = cmd_b.spawn().unwrap();

        // Both real CLI processes must reach pack publication simultaneously.
        wait_for_file(&ready_a, &format!("{arm}:A"));
        wait_for_file(&ready_b, &format!("{arm}:B"));

        let (out_a, out_b) = if a_first {
            std::fs::write(&release_a, b"go\n").unwrap();
            let out_a = child_a.wait_with_output().unwrap();
            assert!(!old_reader.record_keys().unwrap().is_empty());
            std::fs::write(&release_b, b"go\n").unwrap();
            let out_b = child_b.wait_with_output().unwrap();
            (out_a, out_b)
        } else {
            std::fs::write(&release_b, b"go\n").unwrap();
            let out_b = child_b.wait_with_output().unwrap();
            assert!(!old_reader.record_keys().unwrap().is_empty());
            std::fs::write(&release_a, b"go\n").unwrap();
            let out_a = child_a.wait_with_output().unwrap();
            (out_a, out_b)
        };
        drop(old_reader);

        assert_test_verdict(
            &format!("{arm}-race-a"),
            out_a.status.code(),
            &after_mark(&out_a.stdout),
            &after_mark(&out_a.stderr),
            true,
            "17",
            true,
        );
        assert_test_verdict(
            &format!("{arm}-race-b"),
            out_b.status.code(),
            &after_mark(&out_b.stdout),
            &after_mark(&out_b.stderr),
            false,
            "29",
            true,
        );
        assert_packs_intact(&shared);

        // Fresh third CLIs reopen the warm shared store for check, build, run, and test.
        for (name, app, expect_pass, expect_out, cold_bytes) in [
            ("a", &app_a, true, "17", &cold_bytes_a),
            ("b", &app_b, false, "29", &cold_bytes_b),
        ] {
            let tag = format!("{arm}-warm-{name}");
            let (code, out, err) =
                tape_request_output(cli_command("check", app, &shared, &["--json"]));
            assert_clean_stderr(&format!("{tag}-check"), &err);
            assert_eq!(code, Some(0), "{tag}-check failed:\n{out}\n{err}");
            let check_doc: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(
                check_doc["result"]["accepted"].as_bool(),
                Some(true),
                "{tag}-check: {check_doc}"
            );

            let warm_bin = dir.path().join(format!("{tag}-bin"));
            let warm_bytes = build_and_run_binary(&format!("{tag}-build"), app, &shared, &warm_bin);
            assert_eq!(run_binary_stdout(&warm_bin), expect_out, "{tag}-bin stdout");
            assert!(
                warm_bytes == *cold_bytes,
                "{tag}-build emitted bytes differ from cold private-store control"
            );

            let (run_code, run_out, run_err) =
                tape_request_output(cli_command("run", app, &shared, &["--grant", "Stdout"]));
            assert_clean_stderr(&format!("{tag}-run"), &run_err);
            assert_eq!(run_code, Some(0), "{tag}-run failed:\n{run_out}\n{run_err}");
            assert_eq!(run_out, expect_out, "{tag}-run stdout");

            let (test_code, test_out, test_err) =
                tape_request_output(cli_command("test", app, &shared, &test_extra));
            assert_test_verdict(
                &format!("{tag}-test"),
                test_code,
                &test_out,
                &test_err,
                expect_pass,
                expect_out,
                false,
            );
        }
        assert_packs_intact(&shared);
    }
}
