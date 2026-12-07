use super::{
    Client, capture, cli, driver, file_uri, formatting_tests, has_rule, manifest, point,
    source_manifest, write,
};
use serde_json::{Value, json};
use std::fs;

#[test]
fn hcfg_queries_use_the_schema_and_unsaved_data_formatter() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = root.join("hirsel.hcfg");
    let mut client = Client::start(&driver(), &root, &root.join("cache"));
    client.request(1, "initialize", json!({}));
    assert!(client.response(1)["result"].is_object());
    let source = manifest("local/😀", "main");
    client.open(&path, &source);
    let at = |line: &str, needle: &str, advance: usize| {
        json!({
            "textDocument": {"uri": file_uri(&path)},
            "position": point(line, line.find(needle).unwrap() + advance, 0, "utf-16"),
        })
    };
    client.request(2, "textDocument/hover", at(&source, "version", 1));
    let hover = client.response(2)["result"]["contents"]["value"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        hover.contains("String") && hover.contains("Required"),
        "{hover}"
    );

    let keys = "pkg_v1.Package(name: \"local/app\", ";
    client.change(&path, 2, json!([{"text": keys}]));
    client.request(3, "textDocument/completion", at(keys, ", ", 2));
    let result = client.response(3);
    let labels = result["result"].as_array().unwrap();
    assert!(
        labels.iter().any(|item| item["label"] == "version"),
        "{result}"
    );
    assert!(
        labels.iter().all(|item| item["label"] != "name"),
        "{result}"
    );

    let cases = "pkg_v1.Package(charge: Ch";
    client.change(&path, 3, json!([{"text": cases}]));
    client.request(4, "textDocument/completion", at(cases, "Ch", 2));
    let result = client.response(4);
    assert_eq!(result["result"][0]["label"], "ChargeV1", "{result}");

    let unformatted = "user_v1.Config(  )";
    client.change(&path, 4, json!([{"text": unformatted}]));
    client.request(
        5,
        "textDocument/formatting",
        json!({"textDocument": {"uri": file_uri(&path)}}),
    );
    let result = client.response(5);
    let canonical = formatting_tests::apply_edits(unformatted, &result["result"], "utf-16");
    assert_eq!(canonical, "user_v1.Config()\n", "{result}");
    let range = json!({
        "textDocument": {"uri": file_uri(&path)},
        "range": {
            "start": {"line": 0, "character": 0},
            "end": point(unformatted, unformatted.len(), 0, "utf-16"),
        },
    });
    client.request(6, "textDocument/rangeFormatting", range.clone());
    let result = client.response(6);
    assert_eq!(
        formatting_tests::apply_edits(unformatted, &result["result"], "utf-16"),
        canonical,
        "{result}"
    );
    client.change(&path, 5, json!([{"text": canonical}]));
    client.request(7, "textDocument/rangeFormatting", range);
    assert_eq!(client.response(7)["result"], json!([]));
    client.shutdown(8);
}

