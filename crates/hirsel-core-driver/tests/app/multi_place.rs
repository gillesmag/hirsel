use super::*;
use std::collections::BTreeMap;

fn registry_project() -> Project {
    let p = Project(tempfile::tempdir().unwrap());
    p.write(
        "hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["services/registry"])"#,
    );
    p.write(
        "services/registry/hirsel.hcfg",
        r#"pkg_v1.Package(
            name: "local/registry",
            version: "1.0.0",
            min_hirsel: "0.4.4",
            charge: ChargeV1,
            sources: [
                ("main.hirsel", "main"),
                ("api.hirsel", "api"),
                ("worker.hirsel", "worker"),
            ],
            dependencies: [],
            program: Some(Program(grants: Some([
                Env(["PEER"]),
                ReadOnlyDir("static"),
                Clock,
            ]))),
        )"#,
    );
    p.write("services/registry/main.hirsel", "pub fn main() {}\n");
    p.write(
        "services/registry/api.hirsel",
        "pub fn serve(static: Dir, env: Env) -> Result[(), ()] { Ok(()) }\nfn hidden() {}\n",
    );
    p.write(
        "services/registry/worker.hirsel",
        "pub fn run() -> Result[(), ()] { Ok(()) }\n",
    );
    p.write("assets/static/index.html", "ok");
    p
}

#[test]
fn app_place_entry_resolution_and_plan_lowering() {
    let p = registry_project();
    let source = r#"pub fn compose() -> app.App {
    let default_svc = app.place("default_svc", "services/registry")
    let api = app.place_entry("api", "services/registry", "api.serve")
    let worker = app.place_entry("worker", "services/registry", "worker.run")
    app.new("registry", [
        app.host(default_svc),
        app.host(api),
        app.host(worker),
        app.place_assets(api, "static", "assets/static"),
    ])
}"#;
    let plan = p.plan(source, Command::Deploy).unwrap();
    assert_eq!(plan.release.roots, ["api", "default_svc", "worker"]);

    let slot_fn = |key: &str| {
        plan.ship
            .slots
            .iter()
            .find(|f| f.kind == Kind::Host && f.key == key)
            .map(|f| f.value.as_str())
    };
    assert_eq!(slot_fn("default_svc"), Some(""));
    assert_eq!(slot_fn("api"), Some("api.serve"));
    assert_eq!(slot_fn("worker"), Some("worker.run"));

    assert_ne!(
        plan.ship.input_digest["api"],
        plan.ship.input_digest["worker"]
    );
    assert_ne!(
        plan.ship.input_digest["api"],
        plan.ship.input_digest["default_svc"]
    );

    // Missing or private entry function is refused cleanly.
    for bad in ["api.missing", "api.hidden"] {
        let err = p
            .plan(&source.replace("api.serve", bad), Command::Deploy)
            .unwrap_err();
        assert_eq!(err.category, "APP-INPUT", "{err}");
        assert!(err.message.contains("missing public entry"), "{err}");
    }

    // place_assets validates Dir parameter against the specific place_entry function.
    let wrong_target = source.replace(
        r#"app.place_assets(api, "static", "assets/static"),"#,
        r#"app.place_assets(worker, "static", "assets/static"),"#,
    );
    let err = p.plan(&wrong_target, Command::Deploy).unwrap_err();
    assert_eq!(err.category, "APP-INPUT", "{err}");
    assert!(err.message.contains("missing Dir parameter"), "{err}");
}

