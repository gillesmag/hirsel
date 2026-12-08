hirsel_guard::install!();

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn hirsel_bin() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(env!("CARGO_BIN_EXE_hirsel"))
        .canonicalize()
        .unwrap()
}

fn run_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(hirsel_bin())
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[path = "cli_dx/acceptance.rs"]
mod acceptance;
#[path = "cli_dx/cache_store.rs"]
mod cache_store;
#[path = "cli_dx/envelope_schema_law.rs"]
mod envelope_schema_law;
#[path = "cli_dx/new_package.rs"]
mod new_package;
#[path = "cli_dx/toolchain.rs"]
mod toolchain;

#[test]
fn build_entry_path_suggests_the_qualified_spelling() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
    sources: [("main.hirsel", "main")], dependencies: [])"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("main.hirsel"), "pub fn loopback() {}\n").unwrap();
    let output = run_in(dir.path(), &["build", ".", "--entry", "main.loopback"]);
    assert_eq!(output.status.code(), Some(2));
    let diagnostic = stderr(&output);
    assert!(
        diagnostic.contains("<package>@<major>/<module>/<definition>"),
        "{diagnostic}"
    );
    assert!(
        diagnostic.contains("did you mean `local/app@1/main/loopback`?"),
        "{diagnostic}"
    );
    assert!(!dir.path().join("hirsel.lock").exists());
    let help = stdout(&run_in(dir.path(), &["build", "--help"]));
    assert!(
        help.contains("<package>@<major>/<module>/<definition>"),
        "{help}"
    );
}

#[test]
fn definition_path_diagnostics_corpus() {
    use hirsel_test_runner::coverage::{Build, Profile};
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    std::fs::write(
        dir.join("main.hirsel"),
        "pub fn earlier() {}\n@test fn loopback() -> Result[(), ()] { Ok(()) }\n",
    )
    .unwrap();
    let app = "local/app@1/main/loopback";
    let build = Build {
        engine: "cranelift".into(),
        optimize: false,
        target: "x86_64-unknown-linux-gnu".into(),
    };
    let (profile, _) = Profile::of_run(&build, app, None, true, Some(Vec::new()), false);
    std::fs::write(
        dir.join("coverage.json"),
        profile.report(None, None).document.to_string(),
    )
    .unwrap();
    // A selector without the full form is invalid. A well-formed one that
    // names no definition is not found. Both suggest the nearest definition.
    let app_paths = [
        ("main/loopback", false),
        ("local/appp@1/main/loopback", true),
        ("local/app@1/maim/loopback", true),
        ("local/app@1/main/loopbac", true),
    ];
    let commands: &[(&[&str], &str)] = &[
        (&["build", "."], "--entry"),
        (
            &["build", ".", "--target", "wasm32-unknown-unknown"],
            "--entry",
        ),
        (&["check", "."], "--entry"),
        (&["run", "."], "--entry"),
        (&["prof", "run", "."], "--entry"),
        (&["prof", "replay", ".", "--tape", "unused"], "--entry"),
        (&["tape", "replay", ".", "--tape", "unused"], "--entry"),
        (&["sdk", "json", "."], "--entry"),
        (&["sdk", "ts", ".", "-o", "bindings"], "--entry"),
        (
            &[
                "sdk",
                "ts",
                ".",
                "--target",
                "wasm32-unknown-unknown",
                "-o",
                "bindings",
            ],
            "--entry",
        ),
        (&["sdk", "swift", ".", "-o", "bindings"], "--entry"),
        (&["test", "."], "--entry"),
        (&["test", "."], "--exact"),
        (&["inspect", "."], "--dependents"),
        (&["coverage", "diff", "coverage.json"], "--test"),
    ];
    let assert_refusal = |command: &[&str], flag, input, well_formed, suggestion, status| {
        let mut args = command.to_vec();
        args.extend([flag, input]);
        let output = run_in(dir, &args);
        let diagnostic = if command.starts_with(&["sdk", "json"]) {
            let env: Value = serde_json::from_str(&stdout(&output))
                .unwrap_or_else(|e| panic!("{args:?}: {e}\n{}", stdout(&output)));
            env["error"]["message"].as_str().unwrap_or("").to_owned()
        } else {
            stderr(&output)
        };
        assert_eq!(output.status.code(), Some(status), "{args:?}: {diagnostic}");
        let refusal = if well_formed {
            format!("definition {input:?} not found")
        } else {
            format!(
                "invalid definition path {input:?}. Expected <package>@<major>/<module>/<definition>"
            )
        };
        assert!(diagnostic.contains(&refusal), "{args:?}: {diagnostic}");
        assert!(
            diagnostic.contains(&format!("did you mean `{suggestion}`?")),
            "{args:?}: {diagnostic}"
        );
    };
    for &(command, flag) in commands {
        for (case, (input, well_formed)) in app_paths.into_iter().enumerate() {
            // Inspect also accepts package-relative paths. Use a dotted typo there.
            let input = if flag == "--dependents" && case == 0 {
                "main.loopbac"
            } else {
                input
            };
            let status = if flag == "--test" { 1 } else { 2 };
            assert_refusal(command, flag, input, well_formed, app, status);
        }
    }
    for command in ["core-product", "std-product"] {
        for (input, well_formed) in [
            ("string.byte_len", false),
            ("coree@1/string/byte_len", true),
            ("core@1/strinng/byte_len", true),
            ("core@1/string/byte_lenn", true),
        ] {
            assert_refusal(
                &[command, "--store", "products"],
                "--name",
                input,
                well_formed,
                "core@1/string/byte_len",
                2,
            );
        }
    }
}

