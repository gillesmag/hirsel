//! Code action, inlay hint and completion ordering queries over the stdio
//! editor: what the compiler offers, what the editor renders.
use super::*;

#[path = "package_mode_tests.rs"]
mod package_mode_tests;

#[test]
fn stdio_shadow_references_and_rename_select_one_declaration() {
    let app_source = format!("{P1_APP}fn shadow(n: u64) -> u64 {{ let n = n + 1; n }}\n");
    p1(&app_source, LIB_GOOD, |client, app, _, source| {
        let row = source.lines().count() - 1;
        let line = source.lines().last().unwrap();
        let starts = |sites: &Value| {
            sites
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["range"]["start"]["character"].as_u64().unwrap() as usize)
                .collect::<Vec<_>>()
        };
        for (id, used, decl) in [(2, "n +", "n:"), (3, "n }", "n =")] {
            let expected = [line.find(decl).unwrap(), line.find(used).unwrap()];
            let mut query = at(app, source, row, used);
            query["context"] = json!({"includeDeclaration": true});
            client.request(id, "textDocument/references", query);
            assert_eq!(starts(&client.response(id)["result"]), expected);
            let mut query = at(app, source, row, used);
            query["newName"] = json!("fresh");
            client.request(id + 10, "textDocument/rename", query);
            assert_eq!(
                starts(&client.response(id + 10)["result"]["documentChanges"][0]["edits"]),
                expected
            );
        }
    });
}

#[test]
fn stdio_semantic_tokens_use_the_latest_text_during_a_syntax_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let cache = root.join("cache");
    fs::create_dir(&cache).unwrap();
    let path = root.join("paint.hirsel");
    let mut client = Client::start(&driver(), &root, &cache);
    client.request(
        1,
        "initialize",
        json!({
            "rootUri": file_uri(&root),
            "capabilities": {"general": {"positionEncodings": ["utf-16"]}},
        }),
    );
    let reply = client.response(1);
    assert_eq!(
        reply["result"]["capabilities"]["semanticTokensProvider"]["full"],
        true
    );
    let query = json!({"textDocument": {"uri": file_uri(&path)}});
    client.open(&path, "fn paint() { 7u64 }\n");
    client.request(2, "textDocument/semanticTokens/full", query.clone());
    assert_eq!(
        client.response(2)["result"]["data"],
        json!([0, 0, 2, 0, 0, 0, 3, 5, 1, 0, 0, 10, 4, 4, 0,])
    );
    client.change(&path, 2, json!([{"text": "fn paint() { \"🚲\"; 4u64"}]));
    client.request(3, "textDocument/semanticTokens/full", query);
    assert_eq!(
        client.response(3)["result"]["data"],
        json!([0, 0, 2, 0, 0, 0, 3, 5, 1, 0, 0, 10, 4, 5, 0, 0, 6, 4, 4, 0,])
    );
    client.shutdown(4);
}