#[test]
fn hcfg_manifest_overlay_controls_workspace_checks_and_exact_diagnostics() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("workspace");
    let path = workspace.join("hirsel.hcfg");
    let program = workspace.join("main.hirsel");
    let source = "fn broken() -> u64 { true }\n";
    let valid = manifest("local/app", "main");
    write(&path, &valid);
    write(&program, source);
    cli(&driver(), &root, &workspace, &["lock"], 0);
    fs::remove_file(&path).unwrap();
    let before = capture(&workspace);

    let mut client = Client::start(&driver(), &root, &root.join("cache"));
    client.request(1, "initialize", json!({}));
    assert!(client.response(1)["result"].is_object());
    client.open(&path, &valid);
    client.open(&program, source);
    assert_eq!(client.diagnostics(&path, Some(1)), json!([]));
    assert!(has_rule(&client.diagnostics(&program, Some(1)), "LANG-11"));

    let other_source = valid.replace("\"main.hirsel\"", "\"absent.hirsel\"");
    client.change(&path, 2, json!([{"text": other_source}]));
    client.diagnostics(&path, Some(2));
    let checked = client.diagnostics(&program, Some(1));
    assert!(checked.to_string().contains("absent.hirsel"), "{checked}");
    assert!(!has_rule(&checked, "LANG-11"), "{checked}");

    for (version, diagnostic, contents, needle) in [
        (3, "unknown field", valid.replace("charge: ChargeV1", "extra: ChargeV1"), "extra"),
        (4, "expected scalar literal", valid.replace("\"1.0.0\"", "true"), "true"),
        (5, "expected scalar literal", valid.replace("dependencies: []", "dependencies: [(\"dep\", Toolchain(package: \"local/dep\", major: 4294967296, authority: []))]"), "4294967296"),
    ] {
        client.change(&path, version, json!([{"text": contents}]));
        let diagnostics = client.diagnostics(&path, Some(version));
        let error = &diagnostics[0];
        assert!(error["message"].as_str().unwrap().contains(diagnostic), "{diagnostics}");
        let start = contents.find(needle).unwrap();
        assert_eq!(error["range"], json!({
            "start": point(&contents, start, 0, "utf-16"),
            "end": point(&contents, start + needle.len(), 0, "utf-16"),
        }));
    }

    let syntax = valid.replace("ChargeV1", "@");
    client.change(&path, 6, json!([{"text": syntax}]));
    let errors = client.diagnostics(&path, Some(6));
    let start = syntax.find('@').unwrap();
    assert!(
        errors
            .as_array()
            .unwrap()
            .iter()
            .any(|error| { error["range"]["start"] == point(&syntax, start, 0, "utf-16") }),
        "{errors}"
    );
    client.change(&path, 7, json!([{"text": valid}]));
    assert_eq!(client.diagnostics(&path, Some(7)), json!([]));
    assert!(has_rule(&client.diagnostics(&program, Some(1)), "LANG-11"));
    client.shutdown(2);
    assert_eq!(capture(&workspace), before);
}

#[test]
fn an_authority_refusal_sits_on_the_ceiling_it_exceeds() {
    let driver = driver();
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let app = root.join("app/main.hirsel");
    let app_manifest = root.join("app/hirsel.hcfg");
    let body = "pub fn main() -> Result[(), Exit] { let _ = dep.tick(); Ok(()) }";
    let declared = manifest("local/app", "main").replace(
        "dependencies: []",
        r#"dependencies: [("dep", Path(package: "fixture.test/lib", major: 1, path: "../lib", authority: []))]"#,
    );
    write(
        &root.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["app", "lib"])"#,
    );
    write(&app_manifest, &declared);
    write(
        &root.join("lib/hirsel.hcfg"),
        &source_manifest("fixture.test/lib", "main", "lib"),
    );
    write(
        &root.join("lib/main.hirsel"),
        "pub fn tick() -> (Clock, ClockHand) { provide.clock(0, 0) }",
    );
    write(&app, "pub fn main() -> Result[(), Exit] { Ok(()) }");
    cli(&driver, &root, &root, &["lock"], 0);

    let mut client = Client::start(&driver, &root, &root.join("cache"));
    client.request(1, "initialize", json!({}));
    assert!(client.response(1)["result"].is_object());
    client.open(&app_manifest, &declared);
    client.open(&app, body);
    let published = settled(&mut client, &app_manifest, 2);
    let diagnostics = &published["diagnostics"];
    let [refusal] = diagnostics.as_array().unwrap().as_slice() else {
        panic!("one manifest diagnostic: {diagnostics}");
    };
    let at = declared.find("authority: []").unwrap() + "authority: ".len();
    assert_eq!(refusal["code"], "CAP-10", "{refusal}");
    assert_eq!(
        refusal["range"],
        json!({
            "start": {"line": 0, "character": at},
            "end": {"line": 0, "character": at + 2},
        }),
        "{refusal}"
    );
    assert!(
        refusal["message"]
            .as_str()
            .unwrap()
            .contains("reaches Clock"),
        "{refusal}"
    );
    client.shutdown(3);
}