#[test]
fn terminal_diagnostics_resolve_the_served_request_file() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    // Bug: an annotation consumer outside the invocation directory opens the
    // wrong file; a resident could also resolve it against its startup directory.
    const VARIABLE: &str = "HIRSEL_DIAGNOSTIC_PATHS";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let caller = root.join("ci");
    let app = caller.join("app");
    std::fs::create_dir_all(&app).unwrap();
    let source = app.join("main.hirsel");
    std::fs::write(
        &source,
        "pub fn main() -> Result[(), Exit] waits {\n    missing\n}\n",
    )
    .unwrap();
    let command = |args: &[&str], setting: Option<&str>| {
        let mut command = Command::new(hirsel_bin());
        command
            .current_dir(&caller)
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env_remove("HIRSEL_TRACE_REQUEST_PHASES")
            .env_remove(VARIABLE)
            .args(args);
        if let Some(setting) = setting {
            command.env(VARIABLE, setting);
        }
        command
    };
    let assert_site = |route: &str, text: &str, expected: &Path| {
        // The unresolved name begins after four spaces on the second line.
        let (path, _) = text
            .lines()
            .find_map(|line| line.split_once(":2:5-12: LANG-7 "))
            .unwrap_or_else(|| panic!("{route}: {text}"));
        assert_eq!(Path::new(path), expected, "{route}: {text}");
        assert_eq!(caller.join(path).canonicalize().unwrap(), source);
    };
    let run = |args: &[&str], setting, resident: bool| {
        let mut request = command(args, setting);
        if resident {
            request
                .env("HIRSEL_NO_RESIDENT", "0")
                .env("HIRSEL_TRACE_REQUEST_PHASES", "1");
        } else {
            request.env("HIRSEL_NO_RESIDENT", "1");
        }
        let output = request.output().unwrap();
        let text = stderr(&output);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {text}");
        text
    };
    let relative = Path::new("app/main.hirsel");
    for action in ["check", "build", "run"] {
        let args = [action, "app"];
        assert_site(action, &run(&args, None, false), relative);
        assert_site(action, &run(&args, Some("absolute"), false), &source);
    }
    assert!(
        !root.join("run/hirsel").exists(),
        "HIRSEL_NO_RESIDENT=1 must not spawn a resident daemon"
    );
    let default = run(&["check", "app"], None, true);
    let absolute = run(&["build", "app"], Some("absolute"), true);
    let next_default = run(&["build", "app"], None, true);
    let stop = command(&["serve", "--stop"], None)
        .env("HIRSEL_NO_RESIDENT", "0")
        .output()
        .unwrap();
    assert!(stop.status.success(), "{}", stderr(&stop));
    let traces: Vec<Value> = [&default, &absolute, &next_default]
        .into_iter()
        .map(|text| {
            let trace = text
                .lines()
                .find_map(|line| line.strip_prefix("hirsel-request-phases "))
                .unwrap_or_else(|| panic!("not served: {text}"));
            serde_json::from_str(trace).unwrap()
        })
        .collect();
    for (i, (text, path)) in [
        (&default, relative),
        (&absolute, &source),
        (&next_default, relative),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(traces[i]["pid"], traces[0]["pid"]);
        assert_eq!(traces[i]["request"], i + 1);
        assert_site("resident", text, path);
    }

    let json_site = |setting| {
        let output = command(&["check", "app", "--json"], setting)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        result["diagnostics"][0]["primary"].clone()
    };
    let relative_json = json_site(None);
    assert_eq!(relative_json["module"], "local/app@1/main");
    assert_eq!(json_site(Some("absolute")), relative_json);

    let invalid = command(&["check", "app"], Some("invalid"))
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2), "{}", stderr(&invalid));
    assert_eq!(
        stderr(&invalid),
        "hirsel: HIRSEL_DIAGNOSTIC_PATHS must be unset or `absolute`\n"
    );

    // Dev sends a package request to its own long-lived compiler, unlike the
    // ordinary resident route. Its manifest is outside the compiler's cwd.
    std::fs::write(
        app.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
    sources: [("main.hirsel", "main")], dependencies: [])"#,
    )
    .unwrap();
    for mode in [None, Some("absolute")] {
        let mut dev = command(&["dev", "app"], mode)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut text = String::new();
        let mut stderr_pipe = BufReader::new(dev.stderr.take().unwrap());
        let mut line = String::new();
        while stderr_pipe.read_line(&mut line).unwrap() != 0 {
            text.push_str(&line);
            // Progress precedes the build's result (docs/spec/launch.md, Output).
            if line.starts_with("hirsel dev:")
                && line != "hirsel dev: Building the first release...\n"
            {
                let stop = command(&["dev", "stop", "app"], None).output().unwrap();
                if !stop.status.success() {
                    dev.kill().unwrap();
                }
                break;
            }
            line.clear();
        }
        assert!(dev.wait().unwrap().success(), "{text}");
        assert_eq!(
            line,
            "hirsel dev: build failed: the compiler refused the package\n"
        );
        assert_site("dev worker", &text, &source);
    }
}