#[test]
fn stdio_signature_help_and_deferred_fixes_follow_the_current_document() {
    {
        let mut state = super::super::State::default();
        state.inputs.generation = 1;
        state.snapshot = Some(super::super::EditorSnapshot::open_documents(
            state.inputs.clone(),
        ));
        let mut stale = super::super::code_actions::Verdicts::new();
        stale.insert(
            super::super::code_actions::OfferId(0, 0, 0),
            (
                hirsel_envelope::Verified {
                    answered: true,
                    introduced: vec![],
                },
                true,
            ),
        );
        state.invalidate();
        state.publish_verdicts(1, stale);
        assert!(state.snapshot.unwrap().verdicts.is_empty());
    }
    let app = format!(
        "{P1_APP}fn combine(first: u64, second: u64) -> u64 {{ first + second }}\nfn call() -> u64 {{ combine(width(4u64), 5u64) }}\nfn empty() {{}}\nfn call_empty() {{ empty() }}\n"
    );
    let lib = format!(
        "{LIB_GOOD}\nfn edit(mut xs: List[u64]) {{ list.clear(xs) }}\npub const cart: bool = true\npub const carte: u64 = 4u64\n"
    );
    let capabilities = json!({"textDocument": {
        "codeAction": {"dataSupport": true, "resolveSupport": {"properties": ["edit"]}},
        "signatureHelp": {"signatureInformation": {"parameterInformation": {"labelOffsetSupport": true}}},
    }});
    p1_with_capabilities(&app, &lib, capabilities, |client, app, library, source| {
        client.request(
            2,
            "textDocument/signatureHelp",
            at(app, source, P1_APP.lines().count() + 1, "5u64"),
        );
        let reply = client.response(2);
        assert_eq!(reply["result"]["activeParameter"], 1, "{reply}");
        let signature = &reply["result"]["signatures"][0];
        let label = signature["label"].as_str().unwrap();
        assert!(label.contains("combine("), "{reply}");
        for (parameter, expected) in signature["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .zip(["first: u64", "second: u64"])
        {
            let range = parameter["label"].as_array().unwrap();
            let start = range[0].as_u64().unwrap() as usize;
            let end = range[1].as_u64().unwrap() as usize;
            let utf16: Vec<_> = label.encode_utf16().collect();
            assert_eq!(String::from_utf16(&utf16[start..end]).unwrap(), expected);
        }
        assert_eq!(signature["parameters"].as_array().unwrap().len(), 2);
        client.request(
            7,
            "textDocument/signatureHelp",
            at(app, source, P1_APP.lines().count() + 3, ") }"),
        );
        assert_eq!(client.response(7)["result"], Value::Null);

        let tail = "fn unfinished() { combine(width(4u64),";
        client.change(app, 2, json!([{"text": format!("{source}{tail}")}]));
        client.request(
            3,
            "textDocument/signatureHelp",
            json!({
                "textDocument": {"uri": file_uri(app)},
                "position": {"line": source.lines().count(), "character": tail.len()},
            }),
        );
        let reply = client.response(3);
        assert_eq!(reply["result"]["activeParameter"], 1, "{reply}");

        client.request(
            4,
            "textDocument/codeAction",
            json!({
                "textDocument": {"uri": file_uri(library)},
                "range": {"start": {"line": 1, "character": 0}, "end": {"line": 2, "character": 0}},
                "context": {"diagnostics": [], "only": ["quickfix"]},
            }),
        );
        let reply = client.response(4);
        let action = reply["result"][0].clone();
        assert_eq!(action["title"], "Insert \"mut \" (OWN-7)", "{reply}");
        assert!(action.get("edit").is_none(), "{reply}");
        client.request(5, "codeAction/resolve", action.clone());
        let reply = client.response(5);
        let changes = &reply["result"]["edit"]["documentChanges"][0];
        assert_eq!(
            changes["textDocument"],
            json!({"uri": file_uri(library), "version": 1}),
            "{reply}"
        );
        assert_eq!(changes["edits"][0]["newText"], "mut ");
        client.change(library, 2, json!([{"text": format!("{lib}\n")}]));
        client.request(6, "codeAction/resolve", action);
        assert_eq!(client.response(6)["error"]["code"], -32801);
        let call = "fn candidate() -> u64 { dep.carth }";
        let candidate = format!("{source}{call}\n");
        let row = candidate.lines().count() - 1;
        let params = json!({
            "textDocument": {"uri": file_uri(app)},
            "range": {"start": {"line": row, "character": 0}, "end": {"line": row, "character": call.len()}},
            "context": {"diagnostics": [], "only": ["quickfix"]},
        });
        client.change(app, 3, json!([{"text": candidate}]));
        client.request(20, "textDocument/codeAction", params.clone());
        let reply = client.response(20);
        let actions = reply["result"].as_array().unwrap();
        assert_eq!(actions.len(), 2, "{reply}");
        assert!(
            actions
                .iter()
                .all(|action| action["data"].get("verified").is_none()),
            "{reply}"
        );
        let early = actions[0].clone();
        client.request(21, "codeAction/resolve", early.clone());
        let before = client.response(21)["result"]["edit"].clone();
        assert!(!before.is_null());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let after = loop {
            client.request(22, "textDocument/codeAction", params.clone());
            let reply = client.response(22);
            if reply["result"][0]["data"].get("verified").is_some() {
                break reply;
            }
            assert!(std::time::Instant::now() < deadline, "no verdict: {reply}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(after["result"][0]["isPreferred"], true, "{after}");
        assert_eq!(after["result"][1]["isPreferred"], false, "{after}");
        assert_eq!(
            after["result"][1]["data"]["fix"], early["data"]["fix"],
            "{after}"
        );
        client.request(23, "codeAction/resolve", early.clone());
        assert_eq!(client.response(23)["result"]["edit"], before);

        client.change(
            app,
            4,
            json!([{"text": format!("{candidate}
")}]),
        );
        client.request(24, "textDocument/codeAction", params);
        let reply = client.response(24);
        assert!(
            reply["result"]
                .as_array()
                .unwrap()
                .iter()
                .all(|action| { action["data"].get("verified").is_none() }),
            "{reply}"
        );
        client.request(25, "codeAction/resolve", early);
        assert_eq!(client.response(25)["error"]["code"], -32801);

        let nested = "(".repeat(hirsel_core_syntax::PARSER_NESTING_LIMIT + 1);
        client.change(
            app,
            5,
            json!([{"text": format!("fn nested() {{ {nested}")}]),
        );
        let published = client.diagnostics(app, Some(5));
        let resource = entry(&published, "compiler_resource_refused");
        assert!(
            resource["codeDescription"]["href"]
                .as_str()
                .unwrap()
                .ends_with("#prog-6-one-meaning"),
            "{resource}"
        );
    });
}

#[test]
fn stdio_code_actions_use_compiler_applicability_and_versions() {
    let app = format!(
        "{P1_APP}fn literal() -> u64 {{ let x = 1; x }}\nfn missing(b: bool) -> u64 {{ match b {{ true => 1u64 }} }}\n"
    );
    let lib = format!("{LIB_GOOD}\nfn edit(mut xs: List[u64]) {{ list.clear(xs) }}\n");
    p1(&app, &lib, |client, app, library, _| {
        client.change(library, 7, json!([{"text": lib}]));
        let mut old = Value::Null;
        let params = |path: &Path, row, diagnostics: Value| {
            json!({
                "textDocument": {"uri": file_uri(path)}, "context": {"diagnostics": diagnostics},
                "range": {"start": {"line": row, "character": 0}, "end": {"line": row + 1, "character": 0}}
            })
        };
        for (id, path, row, version, applicability, preferred) in [
            (2, library, 1, 7, "safe", true),
            (3, app, 9, 1, "maybe", false),
            (4, app, 10, 1, "placeholder", false),
        ] {
            client.request(id, "textDocument/codeAction", params(path, row, json!([])));
            let reply = client.response(id);
            let action = &reply["result"][0];
            assert_eq!(action["data"]["applicability"], applicability, "{reply}");
            assert_eq!(action["isPreferred"], preferred);
            assert_eq!(
                action["edit"]["documentChanges"][0]["textDocument"],
                json!({"uri": file_uri(path), "version": version})
            );
            if id == 2 {
                old = action["diagnostics"].clone();
            }
        }
        client.change(library, 8, json!([{"text": format!("{lib}\n")}]));
        let mut stale = params(library, 1, old);
        stale["context"]["only"] = json!(["quickfix"]);
        client.request(5, "textDocument/codeAction", stale);
        assert_eq!(client.response(5)["result"], json!([]));
    });
}

#[test]
fn stdio_inlay_hints_are_range_filtered_and_generation_guarded() {
    p1(P1_APP, LIB_GOOD, |client, app, _, source| {
        let range = |row| json!({"start": {"line": row, "character": 0}, "end": {"line": row + 1, "character": 0}});
        client.request(
            2,
            "textDocument/inlayHint",
            json!({"textDocument": {"uri": file_uri(app)}, "range": range(8)}),
        );
        let reply = client.response(2);
        let hints = reply["result"]
            .as_array()
            .unwrap_or_else(|| panic!("{reply}"));
        assert_eq!(
            hints
                .iter()
                .map(|hint| hint["label"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [": u64", "amount:"]
        );
        client.change(app, 2, json!([{"text": format!("{source}\n")}]));
        client.request(3, "inlayHint/resolve", hints[0].clone());
        assert_eq!(client.response(3)["error"]["code"], -32601);
    });
}

#[test]
fn stdio_completion_sort_text_ranks_locals_first() {
    let app = concat!(
        "fn imported_use() -> u64 { dep.value() }\n",
        "fn local() -> u64 { let size = 1u64; size }\n",
        "fn sized() -> u64 { 2u64 }\n",
    );
    p1(app, LIB_GOOD, |client, app, _, source| {
        let sort_text = |reply: &Value, label: &str| {
            reply["result"]
                .as_array()
                .unwrap_or_else(|| panic!("{reply}"))
                .iter()
                .find(|item| item["label"] == label)
                .unwrap_or_else(|| panic!("missing {label} in {reply}"))["sortText"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        client.request(2, "textDocument/completion", at(app, source, 1, "size"));
        let reply = client.response(2);
        assert_eq!(sort_text(&reply, "size"), "0size");
        assert_eq!(sort_text(&reply, "sized"), "1sized");
        client.request(3, "textDocument/completion", at(app, source, 0, "value"));
        let reply = client.response(3);
        assert_eq!(sort_text(&reply, "value"), "2value");
    });
}

#[test]
fn stdio_document_highlight_filters_to_the_requested_document() {
    p1(P1_APP, LIB_GOOD, |client, app, lib, source| {
        client.request(
            2,
            "textDocument/documentHighlight",
            at(app, source, 2, "value"),
        );
        let reply = client.response(2);
        let hits = reply["result"]
            .as_array()
            .unwrap_or_else(|| panic!("{reply}"));
        assert_eq!(
            hits.iter()
                .map(|hit| hit["range"]["start"]["line"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [2, 3, 5]
        );
        assert!(hits.iter().all(|hit| hit["kind"] == 2));
        client.request(
            3,
            "textDocument/documentHighlight",
            at(lib, LIB_GOOD, 0, "value"),
        );
        let reply = client.response(3);
        let hits = reply["result"]
            .as_array()
            .unwrap_or_else(|| panic!("{reply}"));
        assert_eq!(hits.len(), 1, "{reply}");
        assert_eq!(hits[0]["kind"], 3);
        assert_eq!(hits[0]["range"], range_text(LIB_GOOD, "value", 0, "utf-16"));
    });
}

#[test]
fn stdio_source_fix_all_combines_disjoint_safe_fixes() {
    let lib = format!(
        "{LIB_GOOD}\nfn edit_one(mut xs: List[u64]) {{ list.clear(xs) }}\nfn edit_two(mut ys: List[u64]) {{ list.clear(ys) }}\n"
    );
    p1(P1_APP, &lib, |client, _, library, _| {
        client.change(library, 7, json!([{"text": lib}]));
        let params = |only: Value| {
            json!({
                "textDocument": {"uri": file_uri(library)},
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 3, "character": 0}},
                "context": {"diagnostics": [], "only": only},
            })
        };
        client.request(
            2,
            "textDocument/codeAction",
            params(json!(["source.fixAll"])),
        );
        let reply = client.response(2);
        let actions = reply["result"]
            .as_array()
            .unwrap_or_else(|| panic!("{reply}"));
        assert_eq!(actions.len(), 1, "{reply}");
        let action = &actions[0];
        assert_eq!(action["kind"], "source.fixAll");
        assert_eq!(action["diagnostics"].as_array().unwrap().len(), 2);
        assert_eq!(
            action["edit"]["documentChanges"][0]["textDocument"],
            json!({"uri": file_uri(library), "version": 7})
        );
        let edits = action["edit"]["documentChanges"][0]["edits"]
            .as_array()
            .unwrap();
        assert_eq!(edits.len(), 2, "{reply}");
        assert!(edits.iter().all(|edit| edit["newText"] == "mut "));
        client.request(3, "textDocument/codeAction", params(json!(["quickfix"])));
        let reply = client.response(3);
        let actions = reply["result"]
            .as_array()
            .unwrap_or_else(|| panic!("{reply}"));
        assert!(!actions.is_empty(), "{reply}");
        assert!(actions.iter().all(|action| action["kind"] == "quickfix"));
    });
}

#[test]
fn stdio_watch_comments_render_inline_eval_hints_and_hirsel_eval_request() {
    let app = concat!(
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
        "pub fn double(n: u64) -> u64 { n + n }\n",
        "//> 1u64 + 2u64\n",
        "//> main.double(4u64)\n",
    );
    p1(app, LIB_GOOD, |client, app_path, _, _| {
        let range =
            json!({"start": {"line": 0, "character": 0}, "end": {"line": 4, "character": 0}});
        client.request(
            2,
            "textDocument/inlayHint",
            json!({"textDocument": {"uri": file_uri(app_path)}, "range": range}),
        );
        let reply = client.response(2);
        let labels: Vec<&str> = reply["result"]
            .as_array()
            .unwrap_or_else(|| panic!("{reply}"))
            .iter()
            .filter_map(|hint| hint["label"].as_str())
            .collect();
        assert!(
            labels.contains(&" => 3"),
            "expected //> 1u64 + 2u64 watch hint, got {labels:?}"
        );
        assert!(
            labels.contains(&" => 8"),
            "expected //> main.double(4u64) watch hint, got {labels:?}"
        );

        // Editing `double` updates the watch hint from 8 to 12.
        let edited = app.replace("n + n", "n + n + n");
        client.change(app_path, 2, json!([{"text": edited}]));
        client.request(
            3,
            "textDocument/inlayHint",
            json!({"textDocument": {"uri": file_uri(app_path)}, "range": range}),
        );
        let reply2 = client.response(3);
        let labels2: Vec<&str> = reply2["result"]
            .as_array()
            .unwrap_or_else(|| panic!("{reply2}"))
            .iter()
            .filter_map(|hint| hint["label"].as_str())
            .collect();
        assert!(
            labels2.contains(&" => 12"),
            "expected updated //> main.double(4u64) hint => 12, got {labels2:?}"
        );

        // Custom LSP request `hirsel/eval` evaluates an expression against the edited overlay.
        client.request(
            4,
            "hirsel/eval",
            json!({
                "textDocument": {"uri": file_uri(app_path)},
                "expression": "main.double(5u64)",
            }),
        );
        let eval_reply = client.response(4);
        assert_eq!(eval_reply["result"]["status"], "complete", "{eval_reply}");
        assert_eq!(eval_reply["result"]["value"], "15", "{eval_reply}");
        assert_eq!(eval_reply["result"]["json"], json!(15), "{eval_reply}");
    });
}

#[test]
fn projects_unrequested_call_to_the_requested_callback_once() {
    use super::super::documents::{Document, Encoding};
    use super::super::workspace::{EditorInputs, EditorSession};
    use super::{cli, driver, file_uri, manifest, write};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = root.join("client.hirsel");
    let caller = root.join("main.hirsel");
    let source = "// 😀\r\npub fn consume(x: u32) {}\r\n";
    write(
        &root.join("hirsel.hcfg"),
        &manifest("local/app", "main").replace(
            r#"("main.hirsel", "main")"#,
            r#"("main.hirsel", "main"), ("client.hirsel", "client")"#,
        ),
    );
    write(
        &caller,
        "fn apply[T](work: fn(mut T) -> ()) {}\nfn entry() { apply(client.consume) }\n",
    );
    write(&path, source);
    cli(&driver(), &root, &root, &["lock"], 0);
    let mut session = EditorSession::new(hirsel_compiler_id::IDENTITY);
    let mut check = |generation, text: &str| {
        session.check(
            EditorInputs {
                generation,
                folders: None,
                overlay: std::collections::BTreeMap::from([(
                    path.clone(),
                    Document::open(file_uri(&path), generation as i64, text.to_owned()),
                )]),
                ..EditorInputs::default()
            },
            || false,
        )
    };
    let first = check(1, source);
    assert_eq!(first.diagnostics.len(), 1, "{:?}", first.diagnostic_status);
    let d = &first.diagnostics[0];
    assert_eq!(d.path(), path);
    let row = d.lsp(&first, Encoding::Utf16).unwrap();
    let comparison = &row["data"]["comparison"];
    assert!(row["message"].as_str().unwrap().contains(&format!(
        "(provided {}, expected {})",
        comparison["provided"]["value"].as_str().unwrap(),
        comparison["expected"]["value"].as_str().unwrap()
    )));
    assert_eq!(row["data"]["projected"], true, "{row}");
    assert_eq!(row["data"]["comparison"]["kind"], "parameter_mode");
    assert_eq!(row["data"]["primary"]["line"], 2);
    assert_eq!(
        row["range"]["start"],
        serde_json::json!({"line":1, "character":18})
    );
    assert_eq!(
        row["relatedInformation"][0]["location"]["uri"],
        file_uri(&caller)
    );
    assert!(
        check(2, &source.replace("(x:", "(mut x:"))
            .diagnostics
            .is_empty()
    );
}
