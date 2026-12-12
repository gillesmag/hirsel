#[test]
fn l38_l39_update_and_audit() {
    audit_uses_declared_reach();
    audit_json_witnesses_the_refusal_path();
    l38_aliases_share_nominal_identity();
    l39_selection_rechecks_the_reader();
    update_refuses_widening_and_audit_reports_effects();
}

fn audit_uses_declared_reach() {
    let law = PackageLaw::new();
    law.write(
        "hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["app", "declared"])"#,
    );
    law.library(
        "declared",
        "local/declared",
        "1.0.0",
        r#"
pub fn share[T](_state: T, key: Secret) -> Secret { secret.share(key) }

pub fn impossible[T: float + key](_state: T) -> (Clock, ClockHand) {
    provide.clock(0, 0)
}

pub type Tick[T: codec]: codec via u64 (to: ticks, from: from_ticks) { ticks: u64 }
fn ticks[T: codec](t: Tick[T]) -> View[u64] in t { view t.ticks }
fn from_ticks[T: codec](take n: u64) -> Result[Tick[T], ()] {
    let _ = provide.clock(0, 0)
    Ok(Tick(ticks: n))
}

pub fn read[T: codec](b: Bytes) -> Result[T, std.codec.DecodeError] {
    std.codec.decode(std.codec.of(), b)
}

fn read_again[T: codec](b: Bytes, n: u64) -> Result[T, std.codec.DecodeError] {
    if n == 0 { read(b) } else { read_again(b, n - 1) }
}

pub fn read_tick[T: codec](b: Bytes) -> Result[Tick[T], std.codec.DecodeError] {
    read_again(b, 0)
}
"#,
        r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],"#,
    );
    let app = |authority: &str| {
        law.app(
            "app",
            &format!(
                r#"dependencies: [("declared", Path(package: "local/declared", major: 1, path: "../declared", authority: {authority}))],"#
            ),
        );
    };
    app("[Clock, Secret]");
    let audit = |expected_checks, expected_hits| {
        let mut command = law.command(&["audit", "app", "--json"], "packages");
        command.env("HIRSEL_TRACE_PACKAGE_WORK", "1");
        let (status, out, stderr) = PackageLaw::output(command);
        assert_eq!(status, Some(0), "{out}\n{stderr}");
        let work: Vec<serde_json::Value> = stderr
            .lines()
            .filter_map(|line| line.strip_prefix("hirsel-package-work "))
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let count = |field: &str| {
            work.iter()
                .filter_map(|row| row[field].as_u64())
                .sum::<u64>()
        };
        assert_eq!(count("authority_checks"), expected_checks, "{work:?}");
        assert_eq!(count("authority_cache_hits"), expected_hits, "{work:?}");
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        json["result"]["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "local/declared@1")
            .unwrap()["card"]
            .clone()
    };
    let declared = audit(1, 0);
    assert_eq!(audit(0, 1), declared);
    assert_eq!(
        declared["reached"]["declared/share"]["kinds"],
        serde_json::json!(["Secret"]),
        "{declared}"
    );
    assert_eq!(
        declared["reached"]["declared/impossible"]["kinds"],
        serde_json::json!([])
    );
    assert_eq!(
        declared["reached"]["declared/read"]["kinds"],
        serde_json::json!([])
    );
    assert_eq!(
        declared["reached"]["declared/Tick"]["kinds"],
        serde_json::json!(["Clock"])
    );
    assert_eq!(
        declared["reached"]["declared/read_tick"]["kinds"],
        serde_json::json!(["Clock"])
    );
    assert_eq!(declared["verdict"], serde_json::json!(["Clock", "Secret"]));

    law.write(
        "app/main.hirsel",
        format!(
            "{}\npub fn use_share(s: Secret) -> Secret {{ declared.share(0u64, s) }}\n",
            super::PACKAGE_MAIN
        ),
    );
    assert_eq!(audit(1, 0), declared);

    app("[Clock]");
    PackageLaw::pass(law.run(&["lock", "app"]));
    PackageLaw::refuse(
        law.run(&["check", "app", "--frozen"]),
        concat!(
            "./app/hirsel.hcfg: dependencies.declared: local/declared@1 reaches Secret, which authority = [\"Clock\"] does not grant\n",
            "  Secret: local/declared@1/declared/share -> SecretShare"
        ),
    );
}