#[test]
fn hirsel_build_refuses_ios_executables_before_reading_source() {
    let dir = tempfile::tempdir().unwrap();
    for target in ["aarch64-apple-ios", "aarch64-apple-ios-sim"] {
        let output = run_in(dir.path(), &["build", "--target", target, "--emit", "exe"]);
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(
            stderr(&output),
            format!(
                "hirsel: {target}: iOS executables require an Xcode-signed app bundle (docs/spec/embed.md)\n"
            )
        );
    }
}

#[test]
fn output_kind_is_refused_before_installation_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let compiler = dir.path().join("hirsel");
    std::fs::copy(hirsel_bin(), &compiler).unwrap();
    std::fs::write(
        dir.path().join("hirsel-core-toolchain.json"),
        "bad installation",
    )
    .unwrap();
    for (args, diagnostic) in [
        (
            &[
                "run",
                "--emit",
                "staticlib",
                "--target",
                "aarch64-apple-darwin",
            ][..],
            "run: --emit staticlib is only supported by build",
        ),
        (
            &["sdk", "swift", "--emit", "exe"],
            "sdk swift refuses --emit",
        ),
        (
            &["sdk", "json", "--emit", "staticlib"],
            "sdk json: --emit staticlib is only supported by build",
        ),
        (
            &["sdk", "ts", "--emit", "staticlib"],
            "sdk ts: --emit staticlib is only supported by build",
        ),
        (
            &["test", "--emit", "staticlib"],
            "test: --emit staticlib is only supported by build",
        ),
    ] {
        let out = Command::new(&compiler)
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        if args.starts_with(&["sdk", "json"]) {
            let env: Value = serde_json::from_str(&stdout(&out)).unwrap();
            assert_eq!(env["error"]["message"], diagnostic);
        } else {
            assert_eq!(stderr(&out), format!("hirsel: {diagnostic}\n"));
        }
    }
}

