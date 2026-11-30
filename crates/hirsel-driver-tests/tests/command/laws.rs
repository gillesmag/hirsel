use super::PackageLaw;
use hirsel_driver_fixtures::{PACKAGE_MAIN, PROP_LAW_PACKAGE};

#[test]
fn law_lock_names_types_and_constructors_by_resolved_identity() {
    let law = PackageLaw::new();
    law.write(
        "work/hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["app", "selected", "decoy"])"#,
    );
    law.manifest(
        "work/app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")],
        dependencies: [
            ("selected", Path(package: "fixture.test/selected", major: 1, path: "../selected", authority: [])),
            ("decoy", Path(package: "fixture.test/decoy", major: 1, path: "../decoy", authority: [])),
        ],
        tests: Some(Tests(sources: [("laws.hirsel", "laws")], root_limit: Some(67108864), grants: [], runs: []))"#,
    );
    law.write("work/app/main.hirsel", PACKAGE_MAIN);
    let selected = r#"
pub type Shape = Hit(u64) | Miss
pub fn shape() -> Shape { Hit(1u64) }
pub fn accepts(s: Shape) -> bool { match s { Hit(1u64) => true, _ => false } }
pub type Record { code: u64 }
@compact(u32)
pub type Written = Leaf(u64) | Empty
"#;
    law.library(
        "work/selected",
        "fixture.test/selected",
        "1.0.0",
        selected,
        "",
    );
    let decoy = r#"
pub type Shape = Outcome(u64) | Hit(u64) | LocalHit(u64) | Handle(u64) | Leaf(u64)
pub type Record { code: u64 }
"#;
    let decoy_path = "work/decoy/decoy.hirsel";
    law.library("work/decoy", "fixture.test/decoy", "1.0.0", decoy, "");
    let source = r#"
type Outcome { code: u64 }
type Local = LocalHit(u64)
resource type Handle { code: u64 } drop(h) { let _ = h.code }
const SAMPLE: selected.Shape = Hit(1u64)

@test
fn inferred_record() -> Result[(), ()] {
    let observed = Outcome(code: 1u64)
    if observed.code == 1 { Ok(()) } else { Error(()) }
}

@test
fn inferred_variant() -> Result[(), ()] {
    let observed = LocalHit(1u64)
    match observed { LocalHit(1u64) => Ok(()), _ => Error(()) }
}

@test
fn resource_literal() -> Result[(), ()] {
    let opened: Result[Handle, (Capacity, u64)] = Handle(code: 1u64)
    let _ = opened
    Ok(())
}

@test
fn expected_variant() -> Result[(), ()] {
    if selected.accepts(Hit(1u64)) { Ok(()) } else { Error(()) }
}

@test
fn variant_pattern() -> Result[(), ()] {
    match selected.shape() { Hit(1u64) => Ok(()), _ => Error(()) }
}

@test
fn closure_pattern() -> Result[(), ()] {
    let choose = fn() -> bool { match selected.shape() { Hit(1u64) => true, _ => false } }
    if choose() { Ok(()) } else { Error(()) }
}

@test
fn constant_initialiser() -> Result[(), ()] {
    let _ = SAMPLE
    Ok(())
}

fn signature_type(s: selected.Record) -> u64 { s.code }

@test
fn qualified_constructor() -> Result[(), ()] {
    let record = selected.Record(code: 1u64)
    if record.code == 1 { Ok(()) } else { Error(()) }
}

@test
fn type_in_signature() -> Result[(), ()] {
    let _ = signature_type
    Ok(())
}

@test
fn type_in_body() -> Result[(), ()] {
    let _ = fn(s: selected.Record) -> u64 { s.code }
    Ok(())
}

