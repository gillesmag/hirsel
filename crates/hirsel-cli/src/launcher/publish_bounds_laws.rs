//! Bounded Source publish and PACK-7 assembly laws (docs/spec/launch.md "Open classes",
//! "Bounds", PACK-7): CPU (`RLIMIT_CPU`), memory (`hirsel_guard` / `HIRSEL_MEMORY_LIMIT`),
//! wall-clock process-group kill (no surviving grandchild), and typed PACK-7 refusal naming
//! the offending import row.
use super::super::Launcher;
use super::super::admit::Tree;
use super::super::laws::{Rig, attempt, group};
use super::super::session::*;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn minimal_source_tree() -> Vec<u8> {
    Tree {
        package: ".".into(),
        files: vec![(
            "hirsel.hcfg".into(),
            b"pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n".to_vec(),
        )],
        ..Tree::default()
    }
    .encode()
}

fn run_source_admit(
    compiler: super::super::Compiler,
    tree: Vec<u8>,
    gated: bool,
    limits: PublishLimits,
    timeout: Duration,
) -> Vec<Event> {
    use super::super::stores::Stores;
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    fs::create_dir_all(&state).unwrap();
    let stores = Stores::open(
        hirsel_compiler_id::IDENTITY,
        &state,
        Duration::from_secs(86400),
    )
    .unwrap();
    let admission = super::super::Admission::open(
        hirsel_compiler_id::IDENTITY,
        &state,
        stores.records(),
        super::super::limits(),
        1 << 20,
        Default::default(),
    )
    .unwrap()
    .compile_with(compiler);
    let launcher = Launcher::new(&state, super::super::Lifecycle::Leader, || Ok(stores)).unwrap();
    let mut rig = Rig { dir, launcher };
    rig.launcher.admit_with(admission).unwrap();
    rig.bind();
    rig.ask(Request::Admit(
        group(),
        attempt(1),
        Input::Source(tree, gated),
        Approvals {
            publish: Some(limits),
            ..Approvals::default()
        },
        super::super::admit::fixture_deadline_ms(),
    ));
    let end = Instant::now() + timeout;
    let mut seen = Vec::new();
    while !seen
        .iter()
        .any(|e| matches!(e, Event::Admitted(..) | Event::AdmissionFailed(..)))
    {
        assert!(Instant::now() < end, "timed out with {seen:?}");
        rig.launcher.turn(Duration::from_millis(25)).unwrap();
        seen.extend(rig.launcher.take_events());
    }
    rig.ask(Request::Release(attempt(1)));
    seen
}

/// Bug law (O3, launch.md "Open classes", "Bounds"): a Source build child or law-gate child
/// that spins is stopped by `RLIMIT_CPU` and answers with the typed CPU limit naming the
/// child, never a bare signal or untyped failure.
#[test]
fn open_publish_cpu_limit_stops_spinning_child() {
    let limits = PublishLimits {
        cpu_seconds: 1,
        memory_bytes: 512 << 20,
        wall_ms: 15_000,
    };
    let spin_build: super::super::Compiler = Arc::new(|_args: &[String]| {
        let mut command = Command::new("sh");
        command.args(["-c", "while :; do :; done"]);
        Ok(command)
    });
    let answered = run_source_admit(
        spin_build,
        minimal_source_tree(),
        false,
        limits,
        Duration::from_secs(10),
    );
    assert!(
        matches!(
            answered.as_slice(),
            [Event::AdmissionFailed(
                a,
                Failure::Limited(PublishChild::Build, PublishLimit::Cpu(1), _)
            )] if *a == attempt(1)
        ),
        "spinning build child was not stopped with typed CPU limit: {answered:?}"
    );

    let spin_gate: super::super::Compiler = Arc::new(|args: &[String]| {
        let mut command = Command::new("sh");
        match args[0].as_str() {
            "build" => {
                command.args(["-c", &format!("printf '%s\\n' '{}'", "0".repeat(64))]);
            }
            "check" => {
                command.args(["-c", "true"]);
            }
            _ => {
                command.args(["-c", "while :; do :; done"]);
            }
        }
        Ok(command)
    });
    let answered = run_source_admit(
        spin_gate,
        minimal_source_tree(),
        true,
        limits,
        Duration::from_secs(10),
    );
    assert!(
        matches!(
            answered.as_slice(),
            [Event::AdmissionFailed(
                a,
                Failure::Limited(PublishChild::Gate, PublishLimit::Cpu(1), _)
            )] if *a == attempt(1)
        ),
        "spinning gate child was not stopped with typed CPU limit: {answered:?}"
    );
}