#[test]
fn wasm32_target_routes_build_and_sdk_to_compute() {
    let dir = tempfile::tempdir().unwrap();
    for command in [&["build"][..], &["sdk", "ts"]] {
        for target in ["wasm32", "wasm32-unknown-unknown"] {
            let mut args = command.to_vec();
            args.extend(["--target", target, "--backend", "cranelift"]);
            let output = run_in(dir.path(), &args);
            assert_eq!(output.status.code(), Some(2));
            assert_eq!(
                stderr(&output),
                "hirsel: unsupported compute build option Backend(\"cranelift\")\n"
            );
        }
    }
}

#[test]
fn hirsel_new_dot_in_existing_git_dir_creates_agents_gitignore_and_refuses_reinit() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    std::fs::create_dir(repo.join(".git")).unwrap();
    std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();

    let created = run_in(repo, &["new", "."]);
    assert!(
        created.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        stdout(&created),
        stderr(&created)
    );
    let out = stdout(&created);
    assert!(out.contains("Created application at ."), "{out}");
    assert!(out.contains("Next steps:"), "{out}");
    assert!(out.contains("hirsel check"), "{out}");
    assert!(out.contains("hirsel run"), "{out}");
    assert!(out.contains("hirsel test"), "{out}");
    assert!(!out.contains("cd ."), "{out}");

    assert!(repo.join("hirsel.hcfg").is_file());
    assert!(repo.join("hirsel.lock").is_file());
    assert!(repo.join("main.hirsel").is_file());
    assert!(repo.join("tests.hirsel").is_file());
    assert!(repo.join(".gitignore").is_file());
    assert!(repo.join("AGENTS.md").is_file());
    assert_eq!(
        std::fs::read_to_string(repo.join("README.md")).unwrap(),
        "# Demo\n"
    );

    let refused = run_in(repo, &["new", "."]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(
        stderr(&refused).contains("hirsel.hcfg"),
        "stderr:\n{}",
        stderr(&refused)
    );

    let subdir = run_in(repo, &["new", "subapp"]);
    assert!(
        subdir.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        stdout(&subdir),
        stderr(&subdir)
    );
    assert!(stdout(&subdir).contains("cd subapp"), "{}", stdout(&subdir));
}

#[test]
fn hirsel_inspect_std_module_json_and_filter_return_docs_and_examples() {
    let work = tempfile::tempdir().unwrap();

    let text_out = run_in(
        work.path(),
        &["inspect", "--std", "--module", "json", "--interface"],
    );
    assert!(text_out.status.success(), "stderr:\n{}", stderr(&text_out));
    let text = stdout(&text_out);
    assert!(text.contains("std@1/json/parse\tpub fn parse("), "{text}");
    assert!(text.contains("  /// Parses s into one document"), "{text}");
    assert!(text.contains("  /// Ex: `region r {"), "{text}");
    assert!(
        !text.contains("std@1/http/"),
        "module filter leaked http declarations"
    );

    let json_out = run_in(
        work.path(),
        &[
            "inspect",
            "--std",
            "--module",
            "std.json",
            "--interface",
            "--json",
        ],
    );
    assert!(json_out.status.success(), "stderr:\n{}", stderr(&json_out));
    let envelope: Value = serde_json::from_str(&stdout(&json_out)).unwrap();
    let parsed = &envelope["result"];
    let modules = parsed["modules"].as_array().unwrap();
    let paths: Vec<_> = modules.iter().map(|module| &module["path"]).collect();
    assert_eq!(
        paths,
        [
            &serde_json::json!(["json"]),
            &serde_json::json!(["json", "budget"]),
            &serde_json::json!(["json", "glyphs"]),
        ]
    );
    let items = modules[0]["items"].as_array().unwrap();
    let parse_item = items.iter().find(|i| i["name"] == "parse").unwrap();
    let parse_doc = parse_item["doc"].as_str().unwrap();
    assert!(
        parse_doc.contains("Parses s into one document"),
        "{parse_doc}"
    );
    assert!(parse_doc.contains("Ex: `region r {"), "{parse_doc}");
    let json_type = items.iter().find(|i| i["name"] == "Json").unwrap();
    assert!(json_type.get("doc").is_none(), "{json_type}");

    let filtered_out = run_in(
        work.path(),
        &[
            "inspect",
            "--std",
            "--module",
            "json",
            "--filter",
            "128-container",
            "--interface",
            "--json",
        ],
    );
    assert!(
        filtered_out.status.success(),
        "stderr:\n{}",
        stderr(&filtered_out)
    );
    let filtered_env: Value = serde_json::from_str(&stdout(&filtered_out)).unwrap();
    let filtered = &filtered_env["result"];
    let mut names: Vec<_> = filtered["modules"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|module| module["items"].as_array().unwrap())
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["parse_tree", "size"]);

    let missing = run_in(
        work.path(),
        &[
            "inspect",
            "--std",
            "--module",
            "nonexistent_mod",
            "--interface",
        ],
    );
    assert_eq!(missing.status.code(), Some(2));
    assert!(
        stderr(&missing).contains("unknown module `nonexistent_mod`"),
        "{}",
        stderr(&missing)
    );

    // A checkout of another revision under the working directory must not
    // replace the compiler's own libraries: run inside one, an older compiler
    // lowered newer core declarations and panicked (core_ops.rs:1923).
    let checkout = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(checkout.path().join("core/core")).unwrap();
    std::fs::create_dir_all(checkout.path().join("core/std")).unwrap();
    std::fs::write(
        checkout.path().join("core/std/hirsel.hcfg"),
        r#"pkg_v1.Package(name: "std", version: "1.0.0", charge: ChargeV1,
            sources: [("json.hirsel", "json")], dependencies: [])"#,
    )
    .unwrap();
    std::fs::write(
        checkout.path().join("core/std/json.hirsel"),
        "pub fn decoy() -> u64 { 1 }\n",
    )
    .unwrap();
    let inside = run_in(
        checkout.path(),
        &["inspect", "--std", "--module", "json", "--interface"],
    );
    assert!(inside.status.success(), "stderr:\n{}", stderr(&inside));
    assert_eq!(stdout(&inside), text);
}