@test
fn writer_literal() -> Result[(), ()] {
    region r {
        let _ = build_in(r, bytes 64, fn(mut d: Dest[selected.Written]) -> Result[Child[selected.Written], BuildError] {
            dest.put(mut d, Leaf(1u64))
        })
    }
    Ok(())
}
"#;
    law.write("work/app/laws.hirsel", source);
    let lock = "work/app/hirsel.laws";
    PackageLaw::pass(law.run(&["laws", "write", "work/app"]));
    let before = std::fs::read_to_string(law.path(lock)).unwrap();

    // Reproduce DTLS: the inferred local record shares its name with a
    // variant of an unrelated package already in the dependency graph.
    let edited_decoy = decoy.replace("Leaf(u64)", "Leaf(u64) | Extra");
    law.write(decoy_path, &edited_decoy);
    PackageLaw::pass(law.run(&["laws", "write", "work/app"]));
    let after = std::fs::read_to_string(law.path(lock)).unwrap();
    let inferred = |lock: &str| {
        lock.lines()
            .find(|line| line.starts_with("local/app@1/laws/inferred_record "))
            .unwrap()
            .to_owned()
    };
    assert_eq!(inferred(&after), inferred(&before));

    // Cover every form in the fixture, including qualified references to a
    // record type declared by both packages.
    law.write(decoy_path, edited_decoy.replace("code: u64", "code: bool"));
    PackageLaw::pass(law.run(&["laws", "check", "work/app"]));
    assert_eq!(after, before);

    // Change only the selected type signatures. The public function
    // signatures and all law sources stay byte-identical.
    law.write(
        "work/selected/selected.hirsel",
        selected
            .replace("| Miss", "| Miss | Other")
            .replace("type Record {", "type Record: send {")
            .replace("| Empty", "| Empty | More"),
    );
    let (status, stdout, stderr) = law.run(&["laws", "check", "work/app"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let changed: Vec<_> = stdout
        .lines()
        .map(|line| line.split_once(": sig ").unwrap().0)
        .map(|path| path.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(
        changed,
        [
            "closure_pattern",
            "constant_initialiser",
            "expected_variant",
            "qualified_constructor",
            "type_in_body",
            "type_in_signature",
            "variant_pattern",
            "writer_literal",
        ],
    );

    law.write(
        "work/app/laws.hirsel",
        format!("{source}\ntype AlsoLocal = LocalHit(u64)\n"),
    );
    let (status, stdout, stderr) = law.run(&["laws", "write", "work/app"]);
    assert_ne!(status, Some(0), "{stdout}\n{stderr}");
    assert!(
        format!("{stdout}\n{stderr}").contains("two visible types declare the variant `LocalHit`"),
        "{stdout}\n{stderr}",
    );
    assert_eq!(std::fs::read_to_string(law.path(lock)).unwrap(), before);
}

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
fn law_report_totals_each_phase_and_keeps_its_slowest_reads() {
    use hirsel_core_driver::{Store, meter::law_report};
    use hirsel_core_ids::law_report::now;
    use std::fs::{File, OpenOptions};
    use std::time::Duration;

    let fixture = PackageLaw::new();
    let report = fixture.path("tests.jsonl");
    File::create(&report).unwrap();
    let store_root = fixture.path("timing-store");
    let store = Store::new(&store_root).unwrap();
    let slow = hirsel_core_ids::ContentHash([0; 32]);
    let fifo = store.path(slow);
    let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: the name is an owned, NUL-terminated path in the test directory.
    assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);

    let _report = law_report::enter(Some(law_report::Report::open(&report).unwrap()));
    let phase = law_report::span("compile_check");
    let start = now();
    let key = store.put(b"known hit").unwrap();
    let write_bound = now() - start;
    let start = now();
    assert_eq!(store.get(key).unwrap().as_deref(), Some(&b"known hit"[..]));
    let hit_bound = now() - start;
    drop(phase);

    let phase = law_report::span("test_preparation");
    let mut fast_ns = 0;
    let mut hits_bound = 0;
    for _ in 0..8 {
        let start = now();
        assert_eq!(store.get(key).unwrap().as_deref(), Some(&b"known hit"[..]));
        let elapsed = now() - start;
        fast_ns = fast_ns.max(elapsed);
        hits_bound += elapsed;
    }
    let delay = Duration::from_nanos(fast_ns) + Duration::from_millis(5);
    let slow_reads: Vec<_> = (0..32)
        .map(|_| {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    // Opening the writer waits for the reader. Until this
                    // writer closes, the reader cannot return its miss.
                    let _writer = OpenOptions::new().write(true).open(&fifo).unwrap();
                    std::thread::sleep(delay);
                });
                let start = now();
                assert_eq!(store.get(slow).unwrap(), None);
                start..=now()
            })
        })
        .collect();
    drop(phase);

    let rows: Vec<serde_json::Value> = std::fs::read_to_string(report)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let stats = |phase| {
        rows.iter()
            .find(|row| row["phase"] == phase)
            .unwrap()
            .get("store")
            .expect("completed phase must contain its Store totals")
    };
    let compile = stats("compile_check");
    for (outcome, bound) in [("hit", hit_bound), ("write", write_bound)] {
        assert_eq!(compile[outcome]["count"], 1);
        assert!((1..=bound).contains(&compile[outcome]["elapsed_ns"].as_u64().unwrap()));
    }
    assert_eq!(compile["miss"]["count"], 0);

    let prepare = stats("test_preparation");
    assert_eq!(prepare["hit"]["count"], 8);
    assert!((1..=hits_bound).contains(&prepare["hit"]["elapsed_ns"].as_u64().unwrap()));
    assert_eq!(prepare["miss"]["count"], 32);
    assert_eq!(prepare["write"]["count"], 0);
    let shortest = delay.as_nanos() as u64 * 32;
    let longest = slow_reads
        .iter()
        .map(|read| read.end() - read.start())
        .sum();
    let miss_ns = prepare["miss"]["elapsed_ns"].as_u64().unwrap();
    assert!((shortest..=longest).contains(&miss_ns));

    let mut retained = Vec::new();
    let mut retained_ns = 0;
    let mut previous = u64::MAX;
    for sample in prepare["slowest"].as_array().unwrap() {
        let start = sample["start_ns"].as_u64().unwrap();
        let elapsed = sample["elapsed_ns"].as_u64().unwrap();
        assert_eq!(sample["outcome"], "miss");
        assert!((fast_ns + 1..=previous).contains(&elapsed));
        previous = elapsed;
        retained_ns += elapsed;
        retained.push(
            slow_reads
                .iter()
                .position(|read| read.contains(&start) && read.contains(&(start + elapsed)))
                .unwrap(),
        );
    }
    retained.sort_unstable();
    assert_eq!(retained, (0..32).collect::<Vec<_>>());
    assert_eq!(miss_ns, retained_ns);
}