/// `exec.spawn` is a `core` function over the bodiless `ExecSpawn` operation; `host.connect`
/// is the bodiless `Connect` operation itself.
const REACH_EXEC: &str =
    "local/lib@1/lib/ping -> local/lib@1/lib/dial -> core@1/exec/spawn -> ExecSpawn";
const REACH_BASE: &str = r#"
pub fn ping(n: Net, addr: Addr, e: Exec, l: Launch) -> Result[Socket, NetError] waits {
    dial(n, addr, e, l)
}
pub fn relay(n: Net, addr: Addr, e: Exec, l: Launch) -> Result[Socket, NetError] waits {
    let _ = exec.spawn(e, l)
    host.connect(n, addr, Never)
}
fn dial(n: Net, addr: Addr, e: Exec, l: Launch) -> Result[Socket, NetError] waits {
    host.connect(n, addr, Never)
}
"#;
const REACH_HEAD: &str = r#"
pub fn ping(n: Net, addr: Addr, e: Exec, l: Launch) -> Result[Socket, NetError] waits {
    dial(n, addr, e, l)
}
pub fn relay(n: Net, addr: Addr, e: Exec, l: Launch) -> Result[Socket, NetError] waits {
    host.connect(n, addr, Never)
}
fn dial(n: Net, addr: Addr, e: Exec, l: Launch) -> Result[Socket, NetError] waits {
    let _ = exec.spawn(e, l)
    host.connect(n, addr, Never)
}
"#;

/// Members `app` and `lib`, with `app` binding `lib` under `authority`.
fn reach_workspace(law: &PackageLaw, source: &str, authority: &str) {
    law.write(
        "hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["app", "lib"])"#,
    );
    law.library(
        "lib",
        "local/lib",
        "1.0.0",
        source,
        r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],"#,
    );
    law.app(
        "app",
        &format!(
            r#"dependencies: [("lib", Path(package: "local/lib", major: 1, path: "../lib", authority: {authority}))],"#
        ),
    );
}

/// The bug: `audit --json` names a different call path than the refusal, or none, for a
/// kind an export reaches through a private callee. The oracle is the path read off
/// `REACH_HEAD`.
fn audit_json_witnesses_the_refusal_path() {
    let law = PackageLaw::new();
    reach_workspace(&law, REACH_HEAD, "[Net]");
    let (status, json, stderr) = law.run(&["audit", "app", "--json"]);
    assert_eq!(status, Some(2), "{json}\n{stderr}");
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["v"], 2);
    assert_eq!(json["error"]["code"], "authority_denied");
    assert!(
        json["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains(REACH_EXEC)),
        "{json}"
    );
    let card = &json["result"]["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "local/lib@1")
        .unwrap()["card"];
    assert_eq!(
        card["witness"],
        serde_json::json!({"Net": "local/lib@1/lib/relay -> Connect", "Exec": REACH_EXEC})
    );
    assert_eq!(
        card["reached"]["lib/ping"]["witness"],
        serde_json::json!({
            "Net": "local/lib@1/lib/ping -> local/lib@1/lib/dial -> Connect",
            "Exec": REACH_EXEC,
        })
    );
    assert_eq!(
        card["reached"]["lib/relay"]["witness"],
        serde_json::json!({"Net": "local/lib@1/lib/relay -> Connect"})
    );
}

/// The bug: a callee's body changes and an export with an unchanged signature starts to
/// reach `Exec`, while another stops reaching it, and the audit does not show it. The
/// oracle is the kind set of each revision and the call path, read off the two sources.
#[test]
fn audit_since_diffs_own_packages_against_a_revision() {
    let law = PackageLaw::new();
    reach_workspace(&law, REACH_BASE, "[Net, Exec]");
    audit_base(&law, &["hirsel.hcfg", "app", "lib"]);
    let since = |json: &[&str]| law.run(&[&["audit", "app", "--since", "base"], json].concat());
    assert_eq!(
        PackageLaw::pass(since(&[])),
        "hirsel: authority unchanged since base\n"
    );

    law.write("lib/lib.hirsel", REACH_HEAD);
    let (status, text, stderr) = since(&[]);
    assert_eq!(status, Some(2), "{text}\n{stderr}");
    assert_eq!(
        text,
        format!(
            "local/lib@1 since base\n  lib/ping: + Exec\n    Exec: {REACH_EXEC}\n  lib/relay: - Exec\n"
        )
    );
    let (status, json, stderr) = since(&["--json"]);
    assert_eq!(status, Some(2), "{json}\n{stderr}");
    let envelope: serde_json::Value = serde_json::from_str(&json).unwrap();
    let json = &envelope["result"];
    assert_eq!(json["since"], "base");
    let packages = json["packages"].as_array().unwrap();
    assert_eq!(packages.len(), 1, "{json}");
    assert_eq!(packages[0]["id"], "local/lib@1");
    let exports = &packages[0]["diff"]["exports"];
    assert_eq!(
        exports["lib/ping"]["reached"],
        serde_json::json!({"added": ["Exec"], "removed": []})
    );
    assert_eq!(
        exports["lib/ping"]["witness"],
        serde_json::json!({"Exec": REACH_EXEC})
    );
    assert_eq!(
        exports["lib/relay"]["reached"],
        serde_json::json!({"added": [], "removed": ["Exec"]})
    );
    assert_eq!(exports["lib/relay"]["witness"], serde_json::json!({}));
}

fn audit_base(law: &PackageLaw, paths: &[&str]) {
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(law.dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "-q"]);
    git(&[&["add", "--"], paths].concat());
    let tree = git(&["write-tree"]);
    git(&["update-ref", "refs/tags/base", tree.trim()]);
}