#[test]
fn hirsel_explain_module_hint_and_rule_canonical_url() {
    let work = tempfile::tempdir().unwrap();

    let json_mod = run_in(work.path(), &["explain", "json"]);
    assert!(json_mod.status.success(), "stderr:\n{}", stderr(&json_mod));
    let text = stdout(&json_mod);
    assert!(
        text.contains("hirsel inspect --std --module json --interface"),
        "{text}"
    );

    let json_mod_structured = run_in(work.path(), &["explain", "json", "--json"]);
    assert!(
        json_mod_structured.status.success(),
        "stderr:\n{}",
        stderr(&json_mod_structured)
    );
    let envelope: Value = serde_json::from_str(&stdout(&json_mod_structured)).unwrap();
    let payload = &envelope["result"];
    assert_eq!(payload["module"], "json");
    assert_eq!(
        payload["commands"],
        serde_json::json!(["hirsel inspect --std --module json --interface"])
    );

    let rule_out = run_in(work.path(), &["explain", "LANG-7"]);
    assert!(rule_out.status.success(), "stderr:\n{}", stderr(&rule_out));
    let rule_text = stdout(&rule_out);
    assert!(rule_text.contains("docs/spec/"), "{rule_text}");
    assert!(
        rule_text.contains("https://github.com/hirsel-lang/hirsel/blob/"),
        "{rule_text}"
    );
}

#[test]
fn dev_link_is_dev_only() {
    let dir = tempfile::tempdir().unwrap();
    let created = run_in(dir.path(), &["new", "app"]);
    assert!(created.status.success(), "stderr:\n{}", stderr(&created));
    let app = dir.path().join("app");

    let outside = run_in(&app, &["build", "--link"]);
    assert_eq!(outside.status.code(), Some(2));
    assert!(
        stderr(&outside).contains("unknown option `--link`"),
        "{}",
        stderr(&outside)
    );
}

#[test]
fn hirsel_version_and_env_report_full_version_and_docs_url() {
    let work = tempfile::tempdir().unwrap();

    let ver = run_in(work.path(), &["--version"]);
    assert!(ver.status.success(), "stderr:\n{}", stderr(&ver));
    let out = stdout(&ver);
    let lines: Vec<_> = out.lines().collect();
    assert!(lines.len() >= 3, "{out}");
    assert_eq!(lines[0], "hirsel 0.0.0-dev");
    assert!(lines[1].starts_with("compiler "), "{out}");
    assert_eq!(lines[2], "docs https://hirsel.ai");

    let env_json = run_in(work.path(), &["env", "--json"]);
    assert!(env_json.status.success(), "stderr:\n{}", stderr(&env_json));
    let envelope: Value = serde_json::from_str(&stdout(&env_json)).unwrap();
    let report = &envelope["result"];
    assert_eq!(report["version"], "0.0.0-dev");
    assert_eq!(report["docs"], "https://hirsel.ai");
}

