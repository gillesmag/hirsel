use crate::{
    CheckProduct, CheckRequest, Driver, Meter, RejectedCheck,
    dev_build::{Build, Session},
};
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::{package_resolve::Resolution, package_sources::PackageSources};
use serde_json::{Value, json};
use std::{fs, io, path::Path, sync::Arc};

fn request(workspace: Workspace, base: &Path, store: &Path) -> CheckRequest {
    let member = workspace.selected().unwrap().clone();
    let resolved = Resolution::resolve(
        workspace,
        PackageSources::new(Some(base.join("packages"))).unwrap(),
        false,
    )
    .unwrap();
    let app = resolved.package_dir(&member, false, || Ok(None)).unwrap();
    let mut request = CheckRequest::from_app(app, None, store).unwrap();
    request.entry = None;
    request
}

fn answer(result: io::Result<Arc<CheckProduct>>) -> Value {
    let (error, product) = match result {
        Ok(product) => (None, Some(product)),
        Err(e) => (
            Some(e.to_string()),
            e.get_ref()
                .and_then(|e| e.downcast_ref::<RejectedCheck>())
                .map(|rejection| rejection.product.clone()),
        ),
    };
    json!({"error": error, "product": product.map(|p| json!({
        "accepted": p.accepted(),
        "local_ir": p.definitions.iter().filter(|(path, _)| path.0.package.name.starts_with("local/")).map(|(path, def)| (path.to_string(), def.ir_hash())).collect::<std::collections::BTreeMap<_, _>>(),
        "diagnostics": p.machine_diagnostics().unwrap(),
        "incomplete": p.machine_incomplete().unwrap(),
        "resources": p.machine_resources().unwrap(),
        "authority": p.authority_facts().iter().map(|(id, facts)| (&id.name, facts)).collect::<Vec<_>>(),
    }))})
}

#[test]
fn dev_workspace_edits_match_clean_checks() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    let app = root.join("app");
    let dep = root.join("dep");
    fs::create_dir(&app).unwrap();
    fs::create_dir(&dep).unwrap();
    fs::write(
        root.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["app", "dep"])"#,
    )
    .unwrap();
    fs::write(dep.join("hirsel.hcfg"), r#"pkg_v1.Package(name: "local/lib", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("lib.hirsel", "lib")], dependencies: [])"#).unwrap();
    let mut session = Session::default();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let request_key =
        crate::request_record::Request::new("check", (false, false, false), None).unwrap();
    let mut active = None;
    let mut active_answer = None;
    let pure = "pub fn value(c: Clock) -> u64 { 1u64 }";
    let clock = "pub fn value(c: Clock) -> u64 { let n = host.wall_ms(c); n }";
    let monotonic = "pub fn value(c: Clock) -> u64 { host.mono_ns(c) }";
    let arity = "pub fn value(c: Clock, extra: u64) -> u64 { extra }";
    let signature = "pub fn value(c: Clock) -> bool { true }";
    for (source, alias, grant, valid) in [
        (pure, "lib", "", true),
        (
            "pub fn value(c: Clock) -> u64 { let fresh = 2u64; fresh }",
            "lib",
            "",
            true,
        ),
        (clock, "lib", "", false),
        (monotonic, "lib", "", false),
        (clock, "lib", "Clock", true),
        (clock, "lib", "", false),
        (clock, "lib", "Clock", true),
        (
            "fn stamp(c: Clock) -> u64 { host.wall_ms(c) }\npub fn value(c: Clock) -> u64 { 1u64 }",
            "lib",
            "",
            true,
        ),
        (
            "fn stamp(c: Clock) -> u64 { host.wall_ms(c) }\npub fn value(c: Clock) -> u64 { stamp(c) }",
            "lib",
            "",
            false,
        ),
        (
            "pub fn value(c: Clock) -> (u64, bool) { (1u64, true) }",
            "lib",
            "",
            false,
        ),
        (signature, "lib", "Clock", false),
        (pure, "lib", "Clock", true),
        (pure, "other", "Clock", false),
        (pure, "lib", "Clock", true),
        (pure, "lib", "", true),
        (arity, "lib", "", false),
        (pure, "lib", "", true),
    ] {
        fs::write(app.join("hirsel.hcfg"), format!(r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [("{alias}", Path(package: "local/lib", major: 1, path: "../dep", authority: [{grant}]))])"#)).unwrap();
        fs::write(
            app.join("main.hirsel"),
            "const LIMIT: u64 = 7u64\npub fn independent() -> u64 { if LIMIT == 7u64 { 1u64 } else { 0u64 } }\npub fn read(c: Clock) -> u64 { if LIMIT == 7u64 { lib.value(c) } else { 0u64 } }",
        )
        .unwrap();
        fs::write(dep.join("lib.hirsel"), source).unwrap();
        let mut build = Build::new(&mut session, active);
        let warm = request(
            build.discover_workspace(&app).unwrap().unwrap(),
            root,
            &root.join("warm"),
        );
        let warm = match driver.check_for_dev(
            warm,
            &mut Meter::new(false),
            &mut build,
            Some(&request_key),
            None,
        ) {
            Ok(crate::checked::Checked::DevInputMatch(true)) => active_answer.clone().unwrap(),
            checked => {
                let product = checked.and_then(|checked| checked.product());
                if source == arity {
                    let product = match &product {
                        Ok(p) => p,
                        Err(e) => {
                            &e.get_ref()
                                .and_then(|e| e.downcast_ref::<RejectedCheck>())
                                .unwrap()
                                .product
                        }
                    };
                    let changed: std::collections::BTreeSet<_> = product
                        .rechecked_paths()
                        .into_iter()
                        .map(|p| p.0.name.as_str())
                        .collect();
                    assert_eq!(changed, ["read", "value"].into_iter().collect());
                }
                answer(product)
            }
        };
        if warm["product"]["accepted"] == true && warm["error"].is_null() {
            active = build.candidate();
            active_answer = Some(warm.clone());
        }
        let cold_store = tempfile::tempdir().unwrap();
        let cold = request(
            Workspace::discover(&app).unwrap().unwrap(),
            root,
            cold_store.path(),
        );
        let cold =
            answer(Driver::new(hirsel_compiler_id::IDENTITY).check(cold, &mut Meter::new(false)));
        assert_eq!(warm, cold, "{source}, import {alias}, grant {grant}");
        assert_eq!(
            cold["product"]["accepted"] == true && cold["error"].is_null(),
            valid,
            "{cold}"
        );
        if (source == clock || source == monotonic) && grant.is_empty() {
            let witness = cold["error"].as_str().unwrap();
            assert!(
                witness.contains("reaches Clock")
                    && witness.contains(if source == clock { "WallMs" } else { "MonoNs" }),
                "{witness}"
            );
        }
    }
}
