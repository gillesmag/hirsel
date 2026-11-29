use super::PackageLaw;
use hirsel_driver_fixtures::PROP_LAW_PACKAGE;

fn model_law_package(tests: &str) -> PackageLaw {
    let law = PackageLaw::new();
    law.app(
        "app",
        "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),",
    );
    let fixture = std::fs::read_to_string(law.libraries.join("std/tests/model.hirsel")).unwrap();
    let fixture = fixture
        .replace("model.", "std.model.")
        .replace("reproduce: std.model.replay", "reproduce: model.replay");
    law.write("app/main.hirsel", format!("{fixture}\n{tests}"));
    law
}

#[test]
fn model_law_table_reports_handler_failure() {
    let law = model_law_package(
        r#"
@test
fn c9() -> Result[(), ()] {
    if explore_handler_timeout() { Ok(()) } else { Error(()) }
}
"#,
    );
    let text = PackageLaw::pass(law.run(&["test", "app", "--laws"]));
    let rows = text
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("model."));
    assert_eq!(
        rows.collect::<Vec<_>>(),
        ["model.explore  explore_handler_timeout#1  failed (Handler) (per build)",],
        "{text}"
    );
}

#[test]
fn model_law_table_reports_conformance() {
    let law = model_law_package(
        r#"
@test
fn t1() -> Result[(), ()] {
    let mut b = model_bounds()
    b.states = 10
    let _ = std.model.conforms(pipe(), b, pipe_boundary(), pipe_trace())
    std.model.conforms_check(pipe(), model_bounds(), pipe_boundary(), pipe_trace())
}

@test
fn t4() -> Result[(), ()] {
    if conforms_states_cap() { Ok(()) } else { Error(()) }
}
"#,
    );
    let text = PackageLaw::pass(law.run(&["test", "app", "--write-laws", "-j", "1"]));
    let rows = text
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("model."));
    assert_eq!(
        rows.collect::<Vec<_>>(),
        [
            "model.conforms  t1#1  conforms (4)",
            "model.conforms_check  t1#1  conforms (4)",
            "model.conforms  conforms_states_cap#1  incomplete (1; states=2)",
        ],
        "{text}"
    );
    let lock = std::fs::read_to_string(law.path("app/hirsel.laws")).unwrap();
    let rows = lock
        .lines()
        .skip(1)
        .map(|line| line.rsplit_once(" rows=").unwrap().1);
    assert_eq!(
        rows.collect::<Vec<_>>(),
        [
            "model.conforms#1:conforms:4;model.conforms_check#1:conforms:4",
            "model.conforms@local/app@1/main/conforms_states_cap#1:incomplete:1",
        ],
        "{lock}"
    );

    law.write("base.laws", lock);
    let source = std::fs::read_to_string(law.path("app/main.hirsel")).unwrap();
    law.write(
        "app/main.hirsel",
        source.replace("b.states = 10", "b.states = 2"),
    );
    let (status, text, stderr) =
        law.run(&["test", "app", "--laws-baseline", "base.laws", "--json"]);
    assert_eq!(status, Some(1), "{text}\n{stderr}");
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(
        report["tests"]
            .as_array()
            .unwrap()
            .iter()
            .all(|test| test["passed"] == true)
    );
    assert_eq!(
        report["law_regressions"],
        serde_json::json!(["local/app@1/main/t1 model.conforms#1: incomplete 1 below conforms 4"])
    );
}

#[test]
fn model_law_table_reports_exploration() {
    let law = model_law_package(
        r#"
@test
fn c1() -> Result[(), ()] {
    let mut b = model_bounds()
    b.depth = 10
    let _ = std.model.explore(counter(false), b)
    if explore_counter_closed() { Ok(()) } else { Error(()) }
}

@test
fn c3() -> Result[(), ()] {
    if explore_counter_depth() { Ok(()) } else { Error(()) }
}
"#,
    );
    let text = PackageLaw::pass(law.run(&["test", "app", "--write-laws", "-j", "1"]));
    let rows = text
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("model."));
    assert_eq!(
        rows.collect::<Vec<_>>(),
        [
            "model.check  explore_counter_closed#1  closed (3, 3, 2); witnessed wrap 1",
            "model.explore  c1#1  closed (3, 3, 2); witnessed wrap 1",
            "model.explore  explore_counter_closed#1  closed (3, 3, 2); witnessed wrap 1",
            "model.explore  explore_counter_depth#1  to depth 1 (depth=1); witnessed wrap 0",
        ],
        "{text}"
    );
    let lock = std::fs::read_to_string(law.path("app/hirsel.laws")).unwrap();
    let rows = lock
        .lines()
        .skip(1)
        .map(|line| line.rsplit_once(" rows=").unwrap().1);
    assert_eq!(
        rows.collect::<Vec<_>>(),
        [
            "model.check@local/app@1/main/explore_counter_closed#1:closed:3/3/2;model.explore#1:closed:3/3/2;model.explore@local/app@1/main/explore_counter_closed#1:closed:3/3/2",
            "model.explore@local/app@1/main/explore_counter_depth#1:to-depth:1",
        ],
        "{lock}"
    );

    // C1's own exploration drops to C3's depth bound: the explorer stops at
    // depth 1 before the counter closes, so the locked closed row regresses
    // while both tests still pass.
    law.write("base.laws", lock);
    let source = std::fs::read_to_string(law.path("app/main.hirsel")).unwrap();
    law.write(
        "app/main.hirsel",
        source.replace("b.depth = 10", "b.depth = 1"),
    );
    let (status, text, stderr) =
        law.run(&["test", "app", "--laws-baseline", "base.laws", "--json"]);
    assert_eq!(status, Some(1), "{text}\n{stderr}");
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(
        report["tests"]
            .as_array()
            .unwrap()
            .iter()
            .all(|test| test["passed"] == true)
    );
    assert_eq!(
        report["law_regressions"],
        serde_json::json!(["local/app@1/main/c1 model.explore#1: to depth 1 below closed 3/3/2"])
    );
}