/// Bug law (O3, launch.md "Open classes", "Bounds"): a Source build child or law-gate child
/// that allocates past `PublishLimits.memory_bytes` is stopped by `hirsel_guard`
/// (`HIRSEL_MEMORY_LIMIT`) and answers with the typed memory limit naming the child and bound.
#[test]
fn open_publish_memory_guard_stops_unbounded_allocation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let core = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../core")
        .canonicalize()
        .unwrap();
    let exe = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let cap = match hirsel_core_driver::host::HOST_TARGET.os() {
        hirsel_core_layout::Os::Linux => 8 << 20,
        hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => 32 << 20,
    };
    let limits = PublishLimits {
        cpu_seconds: 60,
        memory_bytes: cap,
        wall_ms: 60_000,
    };
    let large = format!(
        "pub fn main() -> Result[(), Exit] {{ Ok(()) }}\nfn filler() {{ {} }}",
        "();".repeat(1_300_000)
    );
    let tree = Tree {
        package: ".".into(),
        files: vec![
            (
                "hirsel.hcfg".into(),
                b"pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n".to_vec(),
            ),
            (
                "hirsel.lock".into(),
                b"# hirsel.lock: written by hirsel; do not edit.\nversion = 2\n\n[[package]]\nid = \"local/app@1\"\nversion = \"1.0.0\"\nsource = \"member:.\"\nedges = []\n".to_vec(),
            ),
            ("main.hirsel".into(), large.into_bytes()),
        ],
        ..Tree::default()
    }
    .encode();

    let cache = root.join("cache");
    let run_dir = root.join("run");
    let build_compiler: super::super::Compiler = {
        let (exe, core, cache, run_dir) =
            (exe.clone(), core.clone(), cache.clone(), run_dir.clone());
        Arc::new(move |args: &[String]| {
            let mut args = args.to_vec();
            args.extend(["--libraries".into(), core.to_string_lossy().into_owned()]);
            let mut command = Command::new(&exe);
            command
                .args(args)
                .env("XDG_RUNTIME_DIR", &run_dir)
                .env("XDG_CACHE_HOME", &cache);
            Ok(command)
        })
    };
    let answered = run_source_admit(
        build_compiler,
        tree.clone(),
        false,
        limits,
        Duration::from_secs(60),
    );
    assert!(
        matches!(
            answered.as_slice(),
            [Event::AdmissionFailed(
                a,
                Failure::Limited(PublishChild::Build, PublishLimit::Memory(got), text)
            )] if *a == attempt(1) && *got == cap && text.contains("reached (HIRSEL_MEMORY_LIMIT)")
        ),
        "unbounded build allocation did not report typed memory limit {cap}: {answered:?}"
    );

    let gate_compiler: super::super::Compiler = Arc::new(move |args: &[String]| {
        if args[0] == "build" {
            let mut command = Command::new("sh");
            command.args(["-c", &format!("printf '%s\\n' '{}'", "0".repeat(64))]);
            return Ok(command);
        }
        let mut args = args.to_vec();
        args.extend(["--libraries".into(), core.to_string_lossy().into_owned()]);
        let mut command = Command::new(&exe);
        command
            .args(args)
            .env("XDG_RUNTIME_DIR", &run_dir)
            .env("XDG_CACHE_HOME", &cache);
        Ok(command)
    });
    let answered = run_source_admit(gate_compiler, tree, true, limits, Duration::from_secs(60));
    assert!(
        matches!(
            answered.as_slice(),
            [Event::AdmissionFailed(
                a,
                Failure::Limited(PublishChild::Gate, PublishLimit::Memory(got), text)
            )] if *a == attempt(1) && *got == cap && text.contains("reached (HIRSEL_MEMORY_LIMIT)")
        ),
        "unbounded gate allocation did not report typed memory limit {cap}: {answered:?}"
    );
}

