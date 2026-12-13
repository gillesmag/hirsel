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
                b"// hirsel.lock: written by hirsel; do not edit.\npkg_v1.Lock(\n    packages: [\n        (\"local/app@1\", LockRow(\n            kind: Member(\n                version: \"1.0.0\",\n                dir: \".\",\n            ),\n            edges: [],\n        )),\n    ],\n)\n".to_vec(),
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
            &dir.path().join("packages"),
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
        r#"{{"result":{{"passed":false,"tests":[{{"definition":"local/app@1/tests/oom","passed":false,"status":{},"timed_out":false}}]}}}}"#,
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
        r#"{{"result":{{"passed":false,"tests":[{{"definition":"local/app@1/tests/spin","passed":false,"status":null,"timed_out":false,"failure":{{"kind":"signal","detail":"signal {}"}}}}]}}}}"#,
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

struct LauncherProcess(std::process::Child);

impl Drop for LauncherProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn ask(session: &mut std::os::unix::net::UnixStream, request: Request) -> Event {
    use std::io::Read;
    write_frame(&mut *session, &request).unwrap();
    let mut len = [0; 4];
    session.read_exact(&mut len).unwrap();
    let len = u32::from_le_bytes(len) as usize;
    assert!(len <= MAX_FRAME, "launcher frame exceeded its limit");
    let mut frame = vec![0; len];
    session.read_exact(&mut frame).unwrap();
    Event::decode(&frame).unwrap()
}

