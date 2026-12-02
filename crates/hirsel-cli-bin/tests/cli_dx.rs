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
    let app_paths = [
        "main/loopback",
        "local/appp@1/main/loopback",
        "local/app@1/maim/loopback",
        "local/app@1/main/loopbac",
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
    let assert_refusal = |command: &[&str], flag, input, suggestion, status| {
        let mut args = command.to_vec();
        args.extend([flag, input]);
        let output = run_in(dir, &args);
        let diagnostic = stderr(&output);
        assert_eq!(output.status.code(), Some(status), "{args:?}: {diagnostic}");
        assert!(diagnostic.contains(&format!("invalid definition path {input:?}. Expected <package>@<major>/<module>/<definition>")), "{args:?}: {diagnostic}");
        assert!(
            diagnostic.contains(&format!("did you mean `{suggestion}`?")),
            "{args:?}: {diagnostic}"
        );
    };
    for &(command, flag) in commands {
        for (case, input) in app_paths.into_iter().enumerate() {
            // Inspect also accepts package-relative paths. Use a dotted typo there.
            let input = if flag == "--dependents" && case == 0 {
                "main.loopbac"
            } else {
                input
            };
            let status = if flag == "--test" { 1 } else { 2 };
            assert_refusal(command, flag, input, app, status);
        }
    }
    for command in ["core-product", "std-product"] {
        for input in [
            "string.byte_len",
            "coree@1/string/byte_len",
            "core@1/strinng/byte_len",
            "core@1/string/byte_lenn",
        ] {
            assert_refusal(
                &[command, "--store", "products"],
                "--name",
                input,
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
            request.env("HIRSEL_TRACE_REQUEST_PHASES", "1");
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
    let resident = ["build", "app", "--resident"];
    let default = run(&resident, None, true);
    let absolute = run(&resident, Some("absolute"), true);
    let next_default = run(&resident, None, true);
    let stop = command(&["serve", "--stop"], None).output().unwrap();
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
        result["result"]["diagnostics"][0]["primary"].clone()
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
            if line.starts_with("hirsel dev:") {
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
        assert_eq!(stderr(&out), format!("hirsel: {diagnostic}\n"));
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
    let parsed: Value = serde_json::from_str(&stdout(&json_out)).unwrap();
    let modules = parsed["modules"].as_array().unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0]["path"], serde_json::json!(["json"]));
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
    let filtered: Value = serde_json::from_str(&stdout(&filtered_out)).unwrap();
    let filtered_items = filtered["modules"][0]["items"].as_array().unwrap();
    assert_eq!(filtered_items.len(), 1);
    assert_eq!(filtered_items[0]["name"], "size");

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
    let payload: Value = serde_json::from_str(&stdout(&json_mod_structured)).unwrap();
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
    let report: Value = serde_json::from_str(&stdout(&env_json)).unwrap();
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
        assert_eq!(value["v"], 1);
        value
    };
    let authority = "0123456789abcdef0123456789abcdef";
    let id = format!("host/{authority}/{}", "ab".repeat(16));
    for (first, second) in [("--wait", "--wait=1s"), ("--wait=1s", "--wait")] {
        let result = run(&["op", "get", &id, first, second, "--json"], 2);
        assert_eq!(result["command"], "op get");
        assert_eq!(result["contract"], "wait");
        assert_eq!(result["exit"], 2);
        assert_eq!(result["outcome"], json!({"kind":"Invalid","effect":"none"}));
        assert_eq!(
            result["error"],
            json!({
                "code":"InvalidInput", "field":"wait", "detail":"--wait given twice", "retry":"none",
            })
        );
    }

    for duration in ["18446744073709551616ms", "18446744073709552s"] {
        let result = run(
            &["op", "get", &id, &format!("--wait={duration}"), "--json"],
            2,
        );
        assert_eq!(result["exit"], 2);
        assert_eq!(
            result["error"],
            json!({
                "code":"InvalidInput", "field":"arguments", "detail":"wait duration too large", "retry":"none",
            })
        );
    }

    for selector in [
        "boundary:a",
        "version:4294967296,0",
        "at:main,18446744073709551616",
    ] {
        let result = run(&["store", "restore", "--target", selector, "--json"], 2);
        assert_eq!(result["command"], "store restore");
        assert_eq!(result["exit"], 2);
        assert_eq!(
            result["error"],
            json!({
                "code":"InvalidInput", "field":"target", "retry":"none",
                "detail":"expected latest, version:BRANCH,V, at:BRANCH,MS or boundary:TOKEN",
            })
        );
    }

    let invalid = run(&["logs", "--after", "a", "--after", "b", "--json"], 2);
    assert_eq!(invalid["kind"], "end");
    assert_eq!(invalid["payload"]["exit"], 2);
    assert_eq!(
        invalid["payload"]["error"],
        json!({
            "code":"InvalidInput", "field":"arguments",
            "detail":"lifecycle observation did not complete", "retry":"none",
        })
    );

    let schema = run(&["op", "get", "--help", "--json"], 0);
    assert!(
        schema["result"]["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| {
                option["names"] == json!(["--wait"]) && option["multiplicity"] == "once"
            })
    );

    fs::write(
        root.join("hirsel-core-toolchain.json"),
        serde_json::to_vec(&json!({
            "version": 9, "prepared": {}, "products": {}, "runtimes": [], "exec_helpers": {}, "links": {},
            "source_targets": hirsel_core_layout::BuildTarget::ALL.map(|t| json!({
                "triple": t.triple(), "os": t.source_os(), "arch": t.source_arch(), "layout": t.layout_id()
            }))
        })).unwrap(),
    )
    .unwrap();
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
    assert_eq!(zero["error"], Value::Null);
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

#[test]
fn toolchain_diagnostics_corpus() {
    use serde_json::json;
    use std::fs;

    let installer = hirsel_distribution::STANDALONE_INSTALLER;
    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().canonicalize().unwrap();
    let compiler = prefix.join("hirsel");
    fs::copy(hirsel_bin(), &compiler).unwrap();
    let app = prefix.join("app");
    fs::create_dir(&app).unwrap();
    fs::write(
        app.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
    sources: [("main.hirsel", "main")], dependencies: [])"#,
    )
    .unwrap();
    fs::write(
        app.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();
    let lock = || {
        let output = Command::new(&compiler)
            .current_dir(&app)
            .args(["lock", "."])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
    };
    lock();

    let mut mismatches = Vec::new();
    let mut refuse = |compiler: &Path, args: &[&str], expected: String| {
        let output = Command::new(compiler)
            .current_dir(&app)
            .env_remove("LLVM_SYS_231_PREFIX")
            .args(args)
            .output()
            .unwrap();
        let diagnostic = stderr(&output);
        let expected = format!("hirsel: {expected}\n");
        if output.status.code() != Some(2) || diagnostic != expected {
            mismatches.push(format!(
                "{args:?} exited {}\nexpected: {expected}actual: {diagnostic}",
                output.status
            ));
        }
    };
    let registration = prefix.join("hirsel-core-toolchain.json");
    let target = hirsel_core_driver::host::HOST_TARGET.triple();
    let register = |path: &Path, runtimes, links| {
        fs::write(
            path,
            serde_json::to_vec(&json!({
                "version": 9, "prepared": {}, "products": {}, "runtimes": runtimes, "exec_helpers": {}, "links": links,
                "source_targets": hirsel_core_layout::BuildTarget::ALL.map(|t| json!({
                    "triple": t.triple(), "os": t.source_os(), "arch": t.source_arch(), "layout": t.layout_id()
                }))
            }))
            .unwrap(),
        )
        .unwrap();
    };
    refuse(
        &compiler,
        &["add", "store@2"],
        format!(
            "no toolchain supplier for store@2 in {}. Install the Hirsel toolchain with `{installer}`.",
            prefix.display()
        ),
    );
    refuse(
        &compiler,
        &["fleet", "sim"],
        format!(
            "fleet sim needs the toolchain registration at {}. Install the Hirsel toolchain with `{installer}`, or pass a package directory.",
            registration.display()
        ),
    );
    refuse(
        &compiler,
        &["build", ".", "--target", "riscv64-unknown-linux-gnu"],
        "unsupported target `riscv64-unknown-linux-gnu`".into(),
    );
    refuse(
        &compiler,
        &["build", "."],
        format!(
            "no link driver for {target}. Install the Hirsel toolchain with `{installer}`, pass --cc /path/to/clang, or set LLVM_SYS_231_PREFIX to an LLVM 23.1 installation with bin/clang."
        ),
    );
    register(
        &registration,
        json!([]),
        json!({ (target): "link/native.json" }),
    );
    refuse(
        &compiler,
        &["build", "."],
        format!(
            "the installed link recipe for {target} is missing at {}. Reinstall the Hirsel toolchain with `{installer}`.",
            prefix.join("link/native.json").display()
        ),
    );
    fs::create_dir(prefix.join("link")).unwrap();
    fs::write(prefix.join("link/native.json"), "{}").unwrap();
    register(
        &registration,
        json!([{
            "target": target, "observation": "none", "record": false, "embedded": false,
            "path": "runtime/native.a"
        }]),
        json!({ (target): "link/native.json" }),
    );
    refuse(
        &compiler,
        &["build", "."],
        format!(
            "the installed core runtime archive for {target} is missing at {}. Reinstall the Hirsel toolchain with `{installer}`.",
            prefix.join("runtime/native.a").display()
        ),
    );
    refuse(
        &compiler,
        &["fleet", "sim"],
        format!(
            "the installed fleet simulator is missing at {}. Reinstall the Hirsel toolchain with `{installer}`.",
            prefix.join("libexec/hirsel/fleet_sim").display()
        ),
    );
    fs::remove_file(&registration).unwrap();
    fs::write(
        app.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [("store", Toolchain(package: "store", major: 1, authority: []))])"#,
    )
    .unwrap();
    lock();
    refuse(
        &compiler,
        &["check", "."],
        format!(
            "store@1 needs the toolchain registration at {}. Install the Hirsel toolchain with `{installer}`.",
            registration.display()
        ),
    );
    register(&registration, json!([]), json!({}));
    refuse(
        &compiler,
        &["check", "."],
        format!(
            "the installed archive for store@1 is missing at {}. Reinstall the Hirsel toolchain with `{installer}`.",
            prefix.join("core-packages/store-1.hpkg").display()
        ),
    );

    let version = hirsel_core_driver::installation::version().unwrap();
    let owned = prefix.join("standalone");
    let generation = owned.join("versions").join(version);
    fs::create_dir_all(&generation).unwrap();
    fs::create_dir(owned.join("bin")).unwrap();
    fs::create_dir(owned.join(".install")).unwrap();
    fs::hard_link(&compiler, generation.join("hirsel"))
        .or_else(|_| fs::copy(&compiler, generation.join("hirsel")).map(|_| ()))
        .unwrap();
    std::os::unix::fs::symlink("../current/hirsel", owned.join("bin/hirsel")).unwrap();
    std::os::unix::fs::symlink(Path::new("versions").join(version), owned.join("current")).unwrap();
    register(
        &generation.join("hirsel-core-toolchain.json"),
        json!([]),
        json!({}),
    );
    let id = "12".repeat(16);
    let digest = "ab".repeat(32);
    fs::write(
        owned.join(".install/owner.json"),
        json!({"v": 1, "install_id": id}).to_string(),
    )
    .unwrap();
    fs::write(
        generation.join("install-receipt.json"),
        json!({
            "v": 1, "product": "hirsel", "install_id": id, "method": "standalone",
            "installed_by": "install.sh", "version": version, "target": target,
            "archive_sha256": digest, "prefix": owned,
            "path": {"policy": "no-modify", "status": "skipped"}
        })
        .to_string(),
    )
    .unwrap();
    refuse(
        &generation.join("hirsel"),
        &["add", "store@2"],
        format!(
            "no toolchain supplier for store@2 in {} (toolchain_sha256 {digest}). Install the Hirsel toolchain with `{installer}`.",
            generation.display()
        ),
    );
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