/// Bug law (O3, launch.md "Open classes", "Bounds"): a Source build child or law-gate child
/// that sleeps past `PublishLimits.wall_ms` has its entire process group killed (no grandchild
/// survives, checked by PID) and answers with the typed wall-clock limit naming the child.
#[test]
fn open_publish_wall_limit_kills_whole_process_group() {
    let dir = tempfile::tempdir().unwrap();
    let wall_ms = 400;
    let limits = PublishLimits {
        cpu_seconds: 30,
        memory_bytes: 512 << 20,
        wall_ms,
    };
    let sleep_script = r#"
        marker=$1
        sleep 30 &
        printf '%s %s\n' "$$" "$!" > "$marker.tmp"
        mv "$marker.tmp" "$marker"
        wait
    "#;
    let check_killed = |marker: &Path| {
        let pids = fs::read_to_string(marker).expect("child wrote its and grandchild's PIDs");
        let (leader, grandchild) = pids.trim().split_once(' ').unwrap();
        let leader: libc::pid_t = leader.parse().unwrap();
        let grandchild: libc::pid_t = grandchild.parse().unwrap();
        assert!(
            crate::host::fixtures::zombie(leader).is_none(),
            "leader PID {leader} still exists after wall limit"
        );
        assert_ne!(
            crate::host::fixtures::zombie(grandchild),
            Some(false),
            "grandchild PID {grandchild} survived process-group kill"
        );
    };

    let build_marker = dir.path().join("build-pids");
    let marker = build_marker.clone();
    let sleep_build: super::super::Compiler = Arc::new(move |_args: &[String]| {
        let mut command = Command::new("sh");
        command
            .args(["-ec", sleep_script, "hirsel-wall-law"])
            .arg(&marker);
        Ok(command)
    });
    let answered = run_source_admit(
        sleep_build,
        minimal_source_tree(),
        false,
        limits,
        Duration::from_secs(10),
    );
    assert!(
        matches!(
            answered.as_slice(),
            [Event::AdmissionFailed(
                a,
                Failure::Limited(PublishChild::Build, PublishLimit::Wall(got), _)
            )] if *a == attempt(1) && *got == wall_ms
        ),
        "sleeping build child did not answer with typed wall limit: {answered:?}"
    );
    check_killed(&build_marker);

    let gate_marker = dir.path().join("gate-pids");
    let marker = gate_marker.clone();
    let sleep_gate: super::super::Compiler = Arc::new(move |args: &[String]| {
        let mut command = Command::new("sh");
        match args[0].as_str() {
            "build" => {
                command.args(["-c", &format!("printf '%s\\n' '{}'", "0".repeat(64))]);
            }
            "check" => {
                command.args(["-c", "true"]);
            }
            _ => {
                command
                    .args(["-ec", sleep_script, "hirsel-wall-law"])
                    .arg(&marker);
            }
        }
        Ok(command)
    });
    let answered = run_source_admit(
        sleep_gate,
        minimal_source_tree(),
        true,
        limits,
        Duration::from_secs(10),
    );
    assert!(
        matches!(
            answered.as_slice(),
            [Event::AdmissionFailed(
                a,
                Failure::Limited(PublishChild::Gate, PublishLimit::Wall(got), _)
            )] if *a == attempt(1) && *got == wall_ms
        ),
        "sleeping gate child did not answer with typed wall limit: {answered:?}"
    );
    check_killed(&gate_marker);
}

/// Bug law (O3, launch.md "Open classes", "Bounds"): when `hirsel test --json` catches a
/// `@test` child stopped by `hirsel_guard` (`EXIT_STATUS`) or `RLIMIT_CPU` (`SIGXCPU`),
/// `gate::gate` surfaces typed `Failure::Limited(PublishChild::Gate, ...)` instead of
/// `Verdict::Red`.
#[test]
fn open_publish_gate_reports_test_child_limits_as_typed() {
    use super::super::admit::gate::gate;
    use std::sync::atomic::AtomicBool;

    let limits = PublishLimits {
        cpu_seconds: 3,
        memory_bytes: 16 << 20,
        wall_ms: 30_000,
    };
    let run = |report: String| {
        let compiler: super::super::Compiler = Arc::new(move |args: &[String]| {
            let mut command = Command::new("sh");
            match args[0].as_str() {
                "test" => command.args(["-c", &format!("printf '%s' '{report}'")]),
                _ => command.args(["-c", "true"]),
            };
            Ok(command)
        });
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("scratch/tree");
        fs::create_dir_all(&source).unwrap();
        let tree = Tree {
            package: ".".into(),
            ..Tree::default()
        };
        let cancel = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(30);
        gate(
            &compiler,
            dir.path(),
            &tree,
            &source,
            limits,
            &cancel,
            deadline,
            64 << 10,
        )
        .unwrap()
    };

    let mem_report = format!(
        r#"{{"passed":false,"tests":[{{"definition":"local/app@1/tests/oom","passed":false,"status":{},"timed_out":false}}]}}"#,
        hirsel_guard::EXIT_STATUS
    );
    assert!(
        matches!(
            run(mem_report),
            Err(Failure::Limited(
                PublishChild::Gate,
                PublishLimit::Memory(got),
                text
            )) if got == limits.memory_bytes && text.contains("local/app@1/tests/oom")
        ),
        "test child memory guard exit was not typed as PublishLimit::Memory"
    );

    let cpu_report = format!(
        r#"{{"passed":false,"tests":[{{"definition":"local/app@1/tests/spin","passed":false,"status":null,"timed_out":false,"failure":{{"kind":"signal","detail":"signal {}"}}}}]}}"#,
        libc::SIGXCPU
    );
    assert!(
        matches!(
            run(cpu_report),
            Err(Failure::Limited(
                PublishChild::Gate,
                PublishLimit::Cpu(got),
                text
            )) if got == limits.cpu_seconds && text.contains("local/app@1/tests/spin")
        ),
        "test child SIGXCPU was not typed as PublishLimit::Cpu"
    );
}