#[test]
fn audit_since_treats_removing_public_noalloc_as_breaking() {
    use serde_json::{Value, json};
    let law = PackageLaw::new();
    law.library(
        "api",
        "local/api",
        "1.0.0",
        "pub fn value() -> u64 noalloc { 1u64 }\nfn hidden() -> u64 { 2u64 }\n",
        "",
    );
    audit_base(&law, &["api"]);
    let since = ["audit", "api", "--since", "base", "--offline"];
    let only_private = "fn hidden() -> u64 noalloc { 2u64 }\n";
    law.write(
        "api/api.hirsel",
        format!("pub fn value() -> u64 noalloc {{ 1u64 }}\n{only_private}"),
    );
    assert_eq!(
        PackageLaw::pass(law.run(&since)),
        "hirsel: authority unchanged since base\n"
    );

    for (before, after, status, message) in [
        (true, false, 2, "removed noalloc (breaking)"),
        (false, true, 0, "added noalloc (compatible)"),
    ] {
        let write = |promised| {
            let mark = if promised { " noalloc" } else { "" };
            law.write(
                "api/api.hirsel",
                format!("pub fn value() -> u64{mark} {{ 1u64 }}\n{only_private}"),
            );
        };
        write(before);
        audit_base(&law, &["api"]);
        write(after);
        let (actual, text, error) = law.run(&since);
        assert_eq!(actual, Some(status), "{text}{error}");
        assert_eq!(
            text,
            format!("local/api@1 since base\n  api/value: {message}\n")
        );
        let (actual, text, error) = law.run(&[&since[..], &["--json"]].concat());
        assert_eq!(actual, Some(status), "{text}{error}");
        let envelope: Value = serde_json::from_str(&text).unwrap();
        let report = &envelope["result"];
        assert_eq!(
            report["packages"][0]["diff"]["exports"]["api/value"]["noalloc"],
            json!({"before": before, "after": after, "breaking": before})
        );
    }
}