fn bound_launcher(
    mut command: Command,
    state: &Path,
) -> (LauncherProcess, std::os::unix::net::UnixStream) {
    use std::os::unix::net::UnixStream;
    let control = state.join("control.sock");
    let mut launcher = LauncherProcess(
        command
            .args(["dev", "launcher", "--state"])
            .arg(state)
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
    let Event::Bound(owner, address) =
        ask(&mut session, Request::Bind(group(), "127.0.0.1:0".into()))
    else {
        panic!("group listener was not bound");
    };
    assert_eq!(owner, group());
    let bound: std::net::SocketAddr = address.parse().unwrap();
    assert!(bound.ip().is_loopback() && bound.port() != 0);
    (launcher, session)
}

/// Bug law (O3, launch.md "Open classes", PACK-7): assembling a packed Place whose import
/// table reaches a runtime row outside the serving pool's PACK-7 mask is refused with a
/// typed `Failure::Pack7` naming that import row, and persists no assembly record.
#[test]
fn open_publish_assembly_refuses_pack7_violation() {
    use hirsel_pkg::package_content::{Id, toolchain_supply};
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
            "    min_hirsel: \"0.6.0\",\n",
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
            "    let declaration = store.declare_table_with(mut d, \"items\", std.codec.key_u64(), codec)?\n",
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

    let (_launcher, mut session) = bound_launcher(command(), &state);
    let admitted = ask(
        &mut session,
        Request::Admit(
            group(),
            attempt(1),
            Input::Source(tree, false),
            Approvals {
                packages,
                ..Approvals::default()
            },
            super::super::admit::fixture_deadline_ms(),
        ),
    );
    assert!(
        matches!(&admitted, Event::Admitted(a, ..) if *a == attempt(1)),
        "PACK-7 fixture did not admit: {admitted:?}"
    );
    let assembled = ask(&mut session, Request::Assemble(attempt(1), None));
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

/// Bug law (PACK-7, launch.md "Fixed classes"): the deploy CLI audits a `Pinned` class
/// template with the host's own PACK-7 rule before anything is submitted. A template whose
/// packed import table reaches a runtime row outside the serving pool's mask is refused
/// with the host's diagnostic naming the row; the same template without that reach plans.
#[test]
fn offline_plan_refuses_pinned_template_violating_pack7() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let executable = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .join("hirsel")
        .canonicalize()
        .unwrap();
    let command = |cwd: &Path| {
        let mut command = Command::new(&executable);
        command
            .current_dir(cwd)
            .env("XDG_RUNTIME_DIR", work.join("run"))
            .env("XDG_CACHE_HOME", work.join("cache"));
        command
    };
    let code = work.join("code");
    let template = |name: &str, compute: &str| {
        let app = work.join(name);
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("hirsel.hcfg"), format!(concat!(
            "pkg_v1.Package(\n",
            "    name: \"local/{}\",\n",
            "    version: \"1.0.0\",\n",
            "    min_hirsel: \"0.6.0\",\n",
            "    charge: ChargeV1,\n",
            "    sources: [(\"main.hirsel\", \"main\")],\n",
            "    dependencies: [\n",
            "        (\"runner\", Toolchain(package: \"runner\", major: 1, authority: [])),\n",
            "        (\"std\", Toolchain(package: \"std\", major: 1, authority: [])),\n",
            "        (\"store\", Toolchain(package: \"store\", major: 1, authority: [])),\n",
            "    ],\n",
            "    program: Some(Program(grants: Some([Clock, Random]))),\n",
            ")\n",
        ), name)).unwrap();
        fs::write(app.join("main.hirsel"), format!(concat!(
            "type Handles: shareable + send {{\n",
            "    table: store.Table[u64, u64],\n",
            "}}\n",
            "fn compute(take x: u64) -> Result[u64, Capacity] {{\n",
            "{}",
            "}}\n",
            "fn place(mut r: runner.Registry[(), Handles]) -> Result[(), runner.RegisterError] {{\n",
            "    runner.compute(mut r, code.describe(compute), 65536u64, 1000u64)\n",
            "}}\n",
            "fn schema(mut d: store.Declare) -> Result[Handles, store.Error] {{\n",
            "    let codec: std.codec.Codec[u64] = std.codec.of()\n",
            "    let declaration = store.declare_table_with(mut d, \"items\", std.codec.key_u64(), codec)?\n",
            "    Ok(Handles(table: store.finish(mut d, take declaration)?))\n",
            "}}\n",
            "fn serve(_a: Args, _c: Clock, _r: Random) -> Result[(), Exit] {{\n",
            "    Ok(())\n",
            "}}\n",
            "pub fn main(a: Args, c: Clock, r: Random) -> Result[(), Exit] {{\n",
            "    let Some(factory) = runner.launch_factory(c, code.describe(place), code.describe(schema), code.describe(serve))? else {{ return Ok(()) }}\n",
            "    let start = code.callable(factory)\n",
            "    start(a, c, r)\n",
            "}}\n",
        ), compute)).unwrap();
        let built = command(&app)
            .args(["build", "--emit", "recipe", "--code-store"])
            .arg(&code)
            .output()
            .unwrap();
        assert!(built.status.success(), "{built:?}");
        String::from_utf8(built.stdout).unwrap().trim().to_owned()
    };
    let bad = template(
        "pack7_bad",
        "    let rights = runner.secret_rights()\n    Ok(x + list.len(rights))\n",
    );
    let clean = template("pack7_clean", "    Ok(x + 1u64)\n");
    let plan = |recipe: &str| {
        let manifest = work.join("stack.hcfg");
        fs::write(&manifest, format!(r#"pkg_v1.Stack(members: [
    ("hub", StackMember(role: Root, recipe: Some("{clean}"), trusted: Some(true), package: Package(
        name: "local/hub", version: "1.0.0", min_hirsel: "0.6.0", charge: ChargeV1,
        sources: [], dependencies: [], program: Some(Program(grants: Some([Clock, Random]))),
        deploy: Some(Deploy(places: [Class(param: "apps", code: Pinned("tmpl"), children: 4, retire: Keep)])),
    ))),
    ("tmpl", StackMember(role: Template, recipe: Some("{recipe}"), package: Package(
        name: "local/tmpl", version: "1.0.0", min_hirsel: "0.6.0", charge: ChargeV1,
        sources: [], dependencies: [], program: Some(Program(grants: Some([Clock, Random]))),
        deploy: Some(Deploy(places: [])),
    ))),
])"#)).unwrap();
        command(work)
            .args([
                "deploy",
                "--plan",
                "--offline",
                "--json",
                "stack.hcfg",
                "--code-store",
            ])
            .arg(&code)
            .output()
            .unwrap()
    };
    let symbol = "hirsel_core_ingress_right";
    let row = hirsel_mod::row(symbol).unwrap();
    let refused = plan(&bad);
    let text = String::from_utf8_lossy(&refused.stdout);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        text.contains(&format!(
            "Places `apps`: PACK-7: serving pool refuses import row {row} ({symbol}, class launch)"
        )),
        "{refused:?}"
    );
    let planned = plan(&clean);
    assert!(planned.status.success(), "{planned:?}");
}