/// Bug law (O3, launch.md "Open classes", PACK-7): assembling a packed Place whose import
/// table reaches a runtime row outside the serving pool's PACK-7 mask is refused with a
/// typed `Failure::Pack7` naming that import row, and persists no assembly record.
#[test]
fn open_publish_assembly_refuses_pack7_violation() {
    use hirsel_pkg::package_content::{Id, toolchain_supply};
    use std::io::Read;
    use std::os::unix::net::UnixStream;

    struct LauncherProcess(std::process::Child);

    impl Drop for LauncherProcess {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let seed = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .canonicalize()
        .unwrap();
    let prefix = root.join("install");
    let copy = match hirsel_core_driver::host::HOST_TARGET.os() {
        hirsel_core_layout::Os::Linux => {
            "cp -R --reflink=auto \"$1\"/. \"$2\" && chmod -R u+w \"$2\""
        }
        hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => "cp -cR \"$1\"/. \"$2\"",
    };
    let copied = Command::new("/bin/sh")
        .args(["-c", &format!("mkdir -p \"$2\" && {copy}"), "install"])
        .arg(&seed)
        .arg(&prefix)
        .output()
        .unwrap();
    assert!(copied.status.success(), "{copied:?}");
    let exe = prefix.join("hirsel");
    let cache = root.join("cache");
    let run_dir = root.join("run");
    let command = || {
        let mut command = Command::new(&exe);
        command
            .env("XDG_RUNTIME_DIR", &run_dir)
            .env("XDG_CACHE_HOME", &cache);
        command
    };
    let app = root.join("app");
    fs::create_dir_all(&app).unwrap();
    fs::write(
        app.join("hirsel.hcfg"),
        concat!(
            "pkg_v1.Package(\n",
            "    name: \"local/pack7_bad\",\n",
            "    version: \"1.0.0\",\n",
            "    min_hirsel: \"0.4.4\",\n",
            "    charge: ChargeV1,\n",
            "    sources: [(\"main.hirsel\", \"main\")],\n",
            "    dependencies: [\n",
            "        (\"runner\", Toolchain(package: \"runner\", major: 1, authority: [])),\n",
            "        (\"std\", Toolchain(package: \"std\", major: 1, authority: [])),\n",
            "        (\"store\", Toolchain(package: \"store\", major: 1, authority: [])),\n",
            "    ],\n",
            ")\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("main.hirsel"),
        concat!(
            "type Handles: shareable + send {\n",
            "    table: store.Table[u64, u64],\n",
            "}\n",
            "fn compute(take x: u64) -> Result[u64, Capacity] {\n",
            "    let rights = runner.secret_rights()\n",
            "    Ok(x + list.len(rights))\n",
            "}\n",
            "fn place(mut r: runner.Registry[(), Handles]) -> Result[(), runner.RegisterError] {\n",
            "    runner.compute(mut r, code.describe(compute), 65536u64, 1000u64)\n",
            "}\n",
            "fn schema(mut d: store.Declare) -> Result[Handles, store.Error] {\n",
            "    let codec: std.codec.Codec[u64] = std.codec.of()\n",
            "    let declaration = store.declare_table(mut d, \"items\", std.codec.key_u64(), codec)?\n",
            "    Ok(Handles(table: store.finish(mut d, take declaration)?))\n",
            "}\n",
            "fn serve(_a: Args, _c: Clock, _r: Random) -> Result[(), Exit] {\n",
            "    Ok(())\n",
            "}\n",
            "pub fn main(a: Args, c: Clock, r: Random) -> Result[(), Exit] {\n",
            "    let Some(factory) = runner.launch_factory(c, code.describe(place), code.describe(schema), code.describe(serve))? else { return Ok(()) }\n",
            "    let start = code.callable(factory)\n",
            "    start(a, c, r)\n",
            "}\n",
        ),
    )
    .unwrap();
    let state = super::super::private_dir(root.join("state")).unwrap();
    // The operator approves the fixture's toolchain closure before the tree is submitted.
    // Resolve the lock offline against the same package store the launcher will use.
    let (_, supplied) = toolchain_supply(
        ["runner", "store"]
            .into_iter()
            .map(|name| Id {
                name: name.into(),
                major: 1,
            })
            .collect(),
    )
    .unwrap();
    let packages = supplied.into_keys().map(|root| root.0).collect();
    let output = command()
        .args(["lock", ".", "--offline", "--package-store"])
        .arg(state.join("packages"))
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let tree = Tree {
        package: ".".into(),
        grants: vec!["Clock".into(), "Random".into()],
        files: ["hirsel.hcfg", "hirsel.lock", "main.hirsel"]
            .into_iter()
            .map(|name| (name.to_owned(), fs::read(app.join(name)).unwrap()))
            .collect(),
        ..Tree::default()
    }
    .encode();

    let control = state.join("control.sock");
    let mut launcher = LauncherProcess(
        command()
            .args(["dev", "launcher", "--state"])
            .arg(&state)
            .arg("--control")
            .arg(&control)
            .spawn()
            .unwrap(),
    );
    let end = Instant::now() + Duration::from_secs(240);
    let mut session = loop {
        match UnixStream::connect(&control) {
            Ok(stream) => break stream,
            Err(error) => {
                assert!(
                    launcher.0.try_wait().unwrap().is_none(),
                    "launcher exited: {error}"
                );
                assert!(Instant::now() < end, "launcher control socket: {error}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    session
        .set_read_timeout(Some(Duration::from_secs(240)))
        .unwrap();
    let mut ask = |request| {
        write_frame(&mut session, &request).unwrap();
        let mut len = [0; 4];
        session.read_exact(&mut len).unwrap();
        let len = u32::from_le_bytes(len) as usize;
        assert!(len <= MAX_FRAME, "launcher frame exceeded its limit");
        let mut frame = vec![0; len];
        session.read_exact(&mut frame).unwrap();
        Event::decode(&frame).unwrap()
    };
    let Event::Bound(owner, address) = ask(Request::Bind(group(), "127.0.0.1:0".into())) else {
        panic!("group listener was not bound");
    };
    assert_eq!(owner, group());
    let bound: std::net::SocketAddr = address.parse().unwrap();
    assert!(bound.ip().is_loopback() && bound.port() != 0);
    let admitted = ask(Request::Admit(
        group(),
        attempt(1),
        Input::Source(tree, false),
        Approvals {
            packages,
            ..Approvals::default()
        },
        super::super::admit::fixture_deadline_ms(),
    ));
    assert!(
        matches!(&admitted, Event::Admitted(a, ..) if *a == attempt(1)),
        "PACK-7 fixture did not admit: {admitted:?}"
    );
    let assembled = ask(Request::Assemble(attempt(1)));
    let expected_symbol = "hirsel_core_ingress_right";
    let expected_row = hirsel_mod::row(expected_symbol).unwrap();
    assert!(
        matches!(
            &assembled,
            Event::AdmissionFailed(
                a,
                Failure::Pack7 { row, symbol, class }
            ) if *a == attempt(1)
                && *row == expected_row
                && symbol == expected_symbol
                && class == "launch"
        ),
        "assembly violating PACK-7 did not refuse with row {expected_row} ({expected_symbol}): {assembled:?}"
    );
    for dir in ["images", "assemblies"] {
        assert!(
            fs::read_dir(state.join("objects").join(dir))
                .unwrap()
                .next()
                .is_none(),
            "refused PACK-7 assembly persisted an object in {dir}"
        );
    }
}
