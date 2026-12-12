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
    use hirsel_core_driver::Store;
    use hirsel_core_ids::law_report::now;
    use hirsel_meter::law_report;
    use std::fs::{File, OpenOptions};
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::Duration;

    let fixture = PackageLaw::new();
    let report = fixture.path("tests.jsonl");
    File::create(&report).unwrap();
    let store_root = fixture.path("timing-store");
    let store = Store::new(&store_root).unwrap();
    let slow = hirsel_core_ids::ContentHash([0; 32]);
    // Prime the listing before adding any FIFO. Each later miss discovers one
    // fresh product stamp, since the store remembers packs it already refused.
    assert_eq!(store.get(slow).unwrap(), None);
    let generation = store_root.join("packs/g0");
    std::fs::create_dir_all(&generation).unwrap();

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
        .map(|stamp| {
            let fifo = generation.join(format!("{stamp:064x}.hpack"));
            let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: the name is an owned, NUL-terminated path in the test directory.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            std::thread::scope(|scope| {
                let (go, started) = std::sync::mpsc::channel();
                let path = &fifo;
                let writer = scope.spawn(move || {
                    started.recv().unwrap();
                    std::thread::sleep(delay);
                    // A miss that skipped this FIFO must not strand a blocking writer.
                    let mut options = OpenOptions::new();
                    options.write(true).custom_flags(libc::O_NONBLOCK);
                    loop {
                        match options.open(path) {
                            Ok(_) => return true,
                            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => (),
                            Err(e) => panic!("opening {path:?}: {e}"),
                        }
                        if let Err(std::sync::mpsc::RecvTimeoutError::Disconnected) =
                            started.recv_timeout(Duration::from_millis(1))
                        {
                            return false;
                        }
                    }
                });
                let start = now();
                go.send(()).unwrap();
                let miss = store.get(slow);
                let end = now();
                drop(go);
                let paired = writer.join().unwrap();
                std::fs::remove_file(&fifo).unwrap();
                assert!(paired, "no reader for {fifo:?}, got {miss:?}");
                assert_eq!(miss.unwrap(), None);
                start..=end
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
    let libraries = library_tree(&law, &["claim_rule", "store", "runner"]);
    let cases = [
        ("refusals/configure-grants.hirsel", "LANG-9", "3:5"),
        ("refusals/configure-triggers.hirsel", "LANG-9", "3:5"),
        ("refusals/configure-wire.hirsel", "LANG-9", "3:5"),
        ("refusals/ctx-escape.hirsel", "OWN-20", "3:49"),
        ("refusals/ctx-send.hirsel", "CONC-2", "6:46"),
        ("refusals/ctx-store.hirsel", "OWN-19", "4:13"),
    ];
    // A filter that matches no test is refused with status 2 naming the filter (cli.md,
    // `--filter`), so it cannot select no tests. An empty `--failed` record selects
    // none, and the cases still run (cli.md, `--failed`).
    let filter = "no test has this name";
    let (status, _, stderr) = law.run(&[
        "test",
        "work/programs/runner",
        "--libraries",
        libraries.to_str().unwrap(),
        "--filter",
        filter,
    ]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(stderr.contains(filter), "{stderr}");
    let rows = |expect: Option<i32>| {
        let (status, text, stderr) = law.run(&[
            "test",
            "work/programs/runner",
            "--libraries",
            libraries.to_str().unwrap(),
            "--failed",
            "--json",
        ]);
        assert_eq!(status, expect, "{text}\n{stderr}");
        let report = serde_json::from_str::<serde_json::Value>(&text).unwrap()["result"].take();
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

/// A library root at `work`: the law's own libraries, with editable copies of `packages`
/// as its `programs` workspace.
fn library_tree(law: &PackageLaw, packages: &[&str]) -> std::path::PathBuf {
    let libraries = law.path("work");
    std::fs::create_dir(&libraries).unwrap();
    for entry in std::fs::read_dir(&law.libraries).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() != "programs" {
            std::os::unix::fs::symlink(entry.path(), libraries.join(entry.file_name())).unwrap();
        }
    }
    let programs = law.libraries.join("programs");
    for package in packages {
        copy_tree(
            &programs.join(package),
            &law.path(&format!("work/programs/{package}")),
        );
    }
    law.write(
        "work/programs/hirsel.hcfg",
        format!("pkg_v1.Workspace(members: {packages:?})\n"),
    );
    libraries
}

#[test]
fn libraries_supply_a_toolchain_dependency_from_source() {
    // bug: `--libraries` lost to a `Toolchain` dependency, so a mutant in the supplied
    // store passed against the installed copy (S&R 30325, 30326). The oracle is the
    // mutant itself: only store's source in the library root calls `fail`.
    let law = PackageLaw::new();
    let libraries = library_tree(&law, &["claim_rule", "store"]);
    let layout = "work/programs/store/store-api-layout.hirsel";
    let source = std::fs::read_to_string(law.path(layout)).unwrap();
    let body = "    option.unwrap(charge.seq(bytes[pages.PageTree], pages.KEYED_TREE_COUNT))\n";
    assert_eq!(source.matches(body).count(), 1);
    law.write(
        layout,
        source.replace(body, "    fail(\"supplied store mutant\")\n"),
    );
    law.app(
        "app",
        r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: [])), ("store", Toolchain(package: "store", major: 1, authority: []))], tests: Some(Tests(sources: [("laws.hirsel", "main")], root_limit: Some(67108864), grants: [], runs: [])),"#,
    );
    law.write(
        "app/laws.hirsel",
        "@test\nfn snapshot_backing() -> Result[(), ()] {\n    if store.snapshot_backing_bytes() > 0u64 { Ok(()) } else { Error(()) }\n}\n",
    );
    let libraries = libraries.to_str().unwrap();
    let (status, out, err) = law.run(&["test", "app", "--libraries", libraries]);
    assert_eq!(status, Some(1), "{out}\n{err}");
    assert!(
        format!("{out}{err}").contains("supplied store mutant"),
        "{out}\n{err}"
    );

    // A supplied package of another major cannot stand in for the binding.
    let manifest = "work/programs/store/hirsel.hcfg";
    let text = std::fs::read_to_string(law.path(manifest)).unwrap();
    law.write(
        manifest,
        text.replacen("version: \"1.0.0\"", "version: \"2.0.0\"", 1),
    );
    PackageLaw::refuse(
        law.run(&["test", "app", "--libraries", libraries]),
        &format!(
            "store@1: --libraries {libraries} cannot supply it: {libraries}/programs/store/hirsel.hcfg is store@2, but the toolchain binding requires major 1"
        ),
    );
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
fn http_stream_allowance_message() {
    run_std_contract(
        "http_connection_request:http_stream_allowance_message",
        "30",
    );
}

// Bug: http_assets.py predicts a different alias than the assets package serves,
// or writes alias-named copies that collide in from_dir, causing preloaded modules to 404.
#[test]
fn http_assets_module_graph_agrees_with_from_dir() {
    use std::collections::BTreeSet;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::process::{Command, Stdio};

    use hirsel_driver_fixtures::package_entry;

    const ASSETS_ROOT: &str =
        "sha256:0c75c4056e00fae99196ceb9098a7dd45762d88b0a8fce78369a74f45656963a";
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let law = PackageLaw::new();
    law.write(
        &package_entry("packages", ASSETS_ROOT),
        std::fs::read(law.libraries.join(package_entry("vendor", ASSETS_ROOT))).unwrap(),
    );

    let http_get = |port: u16,
                    path: &str,
                    accept_encoding: Option<&str>|
     -> (u16, Vec<(String, String)>, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
        if let Some(enc) = accept_encoding {
            req.push_str(&format!("Accept-Encoding: {enc}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP response head");
        let head = std::str::from_utf8(&raw[..split]).unwrap();
        let body = raw[split + 4..].to_vec();
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap();
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let headers = lines
            .filter_map(|line| {
                let (k, v) = line.split_once(':')?;
                Some((k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            })
            .collect();
        (status, headers, body)
    };
    let header = |headers: &[(String, String)], name: &str| -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };

    for (case_name, mount_arg, mount_segments) in [
        ("root", "/", &[][..]),
        ("mounted", "/vm/assets/r1", &["vm", "assets", "r1"][..]),
    ] {
        let prefix = if mount_arg == "/" { "" } else { mount_arg };
        let src = law.path(&format!("src_{case_name}"));
        let out = law.path(&format!("out_{case_name}"));
        std::fs::create_dir_all(src.join("lib")).unwrap();
        std::fs::write(
            src.join("index.html"),
            format!(
                "<!doctype html>\n<html>\n<head>\n  <meta charset=\"utf-8\">\n  \
                 <script type=\"importmap\">{{\"imports\": {{\"pkg\": \"{prefix}/lib/pkg.js\"}}}}</script>\n\
                 </head>\n<body>\n  <script type=\"module\" src=\"{prefix}/entry.js\"></script>\n</body>\n</html>\n"
            ),
        )
        .unwrap();
        std::fs::write(
            src.join("entry.js"),
            "import { left } from './left.js';\n\
             import { right } from './right.js';\n\
             export const lazy = () => import('./lazy.js');\n\
             export const dyn = (n) => import('./plugins/' + n + '.js');\n\
             export const run = () => left() + right();\n",
        )
        .unwrap();
        std::fs::write(
            src.join("left.js"),
            "import { leaf } from './leaf.js';\nimport { pkg } from 'pkg';\nexport const left = () => leaf + pkg;\n",
        )
        .unwrap();
        std::fs::write(
            src.join("right.js"),
            "export { leaf } from './leaf.js';\nimport { a } from './cycle_a.js';\nexport const right = () => a();\n",
        )
        .unwrap();
        std::fs::write(src.join("leaf.js"), "export const leaf = 'leaf-v1';\n").unwrap();
        std::fs::write(src.join("lib/pkg.js"), "export const pkg = 'pkg-v1';\n").unwrap();
        std::fs::write(
            src.join("cycle_a.js"),
            "import { b } from './cycle_b.js';\nexport const a = () => b;\n",
        )
        .unwrap();
        std::fs::write(
            src.join("cycle_b.js"),
            "import { a } from './cycle_a.js';\nexport const b = () => a;\n",
        )
        .unwrap();
        std::fs::write(src.join("lazy.js"), "export const lazy = 'lazy-v1';\n").unwrap();
        std::fs::write(src.join("icon.png"), b"\x89PNG\r\n\x1a\n\x00\x00\x00\x00").unwrap();

        let status = Command::new("python3")
            .current_dir(&root)
            .arg("core/tools/http_assets.py")
            .arg(&src)
            .arg(&out)
            .arg("--mount")
            .arg(mount_arg)
            .arg("--gzip")
            .status()
            .unwrap();
        assert!(status.success(), "{case_name}: http_assets.py failed");

        let html = std::fs::read_to_string(out.join("index.html")).unwrap();
        let mut emitted_urls = BTreeSet::new();

        // Extract every <link rel="modulepreload" href="..."> URL.
        let mut cursor = html.as_str();
        while let Some(pos) = cursor.find("<link rel=\"modulepreload\" href=\"") {
            let rest = &cursor[pos + "<link rel=\"modulepreload\" href=\"".len()..];
            let end = rest.find('"').unwrap();
            emitted_urls.insert(rest[..end].to_owned());
            cursor = &rest[end..];
        }
        assert_eq!(
            emitted_urls.len(),
            8,
            "{case_name}: expected 8 modulepreload links"
        );

        // Extract every import map target URL and verify agreement with preloads.
        let imap_start =
            html.find("<script type=\"importmap\">").unwrap() + "<script type=\"importmap\">".len();
        let imap_end = html[imap_start..].find("</script>").unwrap() + imap_start;
        let imap: serde_json::Value =
            serde_json::from_str(html[imap_start..imap_end].trim()).unwrap();
        for (_, value) in imap["imports"].as_object().unwrap() {
            emitted_urls.insert(value.as_str().unwrap().to_owned());
        }
        assert_eq!(
            emitted_urls.len(),
            8,
            "{case_name}: import map targets must match preloads"
        );

        let app_dir = format!("app_{case_name}");
        law.app(
            &app_dir,
            &format!(
                "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: [])), \
                 (\"assets\", Published(package: \"hirsel.ai/assets\", major: 1, root: \"{ASSETS_ROOT}\", locator: Store, authority: [Dir, Stderr]))], \
                 build: Some(Build(root_limit: Some(67108864))), \
                 program: Some(Program(module: Some(\"main\"), function: Some(\"main\"))),",
            ),
        );
        let mut mount_pushes = String::new();
        for seg in mount_segments {
            mount_pushes.push_str(&format!(
                "    list.push(mut mount, string.from(\"{seg}\"))\n"
            ));
        }
        law.write(
            &format!("{app_dir}/main.hirsel"),
            format!(
                "fn serve_asset(req: std.http.Request, scratch: Region, mut out: std.http.Responder,\n\
                 \x20   files: assets.Manifest) -> Result[std.http.Outcome, std.http.HandlerError] waits {{\n\
                 \x20   Ok(Reply(assets.respond(req, files)?))\n\
                 }}\n\n\
                 pub fn main(web: Dir, n: Net, c: Clock, tasks: Tasks, err: Stderr, out: Stdout) -> Result[(), Exit] waits {{\n\
                 \x20   let mut mount: List[String] = list.new()\n\
                 {mount_pushes}\
                 \x20   let files = result.unwrap(assets.from_dir(web, take mount))\n\
                 \x20   let mut b: std.router.Builder[assets.Manifest] = std.router.builder()\n\
                 \x20   result.unwrap(std.router.add(mut b, \"GET\", \"/{{path...}}\", std.router.raw(serve_asset)))\n\
                 \x20   let routes = result.unwrap(std.router.build(take b))\n\
                 \x20   let (listener, addr) = result.unwrap(host.listen(n, std.net.localhost(0), 16))\n\
                 \x20   let mut ready = string.new()\n\
                 \x20   string.push(mut ready, \"\\((int.widen(addr.port): u64))\")\n\
                 \x20   string.push(mut ready, \"\\n\")\n\
                 \x20   result.unwrap(stdout.write(out, ready))\n\
                 \x20   let mut listeners: List[Listener] = list.with_capacity(1)\n\
                 \x20   list.push(mut listeners, take listener)\n\
                 \x20   let cfg = std.http.defaults()\n\
                 \x20   let _ = std.http.serve(Listeners(take listeners, None), c, tasks, err, take cfg, take routes, take files)\n\
                 \x20   Ok(())\n\
                 }}\n"
            ),
        );
        let exe = law.path(&format!("server_{case_name}"));
        PackageLaw::pass(law.run(&[
            "build",
            &app_dir,
            "--output",
            exe.to_str().unwrap(),
            "--dir",
            out.to_str().unwrap(),
            "--grant",
            "Tasks",
            "--grant",
            "Clock",
            "--grant",
            "Stderr",
            "--grant",
            "Stdout",
            "--grant",
            "Net=Listen 127.0.0.1/32 0-65535",
        ]));

        let mut child = Command::new(&exe)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port: u16 = line.trim().parse().expect("server port line");

        // HTML keeps original name, served no-cache, with gzip sidecar available.
        let html_url = format!("{prefix}/index.html");
        let (st, hdrs, body) = http_get(port, &html_url, None);
        assert_eq!(st, 200, "{case_name}: {html_url}");
        assert_eq!(header(&hdrs, "cache-control").as_deref(), Some("no-cache"));
        assert_eq!(body, html.as_bytes());
        let (st, hdrs, gz_body) = http_get(port, &html_url, Some("gzip"));
        assert_eq!(st, 200, "{case_name}: gzip {html_url}");
        assert_eq!(header(&hdrs, "content-encoding").as_deref(), Some("gzip"));
        assert_eq!(gz_body, std::fs::read(out.join("index.html.gz")).unwrap());

        // Every URL in the emitted import map and modulepreload links is served 200 immutable.
        for url in &emitted_urls {
            let (st, hdrs, body) = http_get(port, url, None);
            assert_eq!(st, 200, "{case_name}: alias {url} must not 404");
            assert_eq!(
                header(&hdrs, "cache-control").as_deref(),
                Some("public, max-age=31536000, immutable"),
                "{case_name}: alias {url} must be immutable"
            );
            assert_eq!(
                header(&hdrs, "content-type").as_deref(),
                Some("text/javascript")
            );
            assert!(!body.is_empty(), "{case_name}: alias {url} empty body");
            let (st_gz, hdrs_gz, _) = http_get(port, url, Some("gzip"));
            assert_eq!(st_gz, 200, "{case_name}: gzip alias {url}");
            assert_eq!(
                header(&hdrs_gz, "content-encoding").as_deref(),
                Some("gzip")
            );
        }

        // Non-compressible asset has no gzip sidecar; unknown alias gives 404.
        let (st, hdrs, _) = http_get(port, &format!("{prefix}/icon.png"), Some("gzip"));
        assert_eq!(st, 200);
        assert_eq!(header(&hdrs, "content-encoding"), None);
        let (st, _, _) = http_get(port, &format!("{prefix}/leaf-00000000.js"), None);
        assert_eq!(st, 404);
        if !mount_segments.is_empty() {
            for (path, expected) in [
                ("/index.html", 404),
                ("/vm/assets/r10/index.html", 404),
                ("/vm/assets/r1/../index.html", 400),
                ("/vm/assets/r1/%2e%2E/index.html", 400),
                ("/vm/assets/r1/.%2e/index.html", 400),
                ("/vm/assets/r1/..%2findex.html", 404),
            ] {
                let (status, _, body) = http_get(port, path, None);
                assert_eq!(status, expected, "{path}");
                if expected == 404 {
                    assert!(body.is_empty(), "{path}: unexpected response body");
                }
            }
        }

        let _ = child.kill();
        let _ = child.wait();
    }
}

#[test]
fn http_file_changed_mid_send() {
    run_std_contract("http_writer:http_file_changed_mid_send", "30");
}

#[test]
fn http_disk_file_budget() {
    run_std_contract("http_connection_request:http_disk_file_budget", "30");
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

#[test]
fn registry_admin_completes_without_stdin_or_a_terminal() {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    let cases: &[(&[&str], i32)] = &[
        (&["scope", "--help"], 0),
        (&["whoami", "--help"], 0),
        (&["watch", "--help"], 0),
        (&["watch"], 2),
        (&["enroll", "--help"], 0),
        (&["grant", "--help"], 0),
        (&["revoke", "--help"], 0),
        (&["ci", "init", "--help"], 0),
        (&["recover", "--help"], 0),
        (&["retire", "--help"], 0),
        (&["retire", "bad"], 2),
        (&["reinstate", "--help"], 0),
        (&["reinstate", "bad"], 2),
        (&["advise", "--help"], 0),
        (&["advise", "bad"], 2),
        (&["takedown", "--help"], 0),
        (&["takedown", "bad"], 2),
        (&["scope", "../invalid"], 2),
    ];
    let mut failures = Vec::new();
    for (words, exit) in cases {
        let args = ["registry"]
            .into_iter()
            .chain(words.iter().copied())
            .chain(["--json"])
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut command = super::hirsel(&args, dir.path());
        command.stdin(Stdio::null());
        // Start a session without a controlling terminal and close descriptor 0 after stdio setup.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 || libc::close(0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let (status, stdout, stderr) = super::capture(command);
        let reply = serde_json::from_str::<serde_json::Value>(&stdout);
        let contract = reply.as_ref().is_ok_and(|reply| {
            reply["v"] == 2
                && reply["exit"] == *exit
                && reply["outcome"]["effect"] == "none"
                && if *exit == 0 {
                    reply["command"] == "help"
                        && reply["result"]["name"] == args[..args.len() - 2].join(" ")
                        && reply["exit_class"] == "ok"
                        && reply["outcome"]["kind"] == "Observed"
                        && reply.get("error") == Some(&serde_json::Value::Null)
                } else {
                    reply["command"] == format!("registry {}", words[0])
                        && reply["exit_class"] == "invalid"
                        && reply["outcome"]["kind"] == "Invalid"
                        && reply["error"]["code"] == "invalid_input"
                }
        });
        if status != Some(*exit) || !contract {
            failures.push(format!("{args:?} exited {status:?}: {stdout}{stderr}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