#[test]
fn law_lock_of_a_package_stays_beside_its_manifest() {
    // bug: naming a directory inside a package wrote the package's inventory over that
    // directory's own lock, dropping its rows while staging the Opus RFC vectors.
    let law = PackageLaw::new();
    law.app("app", "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [(\"laws.hirsel\", \"main\")], root_limit: Some(67108864), grants: [], runs: [])),");
    law.write("app/laws.hirsel", PROP_LAW_PACKAGE);
    PackageLaw::pass(law.run(&["laws", "write", "app"]));
    let written = std::fs::read_to_string(law.path("app/hirsel.laws")).unwrap();
    let staged = "hirsel.laws 1\nopus@1/tests/rfc_vectors src=0000000000000007 sig=0000000000000008 run=0000000000000009 bug=- oracle=- rows=pending\n";
    law.write("app/vectors/hirsel.laws", staged);
    PackageLaw::pass(law.run(&["laws", "write", "app/vectors"]));
    assert_eq!(
        std::fs::read_to_string(law.path("app/vectors/hirsel.laws")).unwrap(),
        staged
    );
    assert_eq!(
        std::fs::read_to_string(law.path("app/hirsel.laws")).unwrap(),
        written
    );
}

#[test]
fn laws_check_dot_inside_a_package_matches_the_path_form() {
    // bug: `hirsel laws check .` inside a workspace member read no lock and
    // reported every test missing, while `hirsel laws check <member>` from the
    // workspace root passed.
    let law = PackageLaw::new();
    law.write("work/hirsel.hcfg", "pkg_v1.Workspace(members: [\"app\"])\n");
    law.app("work/app", "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [(\"laws.hirsel\", \"main\")], root_limit: Some(67108864), grants: [], runs: [])),");
    law.write("work/app/laws.hirsel", PROP_LAW_PACKAGE);
    PackageLaw::pass(law.run(&["laws", "write", "work/app"]));
    let written = std::fs::read_to_string(law.path("work/app/hirsel.laws")).unwrap();
    let by_path = law.run(&["laws", "check", "work/app"]);
    PackageLaw::pass(by_path);
    let by_dot = law.run_at("work/app", &["laws", "check", "."]);
    PackageLaw::pass(by_dot);
    PackageLaw::pass(law.run_at("work/app", &["laws", "write", "."]));
    assert_eq!(
        std::fs::read_to_string(law.path("work/app/hirsel.laws")).unwrap(),
        written
    );
    assert!(!law.path("work/app/app/hirsel.laws").exists());
}

fn run_std_contract(selector: &str, timeout: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let status = std::process::Command::new("python3")
        .current_dir(root)
        .arg("core/tools/std_native.py")
        .arg("--compiler")
        .arg(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .arg("--runtime")
        .arg(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap())
        .arg("--cc")
        .arg(hirsel_driver_fixtures::test_cc())
        .args([
            "--backend",
            "cranelift",
            "--filter",
            selector,
            "--timeout",
            timeout,
        ])
        .status()
        .unwrap();
    assert!(status.success(), "{selector}");
}

#[test]
fn http_asset_validators() {
    run_std_contract("http_connection:http_asset_validators", "30");
}

#[test]
fn http_stream_allowance_message() {
    run_std_contract(
        "http_connection_request:http_stream_allowance_message",
        "30",
    );
}

#[test]
fn http_dir_asset_ranges() {
    run_std_contract("http_assets:http_dir_asset_ranges", "30");
}

#[test]
fn http_disk_asset_budget() {
    run_std_contract("http_connection_request:http_disk_asset_budget", "30");
}

#[test]
fn narrow_udp_bind_and_denied_connect() {
    run_std_contract("net:udp_gro_first_truncates", "300");
}

#[test]
fn net_socket_served_by_receiving_unit() {
    run_std_contract("net:socket_served_by_receiving_unit", "300");
}