/// A packed fleet-journal Place builds ONLY its packed module (zero standalone ELF).
/// Cold assembly starts from the published recipe, with the production 2 GiB guard.
#[test]
fn cold_fleet_place_assembles_under_two_gib() {
    use hirsel_core_driver::native::recipe_build::parse_root;
    use hirsel_core_ids::ContentHash;

    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let state = super::super::private_dir(work.join("host")).unwrap();
    let app = work.join("app");
    fs::create_dir(&app).unwrap();
    fs::write(
        app.join("hirsel.hcfg"),
        include_bytes!("../testdata/fleet_journal/hirsel.hcfg"),
    )
    .unwrap();
    fs::write(
        app.join("main.hirsel"),
        include_bytes!("../testdata/fleet_journal/main.hirsel"),
    )
    .unwrap();
    let executable = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .join("hirsel")
        .canonicalize()
        .unwrap();
    let command = || {
        let mut command = Command::new(&executable);
        command
            .current_dir(work)
            .env("XDG_RUNTIME_DIR", work.join("run"))
            .env("XDG_CACHE_HOME", work.join("cache"))
            .env("HIRSEL_JOBS", "1")
            .env("HIRSEL_MEMORY_LIMIT", "2G");
        command
    };
    let mut build = command();
    build
        .args([
            "build",
            "app",
            "--entry",
            "hirsel.ai/fleet_journal_law@1/main/main",
            "--emit",
            "recipe",
            "--backend",
            "cranelift",
            "--code-store",
        ])
        .arg(state.join("code"))
        .args([
            "--dir",
            "live",
            "--set",
            "build.root_limit=2147483648",
            "--set",
            "place.n_place=1048576",
        ]);
    for grant in [
        "Net=Listen 127.0.0.0/8 0-65535",
        "Clock",
        "Random",
        "Telemetry",
        "Tasks",
        "Process",
        "Stderr",
    ] {
        build.args(["--grant", grant]);
    }
    let built = build.output().unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let root = parse_root(std::str::from_utf8(&built.stdout).unwrap().trim()).unwrap();
    let (_launcher, mut session) = bound_launcher(command(), &state);
    // Cold single-threaded (`HIRSEL_JOBS=1`) assembly builds both the packed module and standalone
    // image under the 2 GiB guard; give checked-profile RE runs headroom above the 240s default.
    session
        .set_read_timeout(Some(Duration::from_secs(480)))
        .unwrap();
    let id = attempt(1);
    let admitted = ask(
        &mut session,
        Request::Admit(
            group(),
            id,
            Input::Publication(root.0.to_vec()),
            Approvals::default(),
            super::super::admit::fixture_deadline_ms(),
        ),
    );
    assert!(
        matches!(&admitted, Event::Admitted(a, got, ..) if *a == id && got == &root.0),
        "{admitted:?}"
    );
    let assembled = ask(&mut session, Request::Assemble(id, None));
    let Event::Assembled(a, key, digest, ..) = assembled else {
        panic!("{assembled:?}");
    };
    assert_eq!(a, id);
    let key = ContentHash(key.try_into().unwrap());
    let objects = super::super::objects::Records::read_only(&state.join("objects")).unwrap();
    let record = objects.assembly(key).unwrap();
    assert_eq!(record.recipe, root);
    assert_eq!(record.digest.0.as_slice(), digest);
    assert!(record.packed, "fleet Place must assemble as Packed only");
    assert!(
        objects.open_image(record.digest).is_err(),
        "packed fleet Place must not emit a standalone ELF"
    );
    let bytes = fs::read(objects.open_module(key, record.digest).unwrap()).unwrap();
    assert_eq!(
        hirsel_mod::Module::parse(&bytes).unwrap().header.coreir,
        root
    );
}
