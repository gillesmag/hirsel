use super::*;

#[test]
fn add_and_update_hold_a_verified_release_above_the_member_minimum() {
    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    let manifest = dir.join("hirsel.hcfg");
    fs::write(&manifest, r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [])"#).unwrap();
    fs::write(dir.join("main.hirsel"), APP).unwrap();
    let mut catalog = Catalog {
        server: &server,
        rows: Vec::new(),
        hints: BTreeMap::new(),
    };
    let first = catalog.publish(NAME, "1.0.0", LIB, NOW - WAIT - 2, BTreeMap::new());
    let later = catalog.publish_at(NAME, "1.1.0", LIB, NOW - WAIT - 1, BTreeMap::new(), "0.5.0");
    serve_log(&server, Log::Status, &[], true);
    let out = invoke(&server, dir, NOW, &["add", NAME, "--as", "j"], 0);
    assert!(
        out.contains("held at 1.0.0: 1.1.0 requires Hirsel 0.5.0"),
        "{out}"
    );
    let before = snapshot(dir);
    let update = invoke(&server, dir, NOW, &["update", "j", "--plan", "--json"], 0);
    let receipt: Value = serde_json::from_str(update.trim()).unwrap();
    assert_eq!(receipt["result"]["plan"]["held"][0]["held"], "1.1.0");
    let refusal = invoke(&server, dir, NOW, &["update", "j@1.1.0", "--plan"], 2);
    assert!(
        refusal.contains("no release of fixture.test/json fits min_hirsel 0.4.4 of local/app@1"),
        "{refusal}"
    );
    assert_eq!(snapshot(dir), before);
    let text = fs::read_to_string(&manifest).unwrap();
    assert!(text.contains(&first.to_string()));
    assert!(!text.contains(&later.to_string()));
}

#[test]
fn workspace_add_uses_the_least_inheriting_member_minimum() {
    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    fs::write(
        dir.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["newer", "older"])"#,
    )
    .unwrap();
    for (name, minimum) in [("newer", "0.5.0"), ("older", "0.4.4")] {
        let member = dir.join(name);
        fs::create_dir(&member).unwrap();
        fs::write(member.join("main.hirsel"), APP).unwrap();
        fs::write(member.join("hirsel.hcfg"), format!(
            r#"pkg_v1.Package(name: "local/{name}", version: "1.0.0", min_hirsel: "{minimum}", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [])"#,
        )).unwrap();
    }
    let mut catalog = Catalog {
        server: &server,
        rows: vec![],
        hints: BTreeMap::new(),
    };
    let first = catalog.publish(NAME, "1.0.0", LIB, NOW - WAIT - 2, BTreeMap::new());
    serve_log(&server, Log::Status, &[], true);
    invoke_at(
        &server,
        dir,
        &dir.join("older"),
        NOW,
        &["add", NAME, "--as", "j", "--workspace"],
        0,
    );
    catalog.publish_at(NAME, "1.1.0", LIB, NOW - WAIT - 1, BTreeMap::new(), "0.5.0");
    let result = invoke_at(
        &server,
        dir,
        &dir.join("newer"),
        NOW,
        &["add", NAME, "--as", "j", "--workspace", "--json"],
        0,
    );
    let receipt: Value = serde_json::from_str(result.trim()).unwrap();
    assert_eq!(
        receipt["result"]["plan"]["held"][0]["declared_by"],
        "local/older@1"
    );
    assert!(
        fs::read_to_string(dir.join("hirsel.hcfg"))
            .unwrap()
            .contains(&first.to_string())
    );
}

#[test]
fn transitive_update_uses_the_reaching_member_minimum_and_does_not_replace_a_retired_pin() {
    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    fs::write(dir.join("hirsel.hcfg"), r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [])"#).unwrap();
    fs::write(dir.join("main.hirsel"), APP).unwrap();
    let mut catalog = Catalog {
        server: &server,
        rows: vec![],
        hints: BTreeMap::new(),
    };
    let first = catalog.publish(NAME, "1.0.0", LIB, NOW - WAIT - 3, BTreeMap::new());
    let wrapper = "fixture.test/wrapper";
    catalog.publish(
        wrapper,
        "1.0.0",
        LIB,
        NOW - WAIT - 2,
        [(
            "json".into(),
            (
                Id {
                    name: NAME.into(),
                    major: 1,
                },
                Binding::Floor {
                    tested: first,
                    minor: 0,
                    patch: 0,
                },
            ),
        )]
        .into(),
    );
    catalog.publish_at(NAME, "1.1.0", LIB, NOW - WAIT - 1, BTreeMap::new(), "0.5.0");
    serve_log(&server, Log::Status, &[], true);
    invoke(&server, dir, NOW, &["add", wrapper], 0);
    let before = snapshot(dir);
    let result = invoke(&server, dir, NOW, &["update", NAME, "--plan", "--json"], 0);
    let receipt: Value = serde_json::from_str(result.trim()).unwrap();
    assert_eq!(receipt["result"]["plan"]["held"][0]["selected"], "1.0.0");
    assert_eq!(receipt["result"]["plan"]["held"][0]["held"], "1.1.0");

    let status = serde_json::to_vec(&json!([
        "retire",
        hex(&first.0),
        null,
        "security",
        "fixture retirement",
        "23",
        auth()
    ]))
    .unwrap();
    serve_log(&server, Log::Status, &[status], true);
    let refusal = invoke(&server, dir, NOW, &["update", NAME], 2);
    assert!(
        refusal.contains("is retired (security): fixture retirement"),
        "{refusal}"
    );
    assert!(
        refusal.contains("no release of fixture.test/json fits min_hirsel 0.4.4 of local/app@1"),
        "{refusal}"
    );
    assert_eq!(snapshot(dir), before);
}