#[test]
fn law_report_keeps_completed_phases_when_the_package_is_killed() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let law = PackageLaw::new();
    law.app(
        "app",
        "tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])), dependencies: [],",
    );
    law.write(
        "app/main.hirsel",
        "@test fn first() -> Result[(), ()] { Ok(()) }\n\
         @test fn second() -> Result[(), ()] { loop {} }\n",
    );
    let report = law.path("tests.jsonl");
    std::fs::File::create(&report).unwrap();
    let read = || {
        std::fs::read_to_string(&report)
            .unwrap()
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let mut child = law
        .command(&["test", "app", "--laws", "--json", "-j", "1"], "packages")
        .env(hirsel_core_ids::law_report::OUTPUT_ENV, &report)
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    let started = loop {
        let reached_second = read()
            .iter()
            .filter(|row| row["phase"] == "worker_startup")
            .count()
            == 2;
        if reached_second || Instant::now() >= deadline || child.try_wait().unwrap().is_some() {
            break reached_second;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if child.try_wait().unwrap().is_none() {
        // SAFETY: this test created a separate group for the compiler and its
        // test workers. Stop the blocked worker along with its supervisor.
        let group = -i32::try_from(child.id()).unwrap();
        assert_eq!(unsafe { libc::kill(group, libc::SIGKILL) }, 0);
    }
    let status = child.wait().unwrap();
    let rows = read();
    assert!(started, "exit {status}, records {rows:?}");
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    assert!(!rows.iter().any(|row| row.get("tests").is_some()));
    let bodies = rows
        .iter()
        .filter(|row| row["phase"] == "body")
        .collect::<Vec<_>>();
    let [body] = bodies.as_slice() else {
        panic!("the first body must survive the kill: {rows:?}");
    };
    let second = rows
        .iter()
        .rfind(|row| row["phase"] == "worker_startup")
        .unwrap();
    assert!(body["end_ns"].as_u64().unwrap() <= second["start_ns"].as_u64().unwrap());
    assert!(rows.iter().any(|row| row["phase"] == "compile_check"));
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