// HCFG-VALIDATE-6: `hirsel data check` and the editor read a document through
// one shared check. Every case below runs both and holds them to the same
// hand-derived (code, span) oracle, so a drift between the CLI and the editor
// (a different schema, budget, or root resolution) fails here.

const ORDERS: &str = "/// One order site.\n@validate(check_site)\ntype Site {\n    /// The site name.\n    name: String,\n    retries: u64,\n}\n\nfn check_site(s: Site, mut c: std.data.Check[Site]) -> () {\n    if s.retries > 8 {\n        let at = std.data.path(s, \"retries\")\n        std.data.issue(mut c, \"site.retries.range\", \"Use at most 8 retries\", at, None)\n    }\n}\n\npub fn site_schema() -> std.data.Witness[Site] { std.data.witness(\"orders_v1\") }\n";

fn orders_manifest(name: &str) -> String {
    manifest(name, "main").replace(
        "dependencies: []",
        "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], schemas: Some([(\"orders_v1.Site\", \"main.site_schema\")])",
    )
}

/// An LSP position of a byte offset in a multi-line text, in UTF-16 units.
fn position(text: &str, offset: usize) -> serde_json::Value {
    let line_start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    json!({
        "line": text[..offset].matches('\n').count(),
        "character": text[line_start..offset].encode_utf16().count(),
    })
}

/// The span of the `nth` occurrence of `needle`, or the empty span just
/// before it when `empty`.
fn span(text: &str, needle: &str, nth: usize, empty: bool) -> (usize, usize) {
    let start = text.match_indices(needle).nth(nth).unwrap().0;
    (start, if empty { start } else { start + needle.len() })
}

/// `hirsel data check --json` of `file`, exiting with `status`.
fn data_check(
    root: &std::path::Path,
    file: &std::path::Path,
    flags: &[&str],
    status: i32,
) -> serde_json::Value {
    let mut args = vec!["data", "check", "--json"];
    args.extend(flags);
    let output = std::process::Command::new(driver())
        .args(&args)
        .arg(file)
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cli-cache"))
        .output()
        .unwrap();
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    assert_eq!(output.status.code(), Some(status), "{envelope}");
    assert_eq!(envelope["v"], 2, "{envelope}");
    assert_eq!(envelope["command"], "data check", "{envelope}");
    envelope["result"].clone()
}

#[test]
fn data_check_reports_a_located_unknown_field_edit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let path = root.join("hirsel.hcfg");
    let valid = manifest("local/app", "main")
        .replace("name:", "\r\n  name:")
        .replace(", version:", ",\r\n  version:");
    let mut text = valid.replace("name:", "nmae:");
    write(&path, &text);
    let output = cli(&driver(), root, &path, &["data", "check", "--json"], 1);
    let envelope: Value = serde_json::from_slice(&output).unwrap();
    let diagnostic = envelope["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|diagnostic| diagnostic["rule"] == "data.unknown_field")
        .expect("unknown-field diagnostic");
    let site = &diagnostic["primary"];
    assert_eq!(site["line"], 2, "{diagnostic}");
    assert_eq!(site["column"], 3, "{diagnostic}");
    assert_eq!(site["end_line"], 2, "{diagnostic}");
    assert_eq!(site["end_column"], 7, "{diagnostic}");
    assert!(
        site["line_text"].as_str().unwrap().starts_with("  nmae:"),
        "{diagnostic}"
    );
    let fixes = diagnostic["fixes"].as_array().expect("spelling fix");
    let [fix] = fixes.as_slice() else {
        panic!("one fix: {fixes:?}")
    };
    assert_eq!(fix["applicability"], "maybe");
    let [edit] = fix["edits"].as_array().unwrap().as_slice() else {
        panic!("one edit: {fix}")
    };
    assert_eq!(edit["module"], path.to_str().unwrap());
    assert_eq!(edit["line"], site["line"]);
    assert_eq!(edit["column"], site["column"]);
    assert_eq!(edit["end_line"], site["end_line"]);
    assert_eq!(edit["end_column"], site["end_column"]);
    let start = edit["span"]["start"].as_u64().unwrap() as usize;
    let end = edit["span"]["end"].as_u64().unwrap() as usize;
    assert_eq!(&text[start..end], edit["old"].as_str().unwrap());
    text.replace_range(start..end, edit["text"].as_str().unwrap());
    assert_eq!(text, valid);
    write(&path, &text);
    cli(&driver(), root, &path, &["data", "check", "--json"], 0);
}

