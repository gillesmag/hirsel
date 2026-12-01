use super::PackageLaw;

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
    let text = PackageLaw::pass(law.run(&["test", "app", "--laws", "-j", "1"]));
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
    let text = PackageLaw::pass(law.run(&["test", "app", "--laws", "-j", "1"]));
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
}

#[test]
fn refusal_cases_keep_their_corpus_rules() {
    // bug: a matcher that passes every case, or reads the wrong line, would let a
    // package's refusal promise break unnoticed. The runner's cases moved from the
    // compiler corpus, whose rules and sites (one line up, without the old header)
    // are the oracle.
    // The copies sit at `<library root>/programs/<name>`, so the toolchain supplies
    // them and the runner binds its private PACK-17 operations; a `runner@1` anywhere
    // else is a plain package (launch.md, "Private prefix").
    let law = PackageLaw::new();
    let libraries = law.path("work");
    std::fs::create_dir(&libraries).unwrap();
    for entry in std::fs::read_dir(&law.libraries).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() != "programs" {
            std::os::unix::fs::symlink(entry.path(), libraries.join(entry.file_name())).unwrap();
        }
    }
    let programs = law.libraries.join("programs");
    for package in ["store", "runner"] {
        copy_tree(
            &programs.join(package),
            &law.path(&format!("work/programs/{package}")),
        );
    }
    law.write(
        "work/programs/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"store\", \"runner\"])\n",
    );
    let cases = [
        ("refusals/ctx-escape.hirsel", "OWN-20", "3:49"),
        ("refusals/ctx-send.hirsel", "CONC-2", "6:46"),
        ("refusals/ctx-store.hirsel", "OWN-19", "4:13"),
    ];
    let rows = |expect: Option<i32>| {
        let (status, text, stderr) = law.run(&[
            "test",
            "work/programs/runner",
            "--libraries",
            libraries.to_str().unwrap(),
            "--filter",
            "no test has this name",
            "--json",
        ]);
        assert_eq!(status, expect, "{text}\n{stderr}");
        let report: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut rows: Vec<(String, bool)> = report["tests"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["refusal"] == true)
            .map(|row| {
                (
                    row["definition"].as_str().unwrap().to_owned(),
                    row["passed"] == true,
                )
            })
            .collect();
        rows.sort();
        rows
    };
    let all = |passed: bool| -> Vec<(String, bool)> {
        cases
            .iter()
            .map(|(path, ..)| ((*path).to_owned(), passed))
            .collect()
    };
    assert_eq!(rows(Some(0)), all(true));
    let originals: Vec<String> = cases
        .iter()
        .map(|(path, ..)| {
            std::fs::read_to_string(law.path(&format!("work/programs/runner/{path}"))).unwrap()
        })
        .collect();
    let edit = |change: &dyn Fn(&str, &str) -> String| {
        for ((path, rule, at), source) in cases.iter().zip(&originals) {
            let file = format!("work/programs/runner/{path}");
            let line = format!("// expect: refuse {rule} at {at}");
            assert!(source.contains(&line), "{path}");
            law.write(&file, source.replacen(&line, &change(rule, at), 1));
        }
    };
    edit(&|_, at| format!("// expect: refuse PROG-2 at {at}"));
    assert_eq!(rows(Some(1)), all(false));
    edit(&|rule, at| {
        let (line, column) = at.split_once(':').unwrap();
        let line: u32 = line.parse().unwrap();
        format!("// expect: refuse {rule} at {}:{column}", line + 1)
    });
    assert_eq!(rows(Some(1)), all(false));
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            // A fresh file, not the read-only mode of a build input, so the law can edit it.
            std::fs::write(target, std::fs::read(entry.path()).unwrap()).unwrap();
        }
    }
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
fn http_file_changed_mid_send() {
    run_std_contract("http_writer:http_file_changed_mid_send", "30");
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

#[test]
fn noalloc_admits_nothing() {
    run_std_contract("noalloc:noalloc_admits_nothing", "120");
}