#[test]
fn audit_checks_test_bindings_only_for_members_whose_tests_it_checks() {
    let law = PackageLaw::new();
    law.write(
        "work/hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["app", "support", "helper"])"#,
    );
    law.library(
        "work/helper",
        "fixture.test/helper",
        "1.0.0",
        "pub fn answer() -> u64 { 42u64 }\n",
        "",
    );
    law.library(
        "work/support",
        "fixture.test/support",
        "1.0.0",
        "pub fn answer() -> u64 { 42u64 }\n",
        r#"dependencies: [], tests: Some(Tests(
            sources: [], root_limit: None, grants: [], runs: [],
            dependencies: Some([("only_for_support", Path(package: "fixture.test/helper",
                major: 1, path: "../helper", authority: []))]),
        )),"#,
    );
    law.app(
        "work/app",
        r#"dependencies: [("helper", Path(package: "fixture.test/helper",
            major: 1, path: "../helper", authority: []))],
        tests: Some(Tests(
            sources: [("answer.hirsel", "main")], root_limit: None, grants: [], runs: [],
            dependencies: Some([("probe", Path(package: "fixture.test/support",
                major: 1, path: "../support", authority: []))]),
        )),"#,
    );
    law.write(
        "work/app/answer.hirsel",
        "@test\nfn answer() -> Result[(), ()] { assert(probe.answer() == 42u64); Ok(()) }\n",
    );
    PackageLaw::pass(law.run(&["lock", "work"]));
    PackageLaw::pass(law.run(&["check", "work/app", "--offline"]));

    let audit = |options: &[&str]| {
        let args = ["audit", "work/app", "--frozen", "--json"];
        let output = PackageLaw::pass(law.run(&[args.as_slice(), options].concat()));
        let report: serde_json::Value = serde_json::from_str(&output).unwrap();
        report["result"]["packages"].as_array().unwrap().clone()
    };
    let tests = audit(&[]);
    let [helper, support] = tests.as_slice() else {
        panic!("expected the production and test dependencies: {tests:?}");
    };
    assert_eq!(helper["id"], "fixture.test/helper@1");
    let helper_bindings = helper["bindings"].as_array().unwrap();
    assert_eq!(helper_bindings.len(), 1, "{helper_bindings:?}");
    assert!(
        helper_bindings[0]["row"]
            .as_str()
            .unwrap()
            .ends_with("dependencies.helper")
    );
    assert_eq!(support["id"], "fixture.test/support@1");
    assert!(
        support["bindings"][0]["row"]
            .as_str()
            .unwrap()
            .ends_with("tests.dependencies.probe")
    );
    assert_eq!(audit(&["--release"]), [helper.clone()]);
}