#[test]
fn operator_scalar_cli_preserves_values_and_typed_errors() {
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let compiler = root.join("hirsel");
    fs::copy(hirsel_bin(), &compiler).unwrap();
    let run = |args: &[&str], exit: i32| {
        let output = Command::new(&compiler)
            .current_dir(&root)
            .env("XDG_STATE_HOME", root.join("state"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(exit),
            "{args:?}: {}\n{}",
            stderr(&output),
            stdout(&output)
        );
        assert_eq!(output.stdout.split_inclusive(|&b| b == b'\n').count(), 1);
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        value
    };
    let authority = "0123456789abcdef0123456789abcdef";
    let id = format!("host/{authority}/{}", "ab".repeat(16));
    for (first, second) in [("--wait", "--wait=1s"), ("--wait=1s", "--wait")] {
        let result = run(&["op", "get", &id, first, second, "--json"], 2);
        assert_eq!(result["v"], 2);
        assert_eq!(result["command"], "op get");
        assert_eq!(result["contract"], "wait");
        assert_eq!(result["exit"], 2);
        assert_eq!(result["outcome"], json!({"kind":"Invalid","effect":"none"}));
        assert_eq!(
            result["error"],
            json!({
                "code":"invalid_input", "exit_class":"invalid", "field":"wait",
                "message":"--wait given twice", "retry":{"kind":"none"},
            })
        );
    }

    for duration in ["18446744073709551616ms", "18446744073709552s"] {
        let result = run(
            &["op", "get", &id, &format!("--wait={duration}"), "--json"],
            2,
        );
        assert_eq!(result["v"], 2);
        assert_eq!(result["exit"], 2);
        assert_eq!(
            result["error"],
            json!({
                "code":"invalid_input", "exit_class":"invalid", "field":"arguments",
                "message":"wait duration too large", "retry":{"kind":"none"},
            })
        );
    }

    let missing_source = run(
        &[
            "store", "restore", "--target", "latest", "--to", "child", "--json",
        ],
        2,
    );
    assert_eq!(missing_source["v"], 2);
    assert_eq!(missing_source["command"], "store restore");
    assert_eq!(missing_source["exit"], 2);
    assert_eq!(
        missing_source["error"],
        json!({
            "code":"invalid_input", "exit_class":"invalid", "field":"from",
            "message":"required", "retry":{"kind":"none"},
        })
    );

    for selector in [
        "boundary:a",
        "version:4294967296,0",
        "at:main,18446744073709551616",
    ] {
        let result = run(
            &[
                "store", "restore", "--from", "backup", "--target", selector, "--to", "child",
                "--json",
            ],
            2,
        );
        assert_eq!(result["v"], 2);
        assert_eq!(result["command"], "store restore");
        assert_eq!(result["exit"], 2);
        assert_eq!(
            result["error"],
            json!({
                "code":"invalid_input", "exit_class":"invalid", "field":"target", "retry":{"kind":"none"},
                "message":"expected latest, version:BRANCH,V, at:BRANCH,MS or boundary:TOKEN",
            })
        );
    }

    let invalid = run(&["logs", "--after", "a", "--after", "b", "--json"], 2);
    assert_eq!(invalid["v"], 1);
    assert_eq!(invalid["kind"], "end");
    assert_eq!(invalid["payload"]["v"], 2);
    assert_eq!(invalid["payload"]["exit"], 2);
    assert_eq!(
        invalid["payload"]["error"],
        json!({
            "code":"invalid_input", "exit_class":"invalid",
            "message":"lifecycle observation did not complete", "retry":{"kind":"none"},
        })
    );

    let schema = run(&["op", "get", "--help", "--json"], 0);
    assert_eq!(schema["v"], 2);
    assert!(
        schema["result"]["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| {
                option["names"] == json!(["--wait"]) && option["multiplicity"] == "once"
            })
    );

    write_registration(
        &root.join("hirsel-core-toolchain.json"),
        json!([]),
        json!({}),
    );
    let helper = root.join("libexec/hirsel/store_tool");
    fs::create_dir_all(helper.parent().unwrap()).unwrap();
    fs::write(&helper, r#"#!/bin/sh
set -eu
if [ "$#" -ne 4 ] || [ "$1" != plan-backup ] || [ "$2" != version ] ||
    [ "$3" != 2 ] || [ "$4" != 3 ]; then
    printf 'unexpected selector: %s\n' "$*" >&2
    exit 2
fi
cat <<'JSON'
{"parent":"parent","boundary":"aabb","branch":"2","version":"3","at_ms":"4","main_version":"5","main_at_ms":"6","base":"7","unit":"8","frame_end":"9","activation":"10","release_binding":"release"}
JSON
"#).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(root.join("source")).unwrap();
    let plan = run(
        &[
            "store",
            "restore",
            "--from",
            "source",
            "--to",
            "destination",
            "--target",
            "version:+0002,+0003",
            "--plan",
            "--json",
        ],
        0,
    );
    assert_eq!(plan["contract"], "plan");
    assert_eq!(plan["exit"], 0);
    assert_eq!(plan["result"]["point"]["branch"], "2");
    assert_eq!(plan["result"]["point"]["version"], "3");

    let operation = plan["operation"]["id"].as_str().unwrap();
    let zero = run(&["op", "get", operation, "--wait=000ms", "--json"], 75);
    assert_eq!(zero["contract"], "wait");
    assert_eq!(zero["exit"], 75);
    assert_eq!(
        zero["outcome"],
        json!({"kind":"AwaitDecision","effect":"none"})
    );
    assert_eq!(
        zero["error"],
        json!({
            "code":"decision_input_required", "exit_class":"blocked",
            "message":"store restore is not terminal", "retry":{"kind":"none"},
        })
    );
}

#[test]
fn compiler_cli_uses_the_last_emit_value() {
    let dir = tempfile::tempdir().unwrap();
    let output = run_in(
        dir.path(),
        &[
            "build",
            "--emit",
            "recipe",
            "--emit",
            "exe",
            "--target",
            "aarch64-apple-ios",
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        stderr(&output),
        "hirsel: aarch64-apple-ios: iOS executables require an Xcode-signed app bundle (docs/spec/embed.md)\n",
    );
}

fn write_registration(path: &Path, runtimes: Value, links: Value) {
    use serde_json::json;
    std::fs::write(
        path,
        serde_json::to_vec(&json!({
            "version": 12,
            "platform": {},
            "prepared": {},
            "products": {},
            "runtimes": runtimes,
            "exec_helpers": {},
            "links": links,
            "source_targets": hirsel_core_layout::BuildTarget::ALL.map(|t| json!({
                "triple": t.triple(), "os": t.source_os(), "arch": t.source_arch(), "layout": t.layout_id()
            }))
        }))
        .unwrap(),
    )
    .unwrap();
}

/// A standard output shared with a parent that set `O_NONBLOCK` on it (an ssh
/// channel) refuses writes with `EAGAIN` while it is full. A report larger
/// than the pipe, drained by a slow reader, must still arrive whole.
#[test]
fn a_full_nonblocking_stdout_waits_for_its_reader() {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    let (mut read, write) = std::io::pipe().unwrap();
    let fd = write.as_raw_fd();
    // SAFETY: `fd` is open; the flag sits on the pipe the child inherits.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        assert_eq!(libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK), 0);
    }
    let mut child = Command::new(hirsel_bin())
        .args(["explain", "--list", "--json"])
        .stdout(write)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        errors.read_to_string(&mut text).unwrap();
        text
    });
    let mut report = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        std::thread::sleep(std::time::Duration::from_millis(1));
        match read.read(&mut chunk).unwrap() {
            0 => break,
            n => report.extend_from_slice(&chunk[..n]),
        }
    }
    let status = child.wait().unwrap();
    let errors = errors.join().unwrap();
    assert!(status.success(), "{status}: {errors}");
    // Larger than even a default 64 KiB pipe.
    assert!(report.len() > 65_536, "{}", report.len());
    let envelope: Value = serde_json::from_slice(&report).unwrap();
    let rules = &envelope["result"];
    let listed = Command::new(hirsel_bin())
        .args(["explain", "--list"])
        .output()
        .unwrap();
    assert_eq!(
        rules.as_array().unwrap().len(),
        stdout(&listed).lines().count()
    );
}
