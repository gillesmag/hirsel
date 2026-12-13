use super::*;

#[test]
fn package_update_refuses_invalid_prior_locks() {
    let law = PackageLaw::new();
    law.app("app", "");
    let update = || {
        result(
            invocation_command(&law, "app", "update", &["--offline", "--plan"])
                .output()
                .unwrap(),
        )
    };
    PackageLaw::pass(update());
    for (bytes, diagnostic) in [
        (
            "version = 1\n[[package]]\nid = \"local/app@1\"\n",
            "hirsel.lock uses the retired TOML format. Delete hirsel.lock and run `hirsel lock`.",
        ),
        ("pkg_v1.Lock(packages: 0)\n", "hirsel.lock:1:"),
    ] {
        law.write("app/hirsel.lock", bytes);
        let (status, stdout, stderr) = update();
        assert_eq!(status, Some(2), "{stdout}\n{stderr}");
        assert!(stderr.contains(diagnostic), "{stderr}");
        assert_eq!(
            fs::read_to_string(law.path("app/hirsel.lock")).unwrap(),
            bytes
        );
    }
}

#[test]
fn package_edit_plans_match_applied_files() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.app("app", "");
    copy(&law, "vendor/jx.hpkg", "app/json.hpkg");
    let snapshot = || {
        ["hirsel.hcfg", "hirsel.lock"].map(|file| fs::read(law.path(&format!("app/{file}"))).ok())
    };
    let run = |command, extra: &[&str], code| {
        let args: Vec<_> = extra.iter().copied().chain(["--json"]).collect();
        let (status, stdout, stderr) = result(
            invocation_command(&law, "app", command, &args)
                .output()
                .unwrap(),
        );
        assert_eq!(status, Some(code), "{stdout}\n{stderr}");
        let receipt: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(receipt["v"], 2);
        assert_eq!(receipt["command"], command);
        assert_eq!(receipt["exit"], code);
        assert!(receipt["next"].is_array());
        receipt
    };

    let check = |command, operand, version, root, old_root| {
        let before = snapshot();
        let preview = run(command, &[operand, "--plan"], 0);
        assert_eq!(preview["contract"], "plan");
        assert_eq!(preview["outcome"]["effect"], "none");
        let plan = &preview["result"]["plan"];
        assert_eq!(plan["bindings"][0]["after"]["root"], root);
        assert_eq!(plan["bindings"][0]["before"]["root"], old_root);
        assert_eq!(
            plan["bindings"][0]["after"]["authority"],
            serde_json::json!([])
        );
        assert_eq!(
            plan["locks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == "fixture.test/json@1")
                .unwrap()["after"]["version"],
            version
        );
        assert_eq!(
            plan["locks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == "fixture.test/json@1")
                .unwrap()["after"]["root"],
            root
        );
        assert_eq!(snapshot(), before);
        let applied = run(command, &[operand], 0);
        assert_eq!(applied["contract"], "submit");
        assert_eq!(applied["outcome"]["effect"], "committed");
        assert_eq!(applied["result"]["plan"], *plan);
        assert_eq!(
            applied["result"]["plan_digest"],
            preview["result"]["plan_digest"]
        );
        let after = snapshot();
        for (i, file) in ["hirsel.hcfg", "hirsel.lock"].iter().enumerate() {
            let change = plan["files"]
                .as_array()
                .unwrap()
                .iter()
                .find(|change| change["path"] == *file)
                .unwrap();
            use sha2::{Digest, Sha256};
            let digest = |bytes: &[u8]| {
                format!(
                    "sha256:{}",
                    hirsel_core_ids::hex::encode(Sha256::digest(bytes).as_slice())
                )
            };
            assert_eq!(
                change["before"],
                before[i]
                    .as_deref()
                    .map(digest)
                    .map_or(serde_json::Value::Null, serde_json::Value::String)
            );
            assert_eq!(change["after"], digest(after[i].as_deref().unwrap()));
        }
        preview
    };
    let added = check(
        "add",
        "json.hpkg",
        "1.0.0",
        PACKAGE_X,
        serde_json::Value::Null,
    );
    assert_eq!(
        added["result"]["plan"]["exports"]["fixture.test/json@1"]["json/version"]["change"],
        "added"
    );
    copy(&law, "vendor/jy.hpkg", "app/json.hpkg");
    check(
        "update",
        "json",
        "1.0.1",
        PACKAGE_Y,
        serde_json::json!(PACKAGE_X),
    );

    for (command, operand) in [("add", "json.hpkg"), ("update", "json")] {
        let before = snapshot();
        let invalid = run(command, &[operand, "--dry-run"], 2);
        assert_eq!(invalid["error"]["code"], "invalid_input");
        assert_eq!(snapshot(), before);
    }
}

#[test]
fn update_plan_names_a_transitive_exact_pin_without_a_direct_row() {
    let law = PackageLaw::new();
    law.fixture_json();
    wrap(&law, "app/wrap.hpkg");
    law.app(
        "app",
        &format!("dependencies: [{}],", exact_row("wrap", 1, PACKAGE_W)),
    );
    PackageLaw::pass(law.run(&["lock", "app"]));
    let before = fs::read(law.path("app/hirsel.lock")).unwrap();
    let (status, out, error) = result(
        invocation_command(
            &law,
            "app",
            "update",
            &["fixture.test/json@1.0.1", "--offline", "--plan"],
        )
        .output()
        .unwrap(),
    );
    assert_eq!(status, Some(2), "{out}\n{error}");
    assert!(
        error.contains(&format!(
            "local/app@1 -> fixture.test/wrap@1 -> fixture.test/json@1 pins {PACKAGE_X} exactly"
        )),
        "{error}"
    );
    assert_eq!(fs::read(law.path("app/hirsel.lock")).unwrap(), before);
}

#[test]
fn package_edit_rebinds_an_unreadable_locked_root() {
    use serde_json::json;
    for (command, damaged) in [("add", false), ("update", true)] {
        let law = PackageLaw::new();
        law.fixture_json();
        wrap(&law, "app/wrap.hpkg");
        law.app("app", "");
        PackageLaw::pass(invoke(&law, "app", &["wrap.hpkg", "--offline"]));
        let old_entry = package_entry("packages", PACKAGE_W);
        if damaged {
            law.write(&old_entry, b"unreadable package content");
        } else {
            fs::remove_file(law.path(&old_entry)).unwrap();
        }
        let replacement = if command == "add" {
            "new.hpkg"
        } else {
            "wrap.hpkg"
        };
        law.library(
            "wrap",
            "fixture.test/wrap",
            "1.0.1",
            "pub fn one() -> u64 { 2u64 }\n",
            "",
        );
        let packed = law.fixture("wrap", &format!("app/{replacement}"));
        let new_root = packed.split_whitespace().nth(2).unwrap();
        let operand = if command == "add" {
            replacement
        } else {
            "wrap"
        };
        let snapshot =
            || ["app/hirsel.hcfg", "app/hirsel.lock"].map(|file| fs::read(law.path(file)).unwrap());
        let before = snapshot();
        let invoke = |args: &[&str]| {
            let stdout = PackageLaw::pass(result(
                invocation_command(&law, "app", command, args)
                    .output()
                    .unwrap(),
            ));
            serde_json::from_str::<serde_json::Value>(&stdout).unwrap()
        };
        let preview = invoke(&[operand, "--offline", "--plan", "--json"]);
        let plan = &preview["result"]["plan"];
        assert_eq!(plan["bindings"][0]["before"]["root"], PACKAGE_W);
        assert_eq!(plan["bindings"][0]["after"]["root"], new_root);
        assert_eq!(
            plan["graph_delta"]["removed"],
            json!({"direct": [], "transitive": ["fixture.test/json@1"]})
        );
        assert_eq!(
            plan["graph_delta"]["added"],
            json!({"direct": [], "transitive": []})
        );
        assert_eq!(snapshot(), before);
        let applied = invoke(&[operand, "--offline", "--json"]);
        assert_eq!(applied["result"]["plan"], *plan);
        PackageLaw::pass(law.run(&["check", "app", "--frozen"]));
    }
}

#[test]
fn member_dependency_delta() {
    use serde_json::json;
    let law = PackageLaw::new();
    law.fixture_json();
    wrap(&law, "work/two/wrap.hpkg");
    copy(&law, "work/two/wrap.hpkg", "work/ten/wrap.hpkg");
    copy(&law, "vendor/jx.hpkg", "work/sibling/json.hpkg");
    law.write(
        "work/hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["app", "hub", "two", "ten", "sibling"])"#,
    );
    law.app("work/app", "");
    let two = r#"("two", Path(package: "local/arm", major: 2, path: "../two", authority: []))"#;
    let ten = r#"("ten", Path(package: "local/arm", major: 10, path: "../ten", authority: []))"#;
    let wrapper = exact_row("wrap", 1, PACKAGE_W);
    for (dir, name, version, bindings) in [
        ("hub", "local/hub", "1.0.0", format!("{ten}, {two}")),
        ("two", "local/arm", "2.0.0", format!("{ten}, {wrapper}")),
        ("ten", "local/arm", "10.0.0", wrapper),
        (
            "sibling",
            "local/sibling",
            "1.0.0",
            exact_row("json", 1, PACKAGE_X),
        ),
    ] {
        law.library(
            &format!("work/{dir}"),
            name,
            version,
            "",
            &format!("dependencies: [{bindings}],"),
        );
    }
    let plan = |command, args: &[&str]| {
        let output = invocation_command(&law, "work/app", command, args)
            .output()
            .unwrap();
        let receipt: serde_json::Value =
            serde_json::from_str(&PackageLaw::pass(result(output))).unwrap();
        receipt["result"]["plan"].clone()
    };
    PackageLaw::pass(law.run(&["lock", "work/app"]));
    let prior_lock = fs::read(law.path("work/hirsel.lock")).unwrap();
    let added = plan("add", &["../hub", "--plan", "--json"]);
    let delta = &added["graph_delta"];
    let app = "local/app@1";
    let hub = "local/hub@1";
    let two = "local/arm@2";
    let ten = "local/arm@10";
    let wrap = "fixture.test/wrap@1";
    let leaf = "fixture.test/json@1";
    let entry = |id: &str, path: &[&str], binders: &[&str]| json!({"id": id, "path": path, "introduced_by": binders});
    assert_eq!(
        delta["added"]["direct"],
        json!([entry(hub, &[app, hub], &[app])])
    );
    assert_eq!(
        delta["added"]["transitive"],
        json!([
            entry(leaf, &[app, hub, two, wrap, leaf], &[wrap]),
            entry(wrap, &[app, hub, two, wrap], &[two, ten]),
            entry(two, &[app, hub, two], &[hub]),
            entry(ten, &[app, hub, ten], &[two, hub]),
        ])
    );
    assert_eq!(delta["outside"], json!([leaf, wrap]));
    assert_eq!(plan("add", &["../hub", "--json"])["graph_delta"], *delta);

    law.library("wrap", "fixture.test/wrap", "1.0.1", "", "");
    law.fixture("wrap", "work/two/wrap.hpkg");
    copy(&law, "work/two/wrap.hpkg", "work/ten/wrap.hpkg");
    law.library(
        "jx",
        "fixture.test/json",
        "1.0.1",
        "",
        r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],"#,
    );
    law.fixture("jx", "work/sibling/json.hpkg");
    law.write("work/hirsel.lock", prior_lock);
    let update = plan("update", &["--plan", "--json"]);
    let delta = &update["graph_delta"];
    assert_eq!(
        delta["removed"],
        json!({"direct": [], "transitive": [leaf]})
    );
    assert_eq!(delta["added"], json!({"direct": [], "transitive": []}));
    assert_eq!(delta["outside"], json!([]));
    assert!(
        update["locks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "std@1" && row["before"].is_null())
    );
}

#[test]
fn update_plan_lists_all_refusals() {
    let law = PackageLaw::new();
    law.app(
        "app",
        &format!(
            "dependencies: [{}, {}],",
            exact_row("alpha", 1, PACKAGE_X),
            exact_row("beta", 1, PACKAGE_Y),
        ),
    );
    law.write("app/beta.hpkg", b"not a valid package archive");
    let before = fs::read(law.path("app/hirsel.hcfg")).unwrap();
    let (status, out, error) = result(
        invocation_command(&law, "app", "update", &["--offline", "--plan"])
            .output()
            .unwrap(),
    );
    assert_eq!(status, Some(2), "{out}\n{error}");
    assert!(
        error.contains("alpha.hpkg"),
        "expected first refusal (alpha.hpkg) in:\n{error}"
    );
    assert!(
        error.contains("beta.hpkg"),
        "expected second refusal (beta.hpkg) in:\n{error}"
    );
    assert_eq!(fs::read(law.path("app/hirsel.hcfg")).unwrap(), before);
}
