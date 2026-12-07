// A7 (`hirsel remove`): the manifest row and every lock row only it reached leave together;
// a row another dependency still reaches stays; an unknown alias touches nothing. The fixture
// graph is `wrap` -> `json` at PACKAGE_X (both archives), so each expected lock is written
// from the lock format by hand.

const A7_APP_ONLY: &str = "// hirsel.lock: written by hirsel; do not edit.
pkg_v1.Lock(
    packages: [
        (\"local/app@1\", LockRow(
            kind: Member(
                version: \"1.0.0\",
                dir: \".\",
            ),
            edges: [],
        )),
    ],
)
";

fn a7_json_kept() -> String {
    format!(
        "// hirsel.lock: written by hirsel; do not edit.
pkg_v1.Lock(
    packages: [
        (\"fixture.test/json@1\", LockRow(
            kind: Published(
                version: \"1.0.0\",
                root: \"{PACKAGE_X}\",
                source: Archive(\"json.hpkg\"),
            ),
            edges: [],
        )),
        (\"local/app@1\", LockRow(
            kind: Member(
                version: \"1.0.0\",
                dir: \".\",
            ),
            edges: [\"fixture.test/json@1\"],
        )),
    ],
)
"
    )
}

fn remove(law: &PackageLaw, args: &[&str]) -> (Option<i32>, String, String) {
    result(
        invocation_command(law, "app", "remove", args)
            .output()
            .unwrap(),
    )
}

fn a7_fixture() -> PackageLaw {
    let law = PackageLaw::new();
    law.fixture_json();
    wrap(&law, "app/wrap.hpkg");
    copy(&law, "vendor/jx.hpkg", "app/json.hpkg");
    law.app("app", "");
    law
}

fn aliases(law: &PackageLaw) -> Vec<String> {
    let manifest = fs::read(law.path("app/hirsel.hcfg")).unwrap();
    hirsel_core_eval::validate::install();
    let config = <hirsel_config_schema::pkg_v1::Package as hirsel_config_schema::Config>::read(
        &manifest,
        hirsel_config_schema::Limits::default(),
    )
    .unwrap();
    config.dependencies.into_iter().map(|(a, _)| a).collect()
}

fn a7_remove_prunes_what_only_it_reached() {
    let law = a7_fixture();
    PackageLaw::pass(invoke(&law, "app", &["wrap.hpkg"]));
    let snapshot =
        || ["app/hirsel.hcfg", "app/hirsel.lock"].map(|path| fs::read(law.path(path)).unwrap());
    let before = snapshot();

    PackageLaw::refuse(
        remove(&law, &["nope"]),
        "no dependency alias \"nope\" in hirsel.hcfg",
    );
    assert_eq!(snapshot(), before);

    let (status, planned, stderr) = remove(&law, &["wrap", "--plan", "--json"]);
    assert_eq!(status, Some(0), "{planned}\n{stderr}");
    assert_eq!(snapshot(), before);
    let planned: serde_json::Value = serde_json::from_str(&planned).unwrap();
    let schema = hirsel_cli_args::describe(hirsel_cli_args::named("remove").unwrap());
    let payload = &schema["result"]["payload"];
    assert_eq!(schema["result"]["--plan"]["contract"], planned["contract"]);
    assert!(
        payload["variants"]
            .as_array()
            .unwrap()
            .contains(&planned["outcome"]["kind"]),
        "{planned}"
    );
    let fields: Vec<_> = planned["result"].as_object().unwrap().keys().collect();
    let declared: Vec<_> = payload["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(
        fields.iter().all(|f| declared.contains(&f.as_str())),
        "{fields:?}"
    );
    assert_eq!(fields.len(), declared.len(), "{fields:?}");
    assert_eq!(planned["result"]["action"], "remove");
    assert_eq!(
        planned["result"]["evidence"]["pruned"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["fixture.test/json@1", "fixture.test/wrap@1"]
    );

    let out = PackageLaw::pass(remove(&law, &["wrap"]));
    assert!(
        out.contains(&format!(
            "hirsel: removed wrap = fixture.test/wrap@1 from hirsel.hcfg
dropped fixture.test/json@1 1.0.0 {PACKAGE_X} from hirsel.lock
dropped fixture.test/wrap@1 1.0.0 {PACKAGE_W} from hirsel.lock
"
        )),
        "{out}"
    );
    assert!(aliases(&law).is_empty());
    assert_eq!(
        fs::read_to_string(law.path("app/hirsel.lock")).unwrap(),
        A7_APP_ONLY
    );
    PackageLaw::pass(law.run(&["check", "app", "--frozen"]));
}

fn a7_remove_keeps_what_another_dependency_reaches() {
    let law = a7_fixture();
    PackageLaw::pass(invoke(&law, "app", &["json.hpkg"]));
    PackageLaw::pass(invoke(&law, "app", &["wrap.hpkg"]));
    PackageLaw::pass(remove(&law, &["wrap"]));
    assert_eq!(aliases(&law), ["json"]);
    assert_eq!(
        fs::read_to_string(law.path("app/hirsel.lock")).unwrap(),
        a7_json_kept()
    );
    PackageLaw::pass(law.run(&["check", "app", "--frozen"]));
}

#[test]
fn a7_remove() {
    a7_remove_prunes_what_only_it_reached();
    a7_remove_keeps_what_another_dependency_reaches();
}