#[test]
fn app_grants_narrowing_accepted_and_widening_refused() {
    let p = registry_project();
    let source = r#"pub fn compose() -> app.App {
    let api = app.place_entry("api", "services/registry", "api.serve")
    let worker = app.place_entry("worker", "services/registry", "worker.run")
    app.new("registry_grants", [
        app.host(api),
        app.host(worker),
        app.grants(api, ["Env([\"PEER\"])", "Clock"]),
        app.grants(worker, []),
    ])
}"#;
    let mut plan = p.plan(source, Command::Deploy).unwrap();
    assert_eq!(
        plan.requested_grants["api"],
        vec!["Env([\"PEER\"])", "Clock"]
    );
    assert!(plan.requested_grants["worker"].is_empty());

    // Binding within narrowed ceiling succeeds.
    let ok = BTreeMap::from([
        ("api".to_string(), vec!["Clock".to_string()]),
        ("worker".to_string(), Vec::new()),
    ]);
    plan.bind_effective_grants(&ok).unwrap();

    // Binding a grant that existed on the package but was narrowed away is refused.
    let mut plan2 = p.plan(source, Command::Deploy).unwrap();
    let narrowed_out = BTreeMap::from([(
        "api".to_string(),
        vec!["ReadOnlyDir(\"static\")".to_string()],
    )]);
    assert!(plan2.bind_effective_grants(&narrowed_out).is_err());

    // Widening past declared package grants is refused cleanly.
    let widened = source.replace(
        r#"app.grants(api, ["Env([\"PEER\"])", "Clock"]),"#,
        r#"app.grants(api, ["Clock", "Process"]),"#,
    );
    let err = p.plan(&widened, Command::Deploy).unwrap_err();
    assert_eq!(err.category, "APP-INPUT", "{err}");
    assert!(err.message.contains("widens declared ceiling"), "{err}");
    assert!(err.sites[0].line > 1);

    // Empty grant entry is refused by app-check.
    let empty_entry = source.replace(r#"app.grants(worker, []),"#, r#"app.grants(worker, [""]),"#);
    let err = p.plan(&empty_entry, Command::Deploy).unwrap_err();
    assert_eq!(err.category, "APP-RESOLVE", "{err}");
    assert!(err.message.contains("invalid grant ceiling"), "{err}");

    // Duplicate grants declarations for the same Place are refused with both sites.
    let duplicate = source.replace(
        r#"app.grants(worker, []),"#,
        r#"app.grants(worker, []), app.grants(worker, ["Clock"]),"#,
    );
    let err = p.plan(&duplicate, Command::Deploy).unwrap_err();
    assert!(err.message.contains("conflicting destination"), "{err}");
    assert_eq!(err.sites.len(), 2);
    assert_ne!(err.sites[0].start, err.sites[1].start);
}

#[test]
fn app_per_key_root_limit_recorded_and_invalid_refused() {
    let p = registry_project();
    let source = r#"pub fn compose() -> app.App {
    let api = app.place_entry("api", "services/registry", "api.serve")
    let worker = app.place_entry("worker", "services/registry", "worker.run")
    app.new("registry_limits", [
        app.host(api),
        app.host(worker),
        app.root_limit(api, 67108864),
        app.root_limit(worker, 134217728),
    ])
}"#;
    let deploy = p.plan(source, Command::Deploy).unwrap();
    assert_eq!(deploy.root_limits.get("api"), Some(&67_108_864));
    assert_eq!(deploy.root_limits.get("worker"), Some(&134_217_728));
    assert!(
        deploy
            .release
            .configuration
            .iter()
            .any(|f| f.kind == Kind::RootLimit && f.key == "api" && f.amount == 67_108_864)
    );

    // Dev carries root_limits on CheckedPlan without leaking into release.configuration.
    let dev = p.plan(source, Command::Dev).unwrap();
    assert_eq!(dev.root_limits.get("api"), Some(&67_108_864));
    assert_eq!(dev.root_limits.get("worker"), Some(&134_217_728));
    assert!(dev.release.configuration.is_empty());

    // Changing a member's root_limit changes desired_state_digest.
    let larger = p
        .plan(&source.replace("67108864", "268435456"), Command::Deploy)
        .unwrap();
    assert_ne!(larger.desired_state_digest, deploy.desired_state_digest);

    // Zero and below-minimum root limits are refused cleanly.
    for invalid in ["0", "287"] {
        let err = p
            .plan(&source.replace("67108864", invalid), Command::Deploy)
            .unwrap_err();
        assert_eq!(err.category, "APP-RESOLVE", "{err}");
        assert!(err.message.contains("invalid root limit"), "{err}");
    }

    // Duplicate root_limit for the same member is refused with both sites.
    let duplicate = source.replace(
        "app.root_limit(api, 67108864),",
        "app.root_limit(api, 67108864), app.root_limit(api, 134217728),",
    );
    let err = p.plan(&duplicate, Command::Deploy).unwrap_err();
    assert!(err.message.contains("conflicting destination"), "{err}");
    assert_eq!(err.sites.len(), 2);
    assert_ne!(err.sites[0].start, err.sites[1].start);
}
