use hirsel_native_fixtures::PackageLaw;

const A: &str = "alpha.test/shared@0/checks/selected_one";
const B: &str = "alpha.test/shared@0/checks/selected_two";
const C: &str = "beta.test/shared@1/checks/selected_one";
const LEFT_CONTROL: &str = "alpha.test/shared@0/checks/control";
const RIGHT_CONTROL: &str = "beta.test/shared@1/checks/control";

#[test]
fn workspace_selectors_run_the_requested_bodies() {
    for multi in [false, true] {
        let law = PackageLaw::new();
        let left = if multi { "." } else { "left" };
        let mut members = vec![(left, "alpha.test/shared", "0.1.0")];
        if multi {
            members.push(("right", "beta.test/shared", "1.0.0"));
        }
        for (dir, package, version) in members {
            law.library(
                &format!("work/{dir}"),
                package,
                version,
                "pub fn value() -> u64 { 1u64 }\n",
                r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
                   tests: Some(Tests(sources: [("checks.hirsel", "checks")],
                   root_limit: Some(67108864), grants: [Stdout], runs: []))"#,
            );
            let major = version.split('.').next().unwrap();
            let names: &[&str] = if dir == left {
                &["selected_one", "selected_two", "control"]
            } else {
                &["selected_one", "control"]
            };
            let body = names.iter().map(|name| format!(
                "@test fn {name}(out: Stdout) -> Result[(), ()] waits {{\n    \
                 result.unwrap(stdout.write(out, \"{package}@{major}/checks/{name}\\n\"))\n    Ok(())\n}}\n"
            )).collect::<Vec<_>>().concat();
            // `helper` is a definition that is not a test.
            let body = format!("{body}fn helper() -> u64 {{ 2u64 }}\n");
            law.write(&format!("work/{dir}/checks.hirsel"), body);
        }
        let workspace = if multi {
            let package = std::fs::read_to_string(law.path("work/hirsel.hcfg")).unwrap();
            let package = package.trim().strip_prefix("pkg_v1.").unwrap();
            format!(r#"pkg_v1.Workspace(members: ["right"], root_package: Some({package}))"#)
        } else {
            r#"pkg_v1.Workspace(members: ["left"])"#.to_owned()
        };
        law.write("work/hirsel.hcfg", workspace);
        PackageLaw::pass(law.run(&["lock", "work"]));
        let mut cell = 0;
        let mut run = |locked, options: &[&str], expected: &[&str], code, diagnostic: &str| {
            cell += 1;
            let output = format!("output-{cell}");
            let mut args = vec![
                "test",
                "--workspace",
                "work",
                "--rerun",
                "--test-outputs",
                &output,
                "-j1",
            ];
            if locked {
                args.push("--locked");
            }
            args.extend_from_slice(options);
            let (status, out, err) = law.run(&args);
            assert_eq!(status, Some(code), "{args:?}\n{out}{err}");
            assert!(err.contains(diagnostic), "{args:?}\n{out}{err}");
            let mut executed = out
                .lines()
                .filter_map(|line| {
                    line.split_once(" executed ")
                        .and_then(|(_, row)| row.split_once(' '))
                        .map(|(path, _)| path.trim_end_matches(':'))
                })
                .collect::<Vec<_>>();
            executed.sort_unstable();
            assert_eq!(executed, expected, "{args:?}\n{out}{err}");
            for path in expected {
                let stream = law.path(&format!("{output}/{path}.stdout"));
                assert_eq!(
                    std::fs::read_to_string(stream).unwrap(),
                    format!("{path}\n")
                );
            }
            if multi && options == ["--filter", "selected_two"] {
                assert!(
                    out.contains("== right\nskipped: no matching test instances\n"),
                    "{out}"
                );
            }
            if expected.contains(&C) {
                assert!(
                    out.find("== .").unwrap() < out.find("== right").unwrap(),
                    "{out}"
                );
            } else if options.first() == Some(&"--exact") && code == 0 {
                assert!(!out.contains("== right"), "{out}");
            }
        };
        for locked in [false, true] {
            let all = if multi {
                &[LEFT_CONTROL, A, B, RIGHT_CONTROL, C][..]
            } else {
                &[LEFT_CONTROL, A, B][..]
            };
            run(locked, &[], all, 0, "");
            run(locked, &["--exact", A], &[A], 0, "");
            run(
                locked,
                &["--exact", B, "--exact", A, "--exact", B],
                &[A, B],
                0,
                "",
            );
            if multi {
                run(
                    locked,
                    &["--exact", C, "--exact", A, "--exact", C],
                    &[A, C],
                    0,
                    "",
                );
            }
            let filtered = if multi { &[A, B, C][..] } else { &[A, B][..] };
            run(locked, &["--filter", "/checks/selected_"], filtered, 0, "");
            // A member the filter misses is skipped; only a filter that misses
            // every member is a refusal.
            run(locked, &["--filter", "selected_two"], &[B], 0, "");
            run(
                locked,
                &["--filter", "absent"],
                &[],
                2,
                "--filter \"absent\" matches no test in the workspace",
            );
            if multi {
                run(
                    locked,
                    &["--exact", "beta.test/shared@1/checks/helper"],
                    &[],
                    2,
                    "--exact \"beta.test/shared@1/checks/helper\": that definition exists but is not a test",
                );
            }
            run(
                locked,
                &["--exact", A, "--filter", "selected_one"],
                &[A],
                0,
                "",
            );
            run(
                locked,
                &["--failed", "--exact", A, "--filter", "selected_one"],
                &[],
                2,
                "no recorded failed test instances selected",
            );
            run(
                locked,
                &["--failed", "--exact", A, "--filter", "selected_two"],
                &[],
                2,
                "--filter \"selected_two\" matches no test in the workspace",
            );
            for (bad, reason) in [
                (
                    "alpha.test/shared@00/checks/selected_one",
                    "invalid definition path",
                ),
                (
                    "alpha.test/shared@0/checks/helper",
                    "--exact \"alpha.test/shared@0/checks/helper\": that definition exists but is not a test",
                ),
                (
                    "alpha.test/shared@0/checks/unknown",
                    "definition \"alpha.test/shared@0/checks/unknown\" not found",
                ),
                (
                    "alpha.test/shared@0/gate/selected_one",
                    "did you mean `alpha.test/shared@0/checks/selected_one`?",
                ),
                (
                    "alpha.test/shared@1/checks/selected_one",
                    "outside the workspace",
                ),
                ("std@1/order/compare", "outside the workspace"),
            ] {
                run(locked, &["--exact", A, "--exact", bad], &[], 2, reason);
            }
            for options in [
                vec![],
                vec!["--exact", A],
                vec!["--filter", "selected_one"],
                vec!["--exact", A, "--filter", "selected_one"],
            ] {
                let options =
                    [options.as_slice(), &["--package", "alpha.test/shared"][..]].concat();
                run(locked, &options, &[], 2, "unknown option `--package`");
            }
        }
        std::fs::remove_file(law.path("work/hirsel.lock")).unwrap();
        run(
            true,
            &["--exact", A],
            &[],
            2,
            "hirsel.lock is missing under --locked",
        );
    }
}

#[test]
fn workspace_selectors_report_plans_and_verdicts() {
    use serde_json::{Value, json};

    let law = PackageLaw::new();
    for (dir, package, name) in [
        ("work", "local/root", "root_test"),
        ("work/child", "local/child", "child_test"),
    ] {
        law.library(
            dir,
            package,
            "1.0.0",
            "pub fn value() -> u64 { 1u64 }",
            r#"dependencies: [], tests: Some(Tests(sources: [("gate.hirsel", "checks")],
                root_limit: Some(67108864), grants: [], runs: []))"#,
        );
        law.write(
            &format!("{dir}/gate.hirsel"),
            format!(
                "@test fn {name}() -> Result[(), ()] {{ Ok(()) }}\nfn helper() -> u64 {{ 2u64 }}\n"
            ),
        );
    }
    law.library(
        "work/browser",
        "local/browser",
        "1.0.0",
        "pub fn value() -> u64 { 1u64 }",
        "",
    );
    let package = std::fs::read_to_string(law.path("work/hirsel.hcfg")).unwrap();
    let package = package.trim().strip_prefix("pkg_v1.").unwrap();
    law.write(
        "work/hirsel.hcfg",
        format!(
            r#"pkg_v1.Workspace(members: ["browser", "child"], root_package: Some({package}))"#
        ),
    );
    PackageLaw::pass(law.run(&["lock", "work"]));
    let lock = law.path("work/hirsel.lock");
    let locked = std::fs::read(&lock).unwrap();

    let request = |locked, options: &[&str], code| {
        let mut args = vec!["test", "work", "--workspace", "--json", "-j1"];
        if locked {
            args.push("--locked");
        }
        args.extend_from_slice(options);
        let (status, out, err) = law.run(&args);
        assert_eq!(status, Some(code), "{args:?}\n{out}{err}");
        let envelope: Value = serde_json::from_str(&out).unwrap();
        hirsel_envelope::schema::validate_envelope(&envelope).unwrap();
        assert_eq!(envelope["exit"], code);
        (envelope, err)
    };
    let root = "local/root@1/checks/root_test";
    let child = "local/child@1/checks/child_test";
    let row = |member, test, seed: Option<u64>| json!({"member": member, "status": "listed", "tests": [{"definition": test, "seed": seed}]});
    let skip = |member, reason| json!({"member": member, "status": "skipped", "reason": reason, "tests": []});
    let browser = skip("browser", "no_test_suite");
    for (args, expected) in [
        (
            &[][..],
            vec![
                row(".", root, None),
                browser.clone(),
                row("child", child, None),
            ],
        ),
        (
            &["--filter", "child_test", "--seed", "37"][..],
            vec![
                skip(".", "no_matching_tests"),
                browser.clone(),
                row("child", child, Some(37)),
            ],
        ),
        // bug: a repeated --filter kept only its last value (lane 4489), so
        // root_test was dropped. Repeated filters select their union (cli.md).
        (
            &["--filter", "root_test", "--filter", "child_test"][..],
            vec![
                row(".", root, None),
                browser.clone(),
                row("child", child, None),
            ],
        ),
        (
            &["--exact", root, "--exact", root][..],
            vec![
                row(".", root, None),
                skip("browser", "not_selected"),
                skip("child", "not_selected"),
            ],
        ),
    ] {
        for locked in [false, true] {
            let (report, err) = request(locked, &[&["--list"][..], args].concat(), 0);
            assert!(err.is_empty(), "{err}");
            assert_eq!(
                report["result"],
                json!({"mode": "list", "members": expected})
            );
        }
    }
    let json_refusal = |out: &str, err: &str| {
        assert!(err.is_empty(), "{err}");
        let envelope: Value = serde_json::from_str(out).unwrap();
        hirsel_envelope::schema::validate_envelope(&envelope).unwrap();
        assert_eq!(envelope["command"], "test");
        assert_eq!(envelope["exit"], 2);
        assert_eq!(envelope["error"]["code"], "invalid_input");
        envelope["error"]["message"].as_str().unwrap().to_owned()
    };
    let unmatched = "--filter \"absent\" matches no test in the workspace";
    for (args, shown) in [
        (
            &[
                "test",
                "work",
                "--workspace",
                "--list",
                "--json",
                "--filter",
                "absent",
            ][..],
            "",
        ),
        (
            &[
                "test",
                "work",
                "--workspace",
                "--backend",
                "eval",
                "--filter",
                "absent",
            ],
            "== .\nskipped: no matching test instances\n== child\nskipped: no matching test instances\n",
        ),
    ] {
        let (status, out, err) = law.run(&[args, &["--locked"]].concat());
        assert_eq!(status, Some(2), "{args:?}\n{out}{err}");
        if args.contains(&"--json") {
            assert_eq!(json_refusal(&out, &err), unmatched);
        } else {
            assert_eq!(out, shown, "{args:?}");
            assert!(err.contains(unmatched), "{args:?}\n{err}");
        }
    }
    let (status, out, err) = law.run(&[
        "test",
        "work/child",
        "--locked",
        "--backend",
        "eval",
        "--filter",
        "absent",
    ]);
    assert_eq!(status, Some(2), "{out}{err}");
    assert!(
        err.contains("--filter \"absent\" matches no test of local/child@1"),
        "{err}"
    );
    // bug: a mistyped filter beside one that matches passed unnoticed. Each
    // filter must match a test, in the workspace or the one package (cli.md).
    for (args, refusal) in [
        (
            &["work", "--workspace", "--list", "--json"][..],
            "--filter \"absent\" matches no test in the workspace",
        ),
        (
            &["work/child", "--backend", "eval"],
            "--filter \"absent\" matches no test of local/child@1",
        ),
    ] {
        let filters = ["--filter", "absent", "--filter", "child_test", "--locked"];
        let (status, out, err) = law.run(&[&["test"][..], args, &filters].concat());
        assert_eq!(status, Some(2), "{args:?}\n{out}{err}");
        let message = if args.contains(&"--json") {
            json_refusal(&out, &err)
        } else {
            err
        };
        assert!(message.contains(refusal), "{args:?}\n{message}");
        assert!(
            !message.contains("child_test\" matches"),
            "{args:?}\n{message}"
        );
    }
    let not_a_test =
        "--exact \"local/child@1/checks/helper\": that definition exists but is not a test";
    for args in [
        &[
            "test",
            "work/child",
            "--backend",
            "eval",
            "--exact",
            "local/child@1/checks/helper",
        ][..],
        &[
            "test",
            "work/child",
            "--list",
            "--exact",
            "local/child@1/checks/helper",
        ],
        &[
            "test",
            "work",
            "--workspace",
            "--list",
            "--exact",
            "local/child@1/checks/helper",
        ],
    ] {
        let (status, out, err) = law.run(&[args, &["--locked"]].concat());
        assert_eq!(status, Some(2), "{args:?}\n{out}{err}");
        assert!(err.contains(not_a_test), "{args:?}\n{err}");
    }
    let plain = PackageLaw::pass(law.run(&["test", "work", "--locked", "--workspace", "--list"]));
    assert_eq!(
        plain,
        format!("== .\n{root}\n== browser\nskipped: no test suite\n== child\n{child}\n"),
    );
    for locked in [false, true] {
        for (selection, expected) in [
            (&[][..], [Some(root), None, Some(child)]),
            (
                &["--exact", root, "--exact", root][..],
                [Some(root), None, None],
            ),
            (
                &["--exact", child, "--exact", root][..],
                [Some(root), None, Some(child)],
            ),
            (&["--filter", "_test"][..], [Some(root), None, Some(child)]),
            (&["--filter", "child_test"][..], [None, None, Some(child)]),
        ] {
            let mut options = vec!["--backend", "eval", "--rerun"];
            options.extend_from_slice(selection);
            let (envelope, err) = request(locked, &options, 0);
            assert!(err.is_empty(), "{err}");
            let report = &envelope["result"];
            assert_eq!(report["mode"], "run");
            assert_eq!(report["passed"], true);
            let members = report["members"].as_array().unwrap();
            assert_eq!(members.len(), expected.len());
            for ((row, definition), name) in
                members.iter().zip(expected).zip([".", "browser", "child"])
            {
                assert_eq!(row["member"], name);
                if let Some(definition) = definition {
                    assert_eq!(row["status"], "passed");
                    assert_eq!(row["exit_code"], 0);
                    assert_eq!(row["summary"]["passed"], 1);
                    assert_eq!(row["tests"].as_array().unwrap().len(), 1);
                    let result = &row["tests"][0];
                    assert_eq!(result["definition"], definition);
                    assert_eq!(result["passed"], true);
                    assert_eq!(result["source"], "executed");
                    assert!(result["wall_ms"].is_number(), "{result}");
                } else {
                    let reason = if selection.first() == Some(&"--exact") {
                        "not_selected"
                    } else if name == "browser" {
                        "no_test_suite"
                    } else {
                        "no_matching_tests"
                    };
                    assert_eq!(*row, skip(name, reason));
                }
            }
        }
    }

    for flag in ["--explain", "--link-only"] {
        let (status, out, err) = law.run(&["test", "work", "--workspace", "--json", flag]);
        assert_eq!(status, Some(2), "{out}{err}");
        assert_eq!(
            json_refusal(&out, &err),
            "test: --workspace --json cannot be combined with --explain or --link-only"
        );
    }

    for mode in [&["--list"][..], &["--backend", "eval"][..]] {
        let options = [mode, &["--exact", "local/child@1/gate/child_test"]].concat();
        let (envelope, err) = request(true, &options, 2);
        let report = &envelope["result"];
        assert_eq!(report["members"][2]["status"], "failed");
        assert_eq!(report["members"][2]["exit_code"], 2);
        assert!(
            err.contains("definition \"local/child@1/gate/child_test\" not found"),
            "{err}"
        );
        assert!(err.contains(&format!("did you mean `{child}`?")), "{err}");
    }
    assert_eq!(std::fs::read(&lock).unwrap(), locked);

    let args = ["test", "work/child", "--locked", "--json", "--exact", child];
    let help = PackageLaw::pass(law.tool(&["test", "--help"]));
    assert!(
        help.contains("Bound each test's execution, excluding build time."),
        "{help}"
    );
    assert!(!help.contains("any selected backend is eval"), "{help}");
    assert!(help.contains("structured listing"), "{help}");
    for backend in ["eval", "cranelift,eval", "eval,cranelift"] {
        let report = serde_json::from_str::<Value>(&PackageLaw::pass(
            law.run(
                &[
                    args.as_slice(),
                    &["--backend", backend, "--test-timeout", "300"],
                ]
                .concat(),
            ),
        ))
        .unwrap()["result"]
            .take();
        let rows = report["tests"].as_array().unwrap();
        assert_eq!(rows.len(), backend.split(',').count(), "{report}");
        assert!(rows.iter().all(|row| row["passed"] == true), "{report}");
    }
    let report = serde_json::from_str::<Value>(&PackageLaw::pass(
        law.run(&[args.as_slice(), &["--backend", "eval"]].concat()),
    ))
    .unwrap()["result"]
        .take();
    assert_eq!(report["tests"][0]["source"], "executed");
    assert_eq!(report["tests"][0]["passed"], true);

    let compiler = hirsel_native_fixtures::workspace()
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .join("hirsel")
        .canonicalize()
        .unwrap();
    // Use the installed launch recipe and a private pass store to exercise reuse.
    let installed = |options: &[&str]| {
        let output = std::process::Command::new(&compiler)
            .args([
                "test",
                "work",
                "--workspace",
                "--locked",
                "--json",
                "--exact",
                child,
                "-j1",
            ])
            .args(["--package-store", "packages", "--test-cache", "passes"])
            .args(options)
            .current_dir(law.dir.path())
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("DYLD_LIBRARY_PATH")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"].take()
    };
    let plan = installed(&["--list"]);
    assert_eq!(plan["mode"], "list");
    assert_eq!(plan["members"][2], row("child", child, None));
    assert!(!law.path("passes").exists());
    for (options, source, passed, cached) in [
        (&[][..], "executed", 1, 0),
        (&[][..], "cached", 0, 1),
        (&["--rerun"][..], "executed", 1, 0),
    ] {
        let report = installed(options);
        let verdict = &report["members"][2];
        assert_eq!(verdict["tests"][0]["definition"], child);
        assert_eq!(verdict["tests"][0]["source"], source, "{report}");
        assert_eq!(verdict["summary"]["passed"], passed, "{report}");
        assert_eq!(verdict["summary"]["cached"], cached, "{report}");
    }

    law.write(
        "work/gate.hirsel",
        "@test fn root_test() -> Result[(), ()] { Error(()) }\n",
    );
    let (envelope, err) = request(false, &["--backend", "eval", "--rerun"], 1);
    let report = &envelope["result"];
    assert_eq!(report["passed"], false);
    assert_eq!(report["members"][2]["status"], "passed");
    let failed = &report["members"][0];
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["exit_code"], 1);
    assert_eq!(failed["summary"]["failed"], 1);
    assert_eq!(failed["tests"][0]["definition"], root);
    assert_eq!(failed["tests"][0]["passed"], false);
    assert_eq!(failed["tests"][0]["source"], "executed");
    assert!(failed["tests"][0]["wall_ms"].is_number(), "{failed}");
    assert!(!err.contains("members that failed:"), "{err}");
    assert_eq!(envelope["error"]["code"], "test_failed");
    assert_eq!(
        envelope["error"]["message"],
        "one or more workspace members failed tests"
    );

    std::fs::remove_file(lock).unwrap();
    for mode in ["--list", "--rerun"] {
        let (envelope, err) = request(true, &[mode, "--exact", child], 2);
        let report = &envelope["result"];
        assert_eq!(report["members"][2]["exit_code"], 2);
        assert_eq!(report["members"][2]["tests"], json!([]));
        assert!(
            err.contains("hirsel.lock is missing under --locked"),
            "{err}"
        );
    }
}