#[test]
fn audit_omits_runner_internal_packages_but_keeps_user_bindings() {
    let law = PackageLaw::new();
    let install = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .canonicalize()
        .unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(install.join("hirsel"))
            .current_dir(law.dir.path())
            .env("XDG_CACHE_HOME", law.path("cache"))
            .args(args)
            .args(["--package-store", law.path("packages").to_str().unwrap()])
            .output()
            .unwrap_or_else(|error| panic!("{} {args:?}: {error}", install.display()));
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let runner = install.join("core-packages/runner-1.hpkg");
    let output = run(&[
        "inspect",
        runner.to_str().unwrap(),
        "--module",
        "runner",
        "--filter",
        "Registry",
    ]);
    assert!(output.contains("runner@1/runner/Registry\t"), "{output}");
    law.fixture_json();
    law.library("app", "fixture.test/place", "1.0.0", "pub fn answer() -> u64 { json.version() }\n", &format!(r#"dependencies: [("runner", Toolchain(package: "runner", major: 1, authority: [])), ("json", Published(package: "fixture.test/json", major: 1, root: "{PACKAGE_X}", locator: Archive("json.hpkg"), authority: []))],"#));
    std::fs::copy(law.path("vendor/jx.hpkg"), law.path("app/json.hpkg")).unwrap();
    run(&["pack", "app", "--output", "place.hpkg"]);
    let output = run(&["audit", "app", "--offline", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&output).unwrap();
    let packages = report["result"]["packages"].as_array().unwrap();
    assert_eq!(
        packages
            .iter()
            .map(|pkg| pkg["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["fixture.test/json@1"],
        "{output}"
    );
    assert_eq!(packages[0]["card"]["verdict"], "pure");
}

fn l38_aliases_share_nominal_identity() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.library(
        "other",
        "other.test/json",
        "1.0.0",
        "pub fn other() -> u64 { 2u64 }\n",
        "",
    );
    law.library(
        "point",
        "fixture.test/pt",
        "1.0.0",
        r#"
pub type T { v: u64 }
pub fn make() -> T { T(v: 3u64) }
pub fn get(t: T) -> u64 { t.v }
"#,
        "",
    );
    law.app("app", "");
    copy(&law, "vendor/jx.hpkg", "app/json.hpkg");
    law.fixture("other", "app/other.hpkg");
    law.fixture("point", "app/point.hpkg");
    PackageLaw::pass(invoke(&law, "app", &["json.hpkg"]));
    let snapshot = || {
        [
            fs::read(law.path("app/hirsel.hcfg")).unwrap(),
            fs::read(law.path("app/hirsel.lock")).unwrap(),
        ]
    };
    let before = snapshot();
    let (status, _, stderr) = invoke(&law, "app", &["other.hpkg"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(
        stderr.contains("dependencies.json already binds fixture.test/json@1"),
        "{stderr}"
    );
    let (status, _, stderr) = invoke(&law, "app", &["other.hpkg", "--update"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(stderr.contains("unknown option `--update`"), "{stderr}");
    assert_eq!(snapshot(), before);
    PackageLaw::pass(invoke(&law, "app", &["other.hpkg", "--as", "bjson"]));
    PackageLaw::pass(invoke(&law, "app", &["point.hpkg", "--as", "p1"]));
    PackageLaw::pass(invoke(&law, "app", &["point.hpkg", "--as", "p2"]));
    law.write(
        "app/main.hirsel",
        format!(
            "{}
pub fn value() -> u64 {{ json.version() * 100u64 + bjson.other() * 10u64 + p2.get(p1.make()) }}
",
            super::PACKAGE_MAIN
        ),
    );
    PackageLaw::pass(law.run(&["check", "app", "--frozen"]));
    let [manifest, lock] = snapshot();
    hirsel_core_eval::validate::install();
    let config = <hirsel_config_schema::pkg_v1::Package as hirsel_config_schema::Config>::read(
        &manifest,
        hirsel_config_schema::Limits::default(),
    )
    .unwrap();
    assert!(config.dependencies.iter().all(|(_, edge)| matches!(edge,
        hirsel_config_schema::pkg_v1::Dependency::Published { authority, .. } if authority.is_empty()
    )));
    let rows = hirsel_pkg::package_lock::parse_rows(&lock).unwrap();
    let point = hirsel_pkg::package_content::Id {
        name: "fixture.test/pt".into(),
        major: 1,
    };
    assert!(rows.contains_key(&point), "{rows:?}");
}

fn update_refuses_widening_and_audit_reports_effects() {
    let law = PackageLaw::new();
    law.app("app", "");
    let v1 = floor_fixture(
        "effects",
        [1, 0, 0],
        "",
        r#"
pub fn addresses(n: Net, name: String, mut out: List[Ip]) -> Result[u64, NetError] waits {
    host.resolve(n, name, mut out, Never)
}
pub fn ping(n: Net, addr: Addr) -> Result[Socket, NetError] waits { host.connect(n, addr, Never) }
"#,
        None,
    );
    let v2 = floor_fixture(
        "effects",
        [1, 1, 0],
        "",
        r#"
pub fn addresses(n: Net, name: String, mut out: List[Ip]) -> Result[u64, NetError] waits {
    host.resolve(n, name, mut out, Never)
}
pub fn ping(n: Net, e: Env, addr: Addr) -> Result[Socket, NetError] waits {
    let _ = env.len(e)
    host.connect(n, addr, Never)
}
"#,
        None,
    );
    let hof = floor_fixture(
        "hof",
        [1, 0, 0],
        "",
        "pub fn twice(f: fn() -> u64) -> u64 { f() + f() }\n",
        None,
    );
    let fake = floor_fixture(
        "fake",
        [1, 0, 0],
        "",
        "pub fn clock() -> (Clock, ClockHand) { provide.clock(0, 0) }\n",
        None,
    );
    for (name, content) in [("effects", &v1), ("hof", &hof), ("fake", &fake)] {
        law.write(&format!("app/{name}.hpkg"), package_bundle(&[content]));
    }
    let tail = |root: &str, authority: &str| {
        let effects = exact_row("effects", 1, root).replace("authority: []", authority);
        let hof = exact_row("hof", 1, &fixture_root(&hof));
        let fake = exact_row("fake", 1, &fixture_root(&fake))
            .replace("authority: []", "authority: [Clock]");
        format!("dependencies: [{effects}, {hof}, {fake}],")
    };
    let root = fixture_root(&v1);
    law.app("app", &tail(&root, "authority: [Net]"));
    PackageLaw::pass(law.run(&["check", "app"]));
    law.write("app/effects.hpkg", package_bundle(&[&v2]));
    let snapshot = || {
        [
            fs::read(law.path("app/hirsel.hcfg")).unwrap(),
            fs::read(law.path("app/hirsel.lock")).unwrap(),
        ]
    };
    let before = snapshot();
    let (status, stdout, stderr) = result(
        invocation_command(&law, "app", "update", &["effects"])
            .output()
            .unwrap(),
    );
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    assert!(stdout.contains("effects/ping: + Env"), "{stdout}");
    assert!(
        stderr.contains("reaches Env, which authority = [\"Net\"] does not grant"),
        "{stderr}"
    );
    assert_eq!(snapshot(), before);

    let text = PackageLaw::pass(law.run(&["audit", "app"]));
    for expected in [
        "host.resolve",
        "carried authority",
        "takes [Net], returns [Net]",
        "provides Clock",
        "verdict: conditional",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    let json = PackageLaw::pass(law.run(&["audit", "app", "--json"]));
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    let card = |name: &str| {
        &json["result"]["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == format!("fixture.test/{name}@1"))
            .unwrap()["card"]
    };
    assert_eq!(
        card("effects")["carried"]["effects/ping"]["takes"],
        serde_json::json!(["Net"])
    );
    assert_eq!(
        card("effects")["reached"]["effects/ping"]["kinds"],
        serde_json::json!(["Net"])
    );
    assert_eq!(
        card("effects")["reached"]["effects/addresses"]["operations"],
        serde_json::json!(["host.resolve"])
    );
    assert_eq!(
        card("effects")["reached"]["effects/ping"]["operations"],
        serde_json::json!([])
    );
    assert_eq!(card("effects")["verdict"], serde_json::json!(["Net"]));
    assert_eq!(card("hof")["verdict"], "conditional");
    assert_eq!(
        card("fake")["reached"]["fake/clock"]["provided"],
        serde_json::json!(["Clock"])
    );
    assert_eq!(snapshot(), before);

    // D6: the refusal's `next` is the edit that widens the ceiling, then the same update.
    let (status, refused, stderr) = result(
        invocation_command(&law, "app", "update", &["effects", "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(status, Some(1), "{refused}\n{stderr}");
    let refused: serde_json::Value = serde_json::from_str(&refused).unwrap();
    let next = refused["next"].as_array().unwrap();
    assert_eq!(next.len(), 2, "{refused}");
    assert_eq!(next[0]["kind"], "edit", "{refused}");
    let edit = &next[0]["fix"]["edits"][0];
    assert_eq!(next[0]["fix"]["applicability"], "maybe");
    assert_eq!(
        (&edit["old"], &edit["text"]),
        (&"[Net]".into(), &"[Net, Env]".into())
    );
    assert_eq!(
        next[1]["argv"],
        serde_json::json!([
            "hirsel",
            "update",
            "effects",
            "--json",
            "--package-store",
            law.path("packages").display().to_string()
        ]),
        "{refused}"
    );
    assert_eq!(snapshot(), before);
    let mut widened = String::from_utf8(before[0].clone()).unwrap();
    let span = |key: &str| edit["span"][key].as_u64().unwrap() as usize;
    widened.replace_range(span("start")..span("end"), edit["text"].as_str().unwrap());

    // The widened ceiling permits the upgrade, but does not by itself approve
    // newly reachable Env. Both renderings must leave the input files alone.
    law.app("app", &tail(&root, "authority: [Net, Env]"));
    assert_eq!(
        fs::read_to_string(law.path("app/hirsel.hcfg")).unwrap(),
        widened
    );
    let held_before = snapshot();
    let request = |args: &[&str]| {
        result(
            invocation_command(&law, "app", "update", args)
                .output()
                .unwrap(),
        )
    };
    let (status, held, stderr) = request(&["effects", "--json"]);
    assert_eq!(status, Some(75), "{held}\n{stderr}");
    let held_json: serde_json::Value = serde_json::from_str(&held).unwrap();
    assert_eq!(
        held_json["outcome"],
        serde_json::json!({"kind":"AwaitDecision","effect":"none"})
    );
    let (status, planned, stderr) = request(&["effects", "--plan", "--json"]);
    assert_eq!(status, Some(0), "{planned}\n{stderr}");
    let planned: serde_json::Value = serde_json::from_str(&planned).unwrap();
    assert_eq!(held_json["result"]["plan"], planned["result"]["plan"]);
    let export = &planned["result"]["plan"]["exports"]["fixture.test/effects@1"]["effects/ping"];
    assert_eq!(export["change"], "changed");
    assert!(export["after"].as_str().unwrap().contains("e: Env"));
    let digest = held_json["result"]["plan_digest"].as_str().unwrap();
    law.write("app/receipt.json", held);
    law.write(
        "app/decision.hcfg",
        format!(r#"host_v1.Decision(plan_digest: "{digest}", verdict: Approve, entries: [])"#),
    );
    let decide = || {
        let args = [
            "op",
            "decide",
            "@receipt.json",
            "--decision",
            "decision.hcfg",
            "--json",
        ];
        result(
            hirsel_native_fixtures::process::tape_request_command(
                &args.map(str::to_owned),
                &law.path("app"),
            )
            .env("XDG_CACHE_HOME", law.path("cache"))
            .output()
            .unwrap(),
        )
    };
    assert_eq!(snapshot(), held_before);
    law.write(
        "app/hirsel.hcfg",
        [held_before[0].as_slice(), b"\n// edited after plan\n"].concat(),
    );
    let stale = snapshot();
    let (status, output, stderr) = decide();
    assert_eq!(status, Some(2), "{output}\n{stderr}");
    let stale_receipt: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(stale_receipt["error"]["field"], "plan_digest");
    assert_eq!(snapshot(), stale);

    law.write("app/hirsel.hcfg", &held_before[0]);
    let output = PackageLaw::pass(decide());
    let applied: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(applied["command"], "op decide");
    assert_eq!(applied["outcome"]["effect"], "committed");
    assert_eq!(applied["result"]["plan_digest"], digest);
    assert!(
        fs::read_to_string(law.path("app/hirsel.hcfg"))
            .unwrap()
            .contains(&fixture_root(&v2))
    );

    law.app("app", &tail(&fixture_root(&v2), "authority: [Net]"));
    let before = snapshot();
    let (status, json, stderr) = law.run(&["audit", "app", "--json"]);
    assert_eq!(status, Some(2), "{json}\n{stderr}");
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(
        json["result"]["packages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["card"]["verdict"] == serde_json::json!(["Net", "Env"]))
    );
    assert_eq!(snapshot(), before);
}

#[test]
fn library_assets_export_direct_verified_and_reviewed() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};

    let law = PackageLaw::new();
    let js = vec![b' '; 79000];
    let write = |version: &str, wasm: &[u8]| {
        law.library(
            "gfx",
            "fixture.test/gfx",
            version,
            "pub fn answer() -> u64 { 7u64 }\n",
            r#"dependencies: [], assets: Some(["web/load.js", "web/cmd.wasm"]),"#,
        );
        law.write("gfx/web/load.js", &js);
        law.write("gfx/web/cmd.wasm", wasm);
        law.fixture("gfx", "app/gfx.hpkg")
            .split_whitespace()
            .last()
            .unwrap()
            .to_owned()
    };
    law.app("app", "");
    let pin = write("1.0.0", b"\0asm");
    law.app(
        "app",
        &format!("dependencies: [{}],", exact_row("gfx", 1, &pin)),
    );
    PackageLaw::pass(law.run(&["check", "app"]));
    let export = |alias, out| {
        law.run(&[
            "assets", "export", "app", "--frozen", "--from", alias, "--output", out,
        ])
    };
    let changed = write("1.0.1", b"\0asm!");
    // A changed locator must not replace the frozen bytes.
    PackageLaw::pass(export("gfx", "out"));
    let rows: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(law.path("out/assets.json")).unwrap()).unwrap();
    assert_eq!(rows.len(), 2);
    for (row, (path, body)) in rows.iter().zip([
        ("web/cmd.wasm", &b"\0asm"[..]),
        ("web/load.js", js.as_slice()),
    ]) {
        let digest = Sha256::digest(body);
        assert_eq!(
            fs::read(law.path(&format!("out/gfx/{path}"))).unwrap(),
            body
        );
        assert_eq!(
            *row,
            serde_json::json!({
                "alias":"gfx","package":"fixture.test/gfx","version":"1.0.0","root":pin,
                "path":path, "bytes":body.len(), "sha256":hirsel_core_ids::hex::encode(&digest),
                "sri":format!("sha256-{}",STANDARD.encode(digest)),
            })
        );
    }
    let refused = export("gfx", "out");
    assert_eq!(refused.0, Some(2));
    assert!(refused.2.contains("absent or empty"), "{refused:?}");
    let audit = PackageLaw::pass(law.run(&["audit", "app", "--frozen"]));
    assert!(
        audit.contains("ships 2 assets, 79004 bytes: web/cmd.wasm, web/load.js"),
        "{audit}"
    );
    let update = PackageLaw::pass(result(
        invocation_command(&law, "app", "update", &["gfx", "--plan"])
            .output()
            .unwrap(),
    ));
    assert!(
        update.contains(&changed)
            && update.contains("ships 2 assets, 79005 bytes: web/cmd.wasm, web/load.js"),
        "{update}"
    );

    let shell = floor_fixture(
        "shell",
        [1, 0, 0],
        "",
        "pub fn ok() -> bool { true }\n",
        Some(("gfx", [1, 0, 0], &pin)),
    );
    let body = fs::read(law.path(&package_entry("packages", &pin))).unwrap();
    law.write("app/shell.hpkg", package_bundle(&[&shell, &body]));
    law.app(
        "app",
        &format!(
            "dependencies: [{}],",
            exact_row("shell", 1, &fixture_root(&shell))
        ),
    );
    PackageLaw::pass(law.run(&["lock", "app"]));
    for (alias, reason) in [
        ("shell", "ships no assets"),
        ("gfx", "not a direct dependency"),
    ] {
        let refusal = export(alias, "refused");
        assert_eq!(refusal.0, Some(2), "{refusal:?}");
        assert!(refusal.2.contains(reason), "{refusal:?}");
        assert!(!law.path("refused").exists());
    }
}

#[test]
fn library_assets_git_matches_member_and_refuses_links() {
    let law = PackageLaw::new();
    let server = GitServer::start(&law);
    let manifest = JSON_MANIFEST.replace("charge:", r#"assets: Some(["web/main.js"]), charge:"#);
    let tree = Tree::default()
        .file("hirsel.hcfg", &manifest)
        .file("json.hirsel", PACKAGE_X_SOURCE)
        .file("web/main.js", "abc");
    let (repo, rev) = built(tree.clone());
    server.serve("alpha.test/assets", repo);
    app_at(&law, "app");
    let added = PackageLaw::pass(server.add(
        &law,
        "app",
        &[&format!("git+https://alpha.test/assets#{rev}"), "--json"],
    ));
    law.write("member/hirsel.hcfg", manifest);
    law.write("member/json.hirsel", PACKAGE_X_SOURCE);
    law.write("member/web/main.js", "abc");
    let packed = law.fixture("member", "member.hpkg");
    let root = packed.split_whitespace().last().unwrap();
    assert!(added.contains(root), "{added}");
    assert!(law.encoded(root).ends_with(b"\x01\x0bweb/main.js\x03abc"));
    let (repo, rev) = built(
        tree.link("web/main.js", "real.js")
            .file("web/real.js", "abc"),
    );
    server.serve("alpha.test/linked", repo);
    app_at(&law, "other");
    let refusal = server.add(
        &law,
        "other",
        &[&format!("git+https://alpha.test/linked#{rev}")],
    );
    assert!(
        refusal.0 != Some(0) && refusal.2.contains("regular file"),
        "{refusal:?}"
    );
}