#[test]
fn data_check_applies_lock_row_semantics() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let path = root.join("hirsel.lock");
    let lock = r#"pkg_v1.Lock(packages: [("std@1", LockRow(kind: Toolchain, edges: ["store@1", "store@1"]))])"#;
    fs::write(&path, lock).unwrap();
    let report = data_check(root, &path, &[], 1);
    assert_eq!(report["issues"][0]["code"], "lock.row", "{report}");
    assert_eq!(
        report["issues"][0]["message"],
        "std@1: duplicate edge store@1"
    );

    fs::write(&path, lock.replace(r#", "store@1""#, "")).unwrap();
    let report = data_check(root, &path, &[], 0);
    assert_eq!(report["verdict"], "valid");
}

/// Hold the CLI report and the editor's diagnostics of one document to the
/// same expected issues: (code, byte span) in the document.
fn agree(
    cli: &serde_json::Value,
    editor: &serde_json::Value,
    text: &str,
    expected: &[(&str, (usize, usize))],
) {
    let mut from_cli: Vec<(String, u64, u64)> = match cli["verdict"].as_str().unwrap() {
        "unresolved" => vec![(
            cli["unresolved"]["code"].as_str().unwrap().to_owned(),
            u64::MAX,
            u64::MAX,
        )],
        "unavailable" => vec![("data.unavailable".to_owned(), u64::MAX, u64::MAX)],
        _ => cli["issues"]
            .as_array()
            .map(|issues| {
                issues
                    .iter()
                    .map(|issue| {
                        (
                            issue["code"].as_str().unwrap().to_owned(),
                            issue["primary"]["start"].as_u64().unwrap(),
                            issue["primary"]["end"].as_u64().unwrap(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default(),
    };
    let mut want: Vec<(String, u64, u64)> = expected
        .iter()
        .map(|(code, (start, end))| {
            let unspanned = code.starts_with("data.root.") || *code == "data.unavailable";
            if unspanned {
                (code.to_string(), u64::MAX, u64::MAX)
            } else {
                (code.to_string(), *start as u64, *end as u64)
            }
        })
        .collect();
    from_cli.sort();
    want.sort();
    assert_eq!(from_cli, want, "{cli}");
    let mut from_editor: Vec<(String, serde_json::Value)> = editor
        .as_array()
        .unwrap()
        .iter()
        .map(|diagnostic| {
            (
                diagnostic["code"].as_str().unwrap_or("").to_owned(),
                diagnostic["range"].clone(),
            )
        })
        .collect();
    let mut want: Vec<(String, serde_json::Value)> = expected
        .iter()
        .map(|(code, (start, end))| {
            (
                code.to_string(),
                json!({"start": position(text, *start), "end": position(text, *end)}),
            )
        })
        .collect();
    from_editor.sort_by_key(|(code, range)| (code.clone(), range.to_string()));
    want.sort_by_key(|(code, range)| (code.clone(), range.to_string()));
    assert_eq!(from_editor, want, "{editor}");
}

/// Catches: a registered root read with a different schema, budget or span
/// table in the editor than in `hirsel data check`; a rule issue, a renamed
/// field, or a Unicode/CRLF document positioned differently by the two; an
/// unsaved schema edit ignored by the editor; and hover or definition that
/// do not follow the schema's own declarations.
#[test]
fn registered_root_cli_and_editor_agree() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("orders");
    let schema = workspace.join("main.hirsel");
    let doc = workspace.join("site.hcfg");
    write(
        &workspace.join("hirsel.hcfg"),
        &orders_manifest("local/orders"),
    );
    write(&schema, ORDERS);
    cli(&driver(), &root, &workspace, &["lock"], 0);

    let valid = "orders_v1.Site(name: \"north\", retries: 3)\n";
    let rule = "orders_v1.Site(name: \"north\", retries: 9)\n";
    let renamed = "orders_v1.Site(title: \"north\", retries: 3)\n";
    let unicode = "orders_v1.Site(\r\n    name: \"café 😀\",\r\n    retries: 12,\r\n)\r\n";
    let cases: [(&str, i32, Vec<(&str, (usize, usize))>); 4] = [
        (valid, 0, vec![]),
        (
            rule,
            1,
            vec![("site.retries.range", span(rule, "9", 0, false))],
        ),
        (
            renamed,
            1,
            vec![
                ("data.unknown_field", span(renamed, "title", 0, false)),
                ("data.missing_field", span(renamed, ")", 0, true)),
            ],
        ),
        (
            unicode,
            1,
            vec![("site.retries.range", span(unicode, "12", 0, false))],
        ),
    ];

    let mut client = Client::start(&driver(), &root, &root.join("cache"));
    client.request(1, "initialize", json!({}));
    assert!(client.response(1)["result"].is_object());
    client.open(&doc, valid);
    assert_eq!(client.diagnostics(&doc, Some(1)), json!([]));
    for (version, (text, status, expected)) in (2..).zip(&cases) {
        write(&doc, text);
        let report = data_check(&root, &doc, &[], *status);
        client.change(&doc, version, json!([{"text": text}]));
        let editor = client.diagnostics(&doc, Some(version));
        agree(&report, &editor, text, expected);
    }
    // The CLI's line and character column of the CRLF case, by hand: line 3,
    // after four spaces and `retries: `.
    let report = data_check(&root, &doc, &[], 1);
    assert_eq!(
        (
            &report["issues"][0]["primary"]["line"],
            &report["issues"][0]["primary"]["column"]
        ),
        (&json!(3), &json!(14))
    );

    // Hover and definition read the schema's own declaration.
    client.change(&doc, 10, json!([{"text": valid}]));
    assert_eq!(client.diagnostics(&doc, Some(10)), json!([]));
    let on_name = json!({"textDocument": {"uri": file_uri(&doc)}, "position": position(valid, valid.find("name").unwrap() + 1)});
    client.request(2, "textDocument/hover", on_name.clone());
    let hover = client.response(2);
    let value = hover["result"]["contents"]["value"].as_str().unwrap();
    assert!(value.ends_with("The site name."), "{hover}");
    client.request(3, "textDocument/definition", on_name.clone());
    let target = client.response(3);
    // The field declaration, not the word in its doc comment.
    let (start, _) = span(ORDERS, "name:", 0, false);
    let end = start + "name".len();
    assert_eq!(
        target["result"][0],
        json!({"uri": file_uri(&schema), "range": {"start": position(ORDERS, start), "end": position(ORDERS, end)}}),
        "{target}"
    );

    // An unsaved schema rename and the document edit that follows it: the
    // editor reads the schema text it holds, not the file.
    client.open(&schema, ORDERS);
    let renamed_schema = ORDERS.replace("    name: String", "    title: String");
    client.change(&schema, 2, json!([{"text": renamed_schema}]));
    let stale = settled(&mut client, &doc, 4);
    assert_eq!(stale["version"], 10, "{stale}");
    let stale = stale["diagnostics"].clone();
    agree(
        &json!({"verdict": "invalid", "issues": [
            {"code": "data.unknown_field", "primary": {"start": span(valid, "name", 0, false).0, "end": span(valid, "name", 0, false).1}},
            {"code": "data.missing_field", "primary": {"start": span(valid, ")", 0, true).0, "end": span(valid, ")", 0, true).1}},
        ]}),
        &stale,
        valid,
        &[
            ("data.unknown_field", span(valid, "name", 0, false)),
            ("data.missing_field", span(valid, ")", 0, true)),
        ],
    );
    let retitled = valid.replace("name:", "title:");
    client.change(&doc, 11, json!([{"text": retitled}]));
    assert_eq!(client.diagnostics(&doc, Some(11)), json!([]));
    client.shutdown(5);
}

/// The last diagnostics published for `doc` before query `id` (a hover on
/// it) is answered: queries wait for the current generation, so this is
/// the current generation's publication.
fn settled(client: &mut Client, doc: &std::path::Path, id: u64) -> serde_json::Value {
    let at =
        json!({"textDocument": {"uri": file_uri(doc)}, "position": {"line": 0, "character": 0}});
    client.request(id, "textDocument/hover", at);
    let mut last = None;
    loop {
        let message = client.receive();
        if message["id"] == id {
            return last.expect("the current generation is published before the query is answered");
        }
        if message["params"]["uri"] == file_uri(doc) {
            last = Some(message["params"].clone());
        }
    }
}

/// Catches: a broken schema package, an ambiguous registration, or a
/// document with no workspace answered with some schema anyway (a stale or
/// guessed verdict) instead of its own refusal, in either tool; and
/// `--package` not selecting among owners through the real loader.
#[test]
fn unresolved_and_unavailable_roots_cli_and_editor_agree() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let valid = "orders_v1.Site(name: \"north\", retries: 3)\n";
    let head = |text: &str| span(text, "orders_v1.Site", 0, false);

    // Two members register the same root.
    let shared = root.join("shared");
    write(
        &shared.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"a\", \"b\"])\n",
    );
    for name in ["a", "b"] {
        write(
            &shared.join(name).join("hirsel.hcfg"),
            &orders_manifest(&format!("local/{name}")),
        );
        write(&shared.join(name).join("main.hirsel"), ORDERS);
    }
    cli(&driver(), &root, &shared, &["lock"], 0);
    let ambiguous = shared.join("site.hcfg");
    write(&ambiguous, valid);

    // A root no workspace can register.
    let loose = root.join("loose").join("site.hcfg");
    write(&loose, valid);

    // A schema package that does not check.
    let broken = root.join("broken");
    write(
        &broken.join("hirsel.hcfg"),
        &orders_manifest("local/broken"),
    );
    write(&broken.join("main.hirsel"), ORDERS);
    cli(&driver(), &root, &broken, &["lock"], 0);
    let broken_schema = ORDERS.replace("if s.retries > 8", "if s.retries > true");
    write(&broken.join("main.hirsel"), &broken_schema);
    let unavailable = broken.join("site.hcfg");
    write(&unavailable, valid);

    let mut client = Client::start(&driver(), &root, &root.join("cache"));
    client.request(1, "initialize", json!({}));
    assert!(client.response(1)["result"].is_object());
    for (doc, status, code) in [
        (&ambiguous, 4, "data.root.ambiguous"),
        (&loose, 4, "data.root.no_workspace"),
        (&unavailable, 5, "data.unavailable"),
    ] {
        let report = data_check(&root, doc, &[], status);
        client.open(doc, valid);
        let editor = client.diagnostics(doc, Some(1));
        agree(&report, &editor, valid, &[(code, head(valid))]);
    }
    let selected = data_check(&root, &ambiguous, &["--package", "local/b"], 0);
    assert_eq!(selected["schema"]["package"], "local/b@1", "{selected}");
    client.shutdown(2);
}

/// Catches: a built-in root that drifts between the CLI and the editor, and
/// hover or definition that stop reading the shipped schema source.
#[test]
fn built_in_root_cli_and_editor_agree() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let doc = root.join("tools").join("operator.hcfg");
    let text = "user_v1.Config(routes: [], bogus: true)\n";
    write(&doc, text);
    let report = data_check(&root, &doc, &[], 1);
    let mut client = Client::start(&driver(), &root, &root.join("cache"));
    client.request(1, "initialize", json!({}));
    assert!(client.response(1)["result"].is_object());
    client.open(&doc, text);
    let editor = client.diagnostics(&doc, Some(1));
    agree(
        &report,
        &editor,
        text,
        &[("data.unknown_field", span(text, "bogus", 0, false))],
    );

    let on_routes = json!({"textDocument": {"uri": file_uri(&doc)}, "position": position(text, text.find("routes").unwrap() + 2)});
    client.request(2, "textDocument/hover", on_routes.clone());
    let hover = client.response(2);
    assert!(
        hover["result"]["contents"]["value"]
            .as_str()
            .unwrap()
            .ends_with("Registry routes for matching package name prefixes."),
        "{hover}"
    );
    client.request(3, "textDocument/definition", on_routes);
    let target = client.response(3);
    let location = &target["result"][0];
    let path = super::super::documents::file_path(location["uri"].as_str().unwrap()).unwrap();
    let shipped = fs::read_to_string(&path).unwrap();
    // The field's own name, not the word in its doc comment.
    let start = shipped.find("routes:").unwrap();
    let end = start + "routes".len();
    assert_eq!(
        location["range"],
        json!({"start": position(&shipped, start), "end": position(&shipped, end)}),
        "{target}"
    );
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    client.shutdown(4);
}

/// The law: a later version's verdict is never replaced by an earlier
/// one's. Version N is valid and N+1 is invalid, sent back to back; the last
/// publication before a later query is answered must be N+1's failure. A
/// server that published N's success after N+1's failure fails here.
/// Also: a query queued behind a running check is cancelled with -32800.
#[test]
fn registered_root_later_failure_is_never_replaced_by_earlier_success() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("orders");
    let doc = workspace.join("site.hcfg");
    write(
        &workspace.join("hirsel.hcfg"),
        &orders_manifest("local/orders"),
    );
    write(&workspace.join("main.hirsel"), ORDERS);
    cli(&driver(), &root, &workspace, &["lock"], 0);
    let valid = "orders_v1.Site(name: \"north\", retries: 3)\n";
    let invalid = "orders_v1.Site(name: \"north\", retries: 9)\n";

    let mut client = Client::start(&driver(), &root, &root.join("cache"));
    client.request(1, "initialize", json!({}));
    assert!(client.response(1)["result"].is_object());
    client.open(&doc, invalid);
    // Queued behind the first (cold) check of the schema package.
    let query = json!({"textDocument": {"uri": file_uri(&doc)}, "position": position(valid, 1)});
    client.request(2, "textDocument/hover", query.clone());
    client.notify("$/cancelRequest", json!({"id": 2}));
    assert_eq!(client.response(2)["error"]["code"], -32800);
    client.diagnostics(&doc, Some(1));

    for round in 0..4i64 {
        let base = 2 + round * 2;
        client.change(&doc, base, json!([{"text": valid}]));
        client.change(&doc, base + 1, json!([{"text": invalid}]));
        let last = settled(&mut client, &doc, 10 + round as u64);
        assert_eq!(last["version"], base + 1, "{last}");
        assert_eq!(
            last["diagnostics"][0]["code"], "site.retries.range",
            "{last}"
        );
    }
    client.shutdown(20);
}
