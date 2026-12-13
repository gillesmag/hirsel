//! CLI and stdio LSP diagnostics and repair parity across editable workspace
//! packages and pinned read-only package archives.
use super::super::*;

fn named_package_archive(
    root: &Path,
    dir_name: &str,
    archive: &Path,
    package_name: &str,
    module_name: &str,
    source: &str,
) -> hirsel_pkg::package_content::Root {
    use hirsel_pkg::package_content::{Library, PackageArchive};
    use hirsel_pkg::package_workspace::Workspace;

    let directory = root.join(dir_name);
    write(&directory.join("main.hirsel"), source);
    write(
        &directory.join("hirsel.hcfg"),
        &source_manifest(package_name, "main", module_name),
    );
    let workspace = Workspace::discover_for(&directory, false).unwrap().unwrap();
    let content = workspace.members[workspace.member.as_ref().unwrap()]
        .content
        .clone();
    let (root_hash, encoded) = content.inventory().unwrap().encode().unwrap();
    let entries = BTreeMap::from([(
        root_hash,
        Library {
            content,
            encoded: encoded.into(),
        },
    )]);
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    fs::write(
        archive,
        PackageArchive::encode(root_hash, &entries, None).unwrap(),
    )
    .unwrap();
    root_hash
}

fn run_cli_raw(
    driver: &Path,
    root: &Path,
    directory: &Path,
    flags: &[&str],
    status: i32,
) -> (Vec<u8>, Vec<u8>) {
    let output = Command::new(driver)
        .args(flags)
        .arg(directory)
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cli-cache"))
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(status),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.stdout, output.stderr)
}

