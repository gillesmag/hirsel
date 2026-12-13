use crate::{
    CheckProduct, CheckRequest, DefPath, Driver, Meter, RejectedCheck,
    dev_build::{Build, Session},
};
use hirsel_core_eval::{self as eval, Outcome};
use hirsel_core_ir::Identity;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::{package_resolve::Resolution, package_sources::PackageSources};
use serde_json::{Value, json};
use std::{fs, io, path::Path, process::Command, sync::Arc};

fn request(workspace: Workspace, base: &Path, store: &Path) -> CheckRequest {
    let member = workspace.selected().unwrap().clone();
    let resolved = Resolution::resolve(
        workspace,
        PackageSources::new(Some(base.join("packages"))).unwrap(),
        false,
    )
    .unwrap();
    let app = resolved.package_dir(&member, false, || Ok(None)).unwrap();
    CheckRequest::from_app(app, None, store).unwrap()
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
        let mut warm = request(
            build.discover_workspace(&app).unwrap().unwrap(),
            root,
            &root.join("warm"),
        );
        warm.entry = None;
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
        let mut cold = request(
            Workspace::discover(&app).unwrap().unwrap(),
            root,
            cold_store.path(),
        );
        cold.entry = None;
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

/// Run alone because BodyKeys counts work from every thread in the process.
#[test]
fn dev_workspace_edit_sequence_matches_fresh_artifacts_and_linked_code() {
    const CHILD: &str = "HIRSEL_TEST_WARM_COLD_EDIT_SEQUENCE";
    if std::env::var_os(CHILD).is_none() {
        let case = std::thread::current();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", case.name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}{stderr}"
        );
        return;
    }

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
    fs::write(app.join("hirsel.hcfg"), r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main"), ("calc.hirsel", "calc")], dependencies: [("lib", Path(package: "local/lib", major: 1, path: "../dep", authority: []))], program: Some(Program(exports: Some([("total", Export(role: Publish, module: Some("calc"), function: "total"))]))))"#).unwrap();
    fs::write(dep.join("hirsel.hcfg"), r#"pkg_v1.Package(name: "local/lib", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("lib.hirsel", "lib")], dependencies: [])"#).unwrap();

    // Fixed seed for the initial value and both replacement literals.
    let seed = 0x5e_ed_u64;
    let [base, main_delta, dep_delta] = [seed % 31, (seed >> 3) % 31 + 1, (seed >> 7) % 31 + 3];
    let main = concat!(
        "pub fn main() -> Result[(), u64] { let _ = answer(); Ok(()) }\n",
        "pub fn answer() -> u64 { calc.total() + 1u64 }\n",
        "pub fn unrelated() -> u64 { 55u64 }\n",
    );
    let main_edit = main.replace("1u64", &format!("{main_delta}u64"));
    let main_arity = main_edit.replace("calc.total()", "calc.total(5u64)");
    let calc = "pub fn total() -> u64 {\n    let r = lib.reading()\n    lib.adjust(r.value)\n}\n";
    let calc_arity = calc
        .replace("total()", "total(step: u64)")
        .replace("adjust(r.value)", "adjust(r.value, step)");
    let calc_error = calc_arity.replace("r.value, step", "r.value, false");
    let calc_error_shifted = format!("\n\n{calc_error}");
    let lib = format!(
        "pub type Reading {{ value: u64 }}\npub const OFFSET: u64 = {base}u64\n\
         pub fn reading() -> Reading {{ Reading(value: OFFSET) }}\n\
         pub fn adjust(n: u64) -> u64 {{ n + 2u64 }}\npub fn spare() -> u64 {{ 99u64 }}\n"
    );
    let lib_edit = lib.replace("n + 2u64", &format!("n + {dep_delta}u64"));
    let lib_arity = lib_edit
        .replace("adjust(n: u64)", "adjust(n: u64, step: u64)")
        .replace("n +", "n + step +");
    let lib_private = lib_arity.replace("pub fn adjust", "fn adjust");
    let lib_const = lib_arity.replace(&format!("= {base}u64"), &format!("= {}u64", base + 7));
    let lib_type = lib_const
        .replace("{ value: u64 }", "{ tag: u64, value: u64 }")
        .replace("Reading(value:", "Reading(tag: 9u64, value:");

    let mut session = Session::default();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let request_key =
        crate::request_record::Request::new("check", (false, false, false), None).unwrap();
    let mut active = None;
    let mut active_product = None;
    let warm_store = root.join("warm");
    let cases = [
        ("initial", [main, calc, &lib], Some(base + 3), None),
        (
            "application body",
            [&main_edit, calc, &lib],
            Some(base + 2 + main_delta),
            Some(1),
        ),
        (
            "dependency body",
            [&main_edit, calc, &lib_edit],
            Some(base + dep_delta + main_delta),
            Some(1),
        ),
        (
            "incompatible signature",
            [&main_edit, calc, &lib_arity],
            None,
            None,
        ),
        (
            "update caller",
            [&main_arity, &calc_arity, &lib_arity],
            Some(base + dep_delta + main_delta + 5),
            None,
        ),
        (
            "hide export",
            [&main_arity, &calc_arity, &lib_private],
            None,
            None,
        ),
        (
            "restore export",
            [&main_arity, &calc_arity, &lib_arity],
            Some(base + dep_delta + main_delta + 5),
            Some(0),
        ),
        (
            "edit exported constant",
            [&main_arity, &calc_arity, &lib_const],
            Some(base + dep_delta + main_delta + 12),
            None,
        ),
        (
            "edit exported type",
            [&main_arity, &calc_arity, &lib_type],
            Some(base + dep_delta + main_delta + 12),
            None,
        ),
        (
            "type diagnostic",
            [&main_arity, &calc_error, &lib_type],
            None,
            None,
        ),
        (
            "shift type diagnostic",
            [&main_arity, &calc_error_shifted, &lib_type],
            None,
            None,
        ),
        ("revert all files", [main, calc, &lib], Some(base + 3), None),
    ];
    let mut initial_root = None;
    for (name, sources, expected, body_keys) in cases {
        for (path, text) in [
            app.join("main.hirsel"),
            app.join("calc.hirsel"),
            dep.join("lib.hirsel"),
        ]
        .into_iter()
        .zip(sources)
        {
            if fs::read(&path).as_deref().ok() != Some(text.as_bytes()) {
                fs::write(path, text).unwrap();
            }
        }
        let mut build = Build::new(&mut session, active);
        let warm_request = request(
            build.discover_workspace(&app).unwrap().unwrap(),
            root,
            &warm_store,
        );
        let mut meter = Meter::new(false);
        let warm = match driver.check_for_dev(
            warm_request,
            &mut meter,
            &mut build,
            Some(&request_key),
            None,
        ) {
            Ok(crate::checked::Checked::DevInputMatch(true)) => {
                Arc::clone(active_product.as_ref().unwrap())
            }
            checked => checked
                .and_then(|checked| checked.product())
                .unwrap_or_else(|e| panic!("{name}: {e}")),
        };
        meter.finish("A6 check");
        if let Some(keys) = body_keys {
            assert_eq!(
                meter.result.counters.body_keys, keys,
                "{name}: derived body keys"
            );
        }
        if matches!(
            name,
            "application body" | "dependency body" | "update caller"
        ) {
            let export = crate::ExportSelection::plain(
                DefPath::from_full("local/app@1/calc/total").unwrap(),
            );
            let prior: &Arc<CheckProduct> = active_product.as_ref().unwrap();
            assert_eq!(
                Arc::ptr_eq(
                    &prior.pack_exports[&export].module,
                    &warm.pack_exports[&export].module
                ),
                name != "update caller",
                "{name}: reuse only with unchanged declarations"
            );
        }
        if warm.accepted() {
            active = build.candidate();
            active_product = Some(Arc::clone(&warm));
        }

        let cold_store = tempfile::tempdir().unwrap();
        let cold_request = request(
            Workspace::discover(&app).unwrap().unwrap(),
            root,
            cold_store.path(),
        );
        let cold = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(cold_request, &mut Meter::new(false))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            cold.accepted(),
            expected.is_some(),
            "{name}: {:?}",
            cold.all_machine_diagnostics().unwrap()
        );
        compare_artifacts(name, &warm, &cold);
        if let Some(result) = expected {
            let export = DefPath::from_full("local/app@1/calc/total").unwrap();
            assert!(
                cold.export_declarations.contains_key(&export),
                "{name}: missing Publish export"
            );
            let entry = DefPath::from_full("local/app@1/main/answer").unwrap();
            compare_linked_code(name, entry, result, &warm, &cold);
        }
        if name == "initial" {
            initial_root = Some(warm.root);
        }
        if name == "revert all files" {
            assert_eq!(
                Some(warm.root),
                initial_root,
                "{name}: original publication"
            );
        }
    }
}

fn compare_artifacts(name: &str, warm: &CheckProduct, cold: &CheckProduct) {
    assert_eq!(
        warm.all_machine_diagnostics().unwrap(),
        cold.all_machine_diagnostics().unwrap(),
        "{name}: diagnostics"
    );
    assert_eq!(warm.root, cold.root, "{name}: publication");
    assert_eq!(warm.snapshot, cold.snapshot, "{name}: snapshot");
    assert_eq!(
        warm.export_declarations, cold.export_declarations,
        "{name}: export declarations"
    );
    assert!(
        warm.pack_exports.keys().eq(cold.pack_exports.keys()),
        "{name}: pack export selections"
    );
    for (selection, export) in &cold.pack_exports {
        let cached = &warm.pack_exports[selection];
        assert_eq!(
            cached.signature, export.signature,
            "{name}: export signature"
        );
        assert_eq!(
            cached.entry_identity, export.entry_identity,
            "{name}: export entry identity"
        );
        assert_eq!(
            cached.adapter_symbol, export.adapter_symbol,
            "{name}: export symbol"
        );
        assert_eq!(cached.module, export.module, "{name}: exported CoreIR");
    }
    assert!(
        warm.definitions.keys().eq(cold.definitions.keys()),
        "{name}: checked definitions"
    );
    for (path, body) in &cold.definitions {
        let cached = &warm.definitions[path];
        assert_eq!(
            cached.record, body.record,
            "{name}: checked artifact for {path}"
        );
        assert_eq!(
            cached.ir_hash(),
            body.ir_hash(),
            "{name}: CoreIR fingerprint for {path}"
        );
        if path.0.package.name.starts_with("local/") {
            assert_eq!(
                cached.ir().unwrap(),
                body.ir().unwrap(),
                "{name}: CoreIR for {path}"
            );
        }
    }
}

fn compare_linked_code(
    name: &str,
    entry: DefPath,
    expected: u64,
    warm: &CheckProduct,
    cold: &CheckProduct,
) {
    let entry = Identity::plain(entry);
    let warm_units = warm
        .units([entry.clone()], crate::InstanceLimit::fixed(64))
        .unwrap();
    let cold_units = cold
        .units([entry.clone()], crate::InstanceLimit::fixed(64))
        .unwrap();
    assert_eq!(
        warm_units.revisions(),
        cold_units.revisions(),
        "{name}: instance revisions"
    );
    let (warm_module, warm_entry) = warm_units.joined(&entry).unwrap();
    let (cold_module, cold_entry) = cold_units.joined(&entry).unwrap();
    assert_eq!(
        warm_module.link_symbols(),
        cold_module.link_symbols(),
        "{name}: linked symbols"
    );
    assert_eq!(
        (&warm_module, warm_entry),
        (&cold_module, cold_entry),
        "{name}: linked CoreIR and entry"
    );
    let warm_run = eval::run(&warm_module, warm_entry, &[], 10_000);
    let cold_run = eval::run(&cold_module, cold_entry, &[], 10_000);
    assert_eq!(warm_run.outcome, cold_run.outcome, "{name}: run outcome");
    assert_eq!(
        cold_run.outcome,
        Outcome::Returned(vec![expected]),
        "{name}: expected result"
    );
    assert_eq!(warm_run.stdout, cold_run.stdout, "{name}: stdout");
    assert_eq!(warm_run.stderr, cold_run.stderr, "{name}: stderr");
}