#[test]
fn d6_cli_editable_vs_pinned_package_call_comparison_parity_and_shift() {
    let driver = driver();
    let harness_source = concat!(
        "// 😀\n",
        "pub fn dispatch[T](use_it: StaticFn[fn(mut T) -> ()], make: StaticFn[fn() -> T]) {}\n",
        "pub fn work() {}\n",
        "fn secret() {}\n",
    );
    let app_source = concat!(
        "// 😀\r\n",
        "fn consume(mut x: u32) {}\r\n",
        "fn make() -> u64 { 1 }\r\n",
        "fn entry() { harness.dispatch(code.describe(consume), code.describe(make)) }\r\n",
        "fn lookup() { let _ = code.describe(harness.wrok); let _ = code.describe(harness.secret) }\r\n",
    );

    let mut by_mode = Vec::new();
    for pinned in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let app_dir = workspace.join("app");
        let app_file = app_dir.join("main.hirsel");
        let pkg_store = root.join("packages");
        let scratch = root.join("store");

        if pinned {
            let archive = app_dir.join("harness.hpkg");
            let pin = named_package_archive(
                &root,
                "harness-src",
                &archive,
                "fixture.test/harness",
                "harness",
                harness_source,
            );
            write(
                &workspace.join("hirsel.hcfg"),
                "pkg_v1.Workspace(members: [\"app\"])\n",
            );
            write(
                &app_dir.join("hirsel.hcfg"),
                &manifest("local/app", "main").replace(
                    "dependencies: []",
                    &format!(
                        r#"dependencies: [("harness", Published(package: "fixture.test/harness", major: 1, root: "{pin}", locator: Archive("harness.hpkg"), authority: []))]"#
                    ),
                ),
            );
        } else {
            write(
                &workspace.join("hirsel.hcfg"),
                "pkg_v1.Workspace(members: [\"app\", \"harness\"])\n",
            );
            write(
                &app_dir.join("hirsel.hcfg"),
                &manifest("local/app", "main").replace(
                    "dependencies: []",
                    r#"dependencies: [("harness", Path(package: "fixture.test/harness", major: 1, path: "../harness", authority: []))]"#,
                ),
            );
            write(
                &workspace.join("harness/hirsel.hcfg"),
                &source_manifest("fixture.test/harness", "main", "harness"),
            );
            write(&workspace.join("harness/main.hirsel"), harness_source);
        }
        write(&app_file, app_source);
        cli(
            &driver,
            &root,
            &workspace,
            &["lock", "--package-store", pkg_store.to_str().unwrap()],
            0,
        );

        let check_json = || -> Value {
            let (stdout, _) = run_cli_raw(
                &driver,
                &root,
                &app_dir,
                &[
                    "check",
                    "--frozen",
                    "--json",
                    "--package-store",
                    pkg_store.to_str().unwrap(),
                    "--store",
                    scratch.to_str().unwrap(),
                ],
                1,
            );
            serde_json::from_slice(&stdout).unwrap()
        };

        let cold = check_json();
        let warm = check_json();
        assert_eq!(cold["diagnostics"], warm["diagnostics"], "pinned={pinned}");

        let diags = cold["diagnostics"].as_array().unwrap();
        assert_eq!(diags.len(), 3, "pinned={pinned}\n{cold}");

        let cmp_diag = diags
            .iter()
            .find(|d| d["rule"] == "LANG-11")
            .unwrap_or_else(|| panic!("missing LANG-11: {cold}"));
        let c = &cmp_diag["comparison"];
        assert_eq!(c["kind"], "repeated_parameter", "{cmp_diag}");
        assert_eq!(
            c["call"]["definition"],
            "fixture.test/harness@1/harness/dispatch"
        );
        assert_eq!(c["call"]["producer"], "core@1/code/describe");
        assert_eq!(c["call"]["ordinal"], 1);
        assert_eq!(c["origin"]["formal"], 0);
        assert_eq!(c["origin"]["other"], 0);
        assert_eq!(c["provided"]["value"], "u64");
        assert_eq!(c["expected"]["value"], "u32");
        assert_eq!(cmp_diag["primary"]["line"], 4);
        assert!(cmp_diag.get("fixes").is_none(), "{cmp_diag}");

        let missing = diags
            .iter()
            .find(|d| d["rule"] == "LANG-7")
            .unwrap_or_else(|| panic!("missing LANG-7: {cold}"));
        assert!(missing.get("fixes").is_none(), "{missing}");
        assert!(
            missing["available_members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["name"] == "work"),
            "{missing}"
        );

        let private = diags
            .iter()
            .find(|d| d["rule"] == "PROG-2")
            .unwrap_or_else(|| panic!("missing PROG-2: {cold}"));
        assert!(private.get("fixes").is_none(), "{private}");

        // Human CLI output preserves rule, leaf types, callback names and explain hint.
        let (human_out, human_err) = run_cli_raw(
            &driver,
            &root,
            &app_dir,
            &[
                "check",
                "--frozen",
                "--package-store",
                pkg_store.to_str().unwrap(),
                "--store",
                scratch.to_str().unwrap(),
            ],
            1,
        );
        let human = format!(
            "{}{}",
            String::from_utf8_lossy(&human_out),
            String::from_utf8_lossy(&human_err)
        );
        for needle in [
            "LANG-11",
            "u64",
            "u32",
            "consume",
            "make",
            "hirsel explain LANG-11",
            "LANG-7",
            "PROG-2",
        ] {
            assert!(
                human.contains(needle),
                "pinned={pinned} missing {needle} in:\n{human}"
            );
        }

        // Shift source lines by 1 with Unicode + CRLF and re-run warm check.
        write(&app_file, &format!("// λ\r\n{app_source}"));
        let shifted = check_json();
        let shifted_cmp = shifted["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["rule"] == "LANG-11")
            .unwrap();
        assert_eq!(shifted_cmp["comparison"], cmp_diag["comparison"]);
        assert_eq!(shifted_cmp["primary"]["line"], 5);
        for (a, b) in cmp_diag["secondary"]
            .as_array()
            .unwrap()
            .iter()
            .zip(shifted_cmp["secondary"].as_array().unwrap())
        {
            assert_eq!(a["label"], b["label"]);
            assert_eq!(a["role"], b["role"]);
            if a["site"]["module"] == "main.hirsel" {
                assert_eq!(a["site"]["line"].as_u64().unwrap() + 1, b["site"]["line"]);
            }
        }

        by_mode.push(cold["diagnostics"].clone());
    }

    let strip_rendered = |rows: &Value| -> Value {
        Value::Array(
            rows.as_array()
                .unwrap()
                .iter()
                .map(|row| {
                    let mut obj = row.as_object().unwrap().clone();
                    obj.remove("rendered");
                    Value::Object(obj)
                })
                .collect(),
        )
    };
    assert_eq!(
        strip_rendered(&by_mode[0]),
        strip_rendered(&by_mode[1]),
        "editable vs pinned machine diagnostic fields diverged"
    );
}

#[test]
fn d6_cli_fix_editable_vs_pinned_read_only_package() {
    let driver = driver();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    let app_dir = workspace.join("app");
    let app_file = app_dir.join("main.hirsel");
    let pkg_store = root.join("packages");
    let scratch = root.join("store");

    let harness_source = concat!(
        "pub fn run_one[T](work: fn(mut T) -> ()) {}\n",
        "pub fn work() {}\n",
        "fn secret() {}\n",
    );
    let archive = app_dir.join("harness.hpkg");
    let pin = named_package_archive(
        &root,
        "harness-src",
        &archive,
        "fixture.test/harness",
        "harness",
        harness_source,
    );
    write(
        &workspace.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"app\"])\n",
    );
    write(
        &app_dir.join("hirsel.hcfg"),
        &manifest("local/app", "main").replace(
            "dependencies: []",
            &format!(
                r#"dependencies: [("harness", Published(package: "fixture.test/harness", major: 1, root: "{pin}", locator: Archive("harness.hpkg"), authority: []))]"#
            ),
        ),
    );
    let initial_app = concat!(
        "fn edit(mut xs: List[u64]) { list.clear(xs) }\n",
        "fn consume(x: u32) {}\n",
        "fn entry() {\n",
        "    harness.run_one(consume);\n",
        "    let _ = code.describe(harness.wrok);\n",
        "    let _ = code.describe(harness.secret);\n",
        "}\n",
    );
    write(&app_file, initial_app);
    cli(
        &driver,
        &root,
        &workspace,
        &["lock", "--package-store", pkg_store.to_str().unwrap()],
        0,
    );
    let store_before = capture(&pkg_store);
    let archive_before = fs::read(&archive).unwrap();

    let (stdout, _) = run_cli_raw(
        &driver,
        &root,
        &app_dir,
        &[
            "fix",
            "--frozen",
            "--json",
            "--package-store",
            pkg_store.to_str().unwrap(),
            "--store",
            scratch.to_str().unwrap(),
        ],
        1,
    );
    let reply: Value = serde_json::from_slice(&stdout).unwrap();

    // Editable local file received ONLY the safe OWN-7 fix; unsafe callback/lookup lines stay untouched.
    let updated = fs::read_to_string(&app_file).unwrap();
    assert!(updated.contains("list.clear(mut xs)"), "{updated}");
    assert!(updated.contains("fn consume(x: u32) {}"), "{updated}");
    assert!(updated.contains("harness.wrok"), "{updated}");
    assert!(updated.contains("harness.secret"), "{updated}");

    // Pinned archive and package store are strictly untouched.
    assert_eq!(fs::read(&archive).unwrap(), archive_before);
    assert_eq!(capture(&pkg_store), store_before);

    let diags = reply["diagnostics"].as_array().unwrap();
    assert!(
        !diags.iter().any(|d| d["rule"] == "OWN-7"),
        "OWN-7 should be fixed: {reply}"
    );
    let cmp_diag = diags
        .iter()
        .find(|d| d["rule"] == "LANG-11")
        .unwrap_or_else(|| panic!("missing LANG-11: {reply}"));
    assert_eq!(
        cmp_diag["comparison"]["kind"], "parameter_mode",
        "{cmp_diag}"
    );
    assert!(diags.iter().any(|d| d["rule"] == "LANG-7"), "{reply}");
    assert!(diags.iter().any(|d| d["rule"] == "PROG-2"), "{reply}");
}

#[test]
fn d6_stdio_lsp_editable_vs_pinned_read_only_packages() {
    let driver = driver();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    let app_dir = workspace.join("app");
    let app_file = app_dir.join("main.hirsel");
    let editable_file = workspace.join("editable/main.hirsel");
    let cache = root.join("cache");
    let pkg_store = cache.join("hirsel/packages");
    let scratch = root.join("cli-store");

    let dep_source = concat!(
        "// 😀\n",
        "pub fn apply[T](work: fn(mut T) -> ()) {}\n",
        "pub fn value() -> u64 { 42u64 }\n",
    );
    let archive = app_dir.join("pinned.hpkg");
    let pin = named_package_archive(
        &root,
        "pinned-src",
        &archive,
        "fixture.test/pinned",
        "pinned",
        dep_source,
    );
    write(
        &workspace.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"app\", \"editable\"])\n",
    );
    write(
        &app_dir.join("hirsel.hcfg"),
        &manifest("local/app", "main").replace(
            "dependencies: []",
            &format!(
                r#"dependencies: [("editable", Path(package: "fixture.test/editable", major: 1, path: "../editable", authority: [])), ("pinned", Published(package: "fixture.test/pinned", major: 1, root: "{pin}", locator: Archive("pinned.hpkg"), authority: []))]"#
            ),
        ),
    );
    write(
        &workspace.join("editable/hirsel.hcfg"),
        &source_manifest("fixture.test/editable", "main", "editable"),
    );
    write(&editable_file, dep_source);

    let app_source = concat!(
        "// 😀\r\n",
        "fn consume(x: u32) {}\r\n",
        "fn edit(mut xs: List[u64]) { list.clear(xs) }\r\n",
        "fn call_editable() { editable.apply(consume) }\r\n",
        "fn call_pinned() { pinned.apply(consume) }\r\n",
        "fn vals() -> u64 { editable.value() + pinned.value() }\r\n",
    );
    write(&app_file, app_source);
    cli(
        &driver,
        &root,
        &workspace,
        &["lock", "--package-store", pkg_store.to_str().unwrap()],
        0,
    );

    let (cli_stdout, _) = run_cli_raw(
        &driver,
        &root,
        &app_dir,
        &[
            "check",
            "--frozen",
            "--json",
            "--package-store",
            pkg_store.to_str().unwrap(),
            "--store",
            scratch.to_str().unwrap(),
        ],
        1,
    );
    let cli_json: Value = serde_json::from_slice(&cli_stdout).unwrap();
    let cli_diags = cli_json["diagnostics"].as_array().unwrap();
    assert_eq!(cli_diags.len(), 3, "{cli_json}");

    let workspace_base = capture(&workspace);
    let cache_base = capture(&cache);

    for encoding in ["utf-16", "utf-8"] {
        let mut client = Client::start(&driver, &root, &cache);
        let general = if encoding == "utf-16" {
            json!({})
        } else {
            json!({"positionEncodings": ["utf-8"]})
        };
        client.request(
            1,
            "initialize",
            json!({
                "rootUri": file_uri(&workspace),
                "capabilities": {
                    "general": general,
                    "textDocument": {
                        "definition": {"linkSupport": true},
                        "publishDiagnostics": {"relatedInformation": true}
                    }
                }
            }),
        );
        let init = client.response(1);
        assert_eq!(init["result"]["capabilities"]["positionEncoding"], encoding);

        client.open(&app_file, app_source);
        let published = client.diagnostics(&app_file, Some(1));
        let lsp_diags = published.as_array().unwrap();
        assert_eq!(lsp_diags.len(), cli_diags.len(), "{published}\n{cli_json}");

        // Exact CLI JSON <-> LSP comparison parity for both editable and pinned packages.
        for cli_d in cli_diags {
            let line = cli_d["primary"]["line"].as_u64().unwrap();
            let live = lsp_diags
                .iter()
                .find(|d| d["data"]["primary"]["line"] == line && d["code"] == cli_d["rule"])
                .unwrap_or_else(|| panic!("missing line {line} in {published}"));
            for field in ["rule", "primary", "comparison"] {
                assert_eq!(live["data"][field], cli_d[field], "{encoding} {field}");
            }
        }
        let editable_diag = lsp_diags
            .iter()
            .find(|d| {
                d["data"]["comparison"]["call"]["definition"]
                    == "fixture.test/editable@1/editable/apply"
            })
            .unwrap_or_else(|| panic!("missing editable comparison: {published}"));
        let pinned_diag = lsp_diags
            .iter()
            .find(|d| {
                d["data"]["comparison"]["call"]["definition"]
                    == "fixture.test/pinned@1/pinned/apply"
            })
            .unwrap_or_else(|| panic!("missing pinned comparison: {published}"));
        assert_eq!(
            editable_diag["data"]["comparison"]["kind"],
            "parameter_mode"
        );
        assert_eq!(pinned_diag["data"]["comparison"]["kind"], "parameter_mode");

        // Navigability vs writability: definition on editable jumps into workspace,
        // definition on pinned materializes a read-only immutable file outside workspace.
        let lines: Vec<_> = app_source.split("\r\n").collect();
        let query = |row: usize, word: &str| {
            json!({
                "textDocument": {"uri": file_uri(&app_file)},
                "position": point(lines[row], lines[row].rfind(word).unwrap(), row, encoding)
            })
        };
        client.request(2, "textDocument/definition", query(3, "apply"));
        let ed_def = client.response(2);
        assert_eq!(ed_def["result"][0]["targetUri"], file_uri(&editable_file));

        client.request(3, "textDocument/definition", query(4, "apply"));
        let pin_def = client.response(3);
        let pinned_target =
            crate::lsp::documents::file_path(pin_def["result"][0]["targetUri"].as_str().unwrap())
                .unwrap();
        assert!(!pinned_target.starts_with(&workspace));
        assert!(pinned_target.metadata().unwrap().permissions().readonly());
        assert_eq!(fs::read_to_string(&pinned_target).unwrap(), dep_source);

        // Editable package allows rename; pinned read-only package refuses rename.
        client.open(&editable_file, dep_source);
        assert_eq!(client.diagnostics(&editable_file, Some(1)), json!([]));
        let ed_val_pos = json!({
            "textDocument": {"uri": file_uri(&app_file)},
            "position": point(lines[5], lines[5].find("value").unwrap(), 5, encoding)
        });
        client.request(5, "textDocument/prepareRename", ed_val_pos.clone());
        assert_eq!(client.response(5)["result"]["placeholder"], "value");
        let mut ed_rename = ed_val_pos;
        ed_rename["newName"] = json!("amount");
        client.request(6, "textDocument/rename", ed_rename);
        let ed_changes = client.response(6)["result"]["documentChanges"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(ed_changes.len(), 2);

        let pin_val_pos = json!({
            "textDocument": {"uri": file_uri(&app_file)},
            "position": point(lines[5], lines[5].rfind("value").unwrap(), 5, encoding)
        });
        client.request(7, "textDocument/prepareRename", pin_val_pos.clone());
        assert_eq!(client.response(7)["result"], Value::Null);
        let mut pin_rename = pin_val_pos;
        pin_rename["newName"] = json!("amount");
        client.request(8, "textDocument/rename", pin_rename);
        assert_eq!(client.response(8)["error"]["code"], -32602);

        // Code actions: safe OWN-7 offered on editable app; NO unsafe edit for LANG-11
        // against editable or pinned; NO codeAction or formatting on pinned read-only file.
        let ca_params = |path: &Path, row: usize| {
            json!({
                "textDocument": {"uri": file_uri(path)},
                "range": {"start": {"line": row, "character": 0}, "end": {"line": row + 1, "character": 0}},
                "context": {"diagnostics": [], "only": ["quickfix"]},
            })
        };
        client.request(9, "textDocument/codeAction", ca_params(&app_file, 2));
        let own_actions = client.response(9);
        assert_eq!(
            own_actions["result"][0]["title"], "Insert \"mut \" (OWN-7)",
            "{own_actions}"
        );
        for (id, row) in [(10, 3), (11, 4)] {
            client.request(id, "textDocument/codeAction", ca_params(&app_file, row));
            assert_eq!(client.response(id)["result"], json!([]));
        }
        client.open(&pinned_target, dep_source);
        client.request(12, "textDocument/codeAction", ca_params(&pinned_target, 1));
        assert_eq!(client.response(12)["result"], json!([]));
        client.request(
            13,
            "textDocument/formatting",
            json!({"textDocument": {"uri": file_uri(&pinned_target)}}),
        );
        assert_eq!(client.response(13)["result"], json!([]));

        // Live shifted lines rebind spans/lines while preserving comparison facts.
        let shifted = format!("// λ\r\n{app_source}");
        client.change(&app_file, 2, json!([{"text": shifted}]));
        let shifted_diags = client.diagnostics(&app_file, Some(2));
        let shifted_pinned = shifted_diags
            .as_array()
            .unwrap()
            .iter()
            .find(|d| {
                d["data"]["comparison"]["call"]["definition"]
                    == "fixture.test/pinned@1/pinned/apply"
            })
            .unwrap_or_else(|| panic!("missing shifted pinned diag: {shifted_diags}"));
        assert_eq!(
            shifted_pinned["data"]["comparison"],
            pinned_diag["data"]["comparison"]
        );
        assert_eq!(shifted_pinned["data"]["primary"]["line"], 6);
        assert_eq!(shifted_pinned["range"]["start"]["line"], 5);

        // Rapid replacement + stale suppression + clear when fixed.
        let fixed = app_source
            .replace("fn consume(x: u32)", "fn consume(mut x: u32)")
            .replace("list.clear(xs)", "list.clear(mut xs)");
        client.change(&app_file, 3, json!([{"text": "fn broken("}]));
        client.change(&app_file, 4, json!([{"text": fixed}]));
        client.request(14, "hirsel/testBarrier", Value::Null);
        assert_eq!(client.response(14)["error"]["code"], -32601);
        assert_eq!(client.diagnostics(&app_file, Some(4)), json!([]));

        client.close(&app_file);
        assert_eq!(client.diagnostics(&app_file, None), json!([]));
        client.close(&editable_file);
        assert_eq!(client.diagnostics(&editable_file, None), json!([]));
        client.shutdown(15);
    }

    assert_eq!(capture(&workspace), workspace_base);
    assert_eq!(capture(&cache), cache_base);
}
