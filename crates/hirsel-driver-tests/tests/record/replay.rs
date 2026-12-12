use crate::runtime::{env_observe_runtime, env_record_runtime};
use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, CheckRequest, Driver, Link, Meter, ReplayPlan, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::recording::{frame_position, unit_streams};
use hirsel_driver_fixtures::{appending_driver, observed_tape_run, tape_run, test_cc};
use hirsel_pkg::grant::kind as grant_kind;
use std::path::{Path, PathBuf};
use std::process::Command;

fn tape_run_build(
    backend: Backend,
    dir: &Path,
    store: &str,
    edit: (&str, &str),
    replay: Option<ReplayPlan>,
) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fixture = include_str!("../../../../core/front/fixtures/recording/run.hirsel");
    let source = fixture.replace(edit.0, edit.1);
    // An edit that no longer matches the fixture would rebuild the recorded program.
    assert!(
        edit.0.is_empty() || source != fixture,
        "edit {:?} missed the fixture",
        edit.0
    );
    let mut request = source_request(&source, dir);
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let mut options = native_options(backend, dir);
    options.runtime = if replay.is_some() {
        env_observe_runtime()
    } else {
        env_record_runtime()
    };
    options.cas = dir.join(store);
    options.output = dir.join(format!("{store}-program"));
    options.grant_mask = if replay.is_some() {
        0
    } else {
        (1 << 2) | (1 << 4)
    };
    options.recording = true;
    options.replay = replay;
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    product.build(&entry, &options).unwrap().executable
}

/// External recording and replay end to end: recording runs with HIRSEL_RECORD
/// set, replays with no grants on either engine, refuses a changed revision
/// with exit 2 unless `--diagnose` is set, and checks both a changed write argument
/// and a changed final outcome under diagnose.
fn tape_run_replays(backend: Backend, other: Backend) {
    let dir = tempfile::tempdir().unwrap();
    let tape = dir.path().join("run.tape");
    let program = tape_run_build(backend, dir.path(), "a", ("", ""), None);
    let (code, recorded, err) = tape_run(&program, &["one"], Some(&tape));
    assert_eq!(code, Some(0), "record: {err}");
    let reading = recorded
        .strip_prefix("taped")
        .and_then(|s| s.strip_suffix("|one"))
        .unwrap_or_else(|| panic!("record printed {recorded:?}"));
    assert!(reading.parse::<u64>().is_ok(), "{recorded:?}");
    let tape_bytes = std::fs::read(&tape).unwrap();
    let replay_plan = ReplayPlan {
        path: tape.to_str().unwrap().into(),
        diagnose: false,
    };
    let replay_bin = tape_run_build(
        backend,
        dir.path(),
        "r",
        ("", ""),
        Some(replay_plan.clone()),
    );
    let (code, replayed, err) = observed_tape_run(&replay_bin, &["two"]);
    assert_eq!(code, Some(0), "replay: {err}");
    assert!(replayed.is_empty(), "replay must not write to live Stdout");
    assert_eq!(std::fs::read(&tape).unwrap(), tape_bytes);

    let switched = tape_run_build(other, dir.path(), "e", ("", ""), Some(replay_plan.clone()));
    let (code, again, err) = tape_run(&switched, &["three"], None);
    assert_eq!(
        (code, again),
        (Some(0), String::new()),
        "the other engine: {err}"
    );
    assert!(
        err.lines().any(|line| line == "replay: build differs"),
        "{err}"
    );

    let changed = tape_run_build(
        backend,
        dir.path(),
        "c",
        ("\"|\"", "\"/\""),
        Some(replay_plan),
    );
    let (code, printed, err) = tape_run(&changed, &["one"], None);
    assert_eq!((code, printed), (Some(2), String::new()), "refused: {err}");
    assert!(err.contains("replay: refused: revision"), "{err}");

    let diagnosed = tape_run_build(
        backend,
        dir.path(),
        "d",
        ("\"|\"", "\"/\""),
        Some(ReplayPlan {
            path: tape.to_str().unwrap().into(),
            diagnose: true,
        }),
    );
    let (code, printed, err) = tape_run(&diagnosed, &["one"], None);
    assert_eq!((code, printed), (Some(1), String::new()), "diagnose: {err}");
    assert!(
        err.contains("replay: revision differs") && err.contains("replay: Diverged(Arg) at "),
        "{err}"
    );

    let diagnose = Some(ReplayPlan {
        path: tape.to_str().unwrap().into(),
        diagnose: true,
    });
    let same = tape_run_build(backend, dir.path(), "same", ("", ""), diagnose.clone());
    let (code, out, err) = tape_run(&same, &[], None);
    assert_eq!((code, out), (Some(0), String::new()), "{err}");
    assert!(!err.contains("revision differs"), "{err}");

    let changed_outcome = tape_run_build(
        backend,
        dir.path(),
        "outcome",
        (
            "} else {\n            Ok(())\n        }",
            "} else {\n            Error(Exit(status: 6))\n        }",
        ),
        diagnose,
    );
    let (code, out, err) = tape_run(&changed_outcome, &[], None);
    assert_eq!((code, out), (Some(1), String::new()), "{err}");
    assert!(
        err.contains("revision differs") && err.contains("Outcome"),
        "{err}"
    );
    assert_eq!(std::fs::read(&tape).unwrap(), tape_bytes);
}

#[test]
#[ignore = "explicit native integration target"]
fn tape_run_replays_cranelift() {
    tape_run_replays(Backend::Cranelift, Backend::Llvm);
}

#[test]
#[ignore = "explicit native integration target"]
fn tape_run_replays_llvm() {
    tape_run_replays(Backend::Llvm, Backend::Cranelift);
}

/// CAP-8. Replay verifies the same stdout writes with no inherited input sources.
#[test]
fn run_tape_replays_stdin_and_env_without_host_sources() {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let tape = dir.path().join("stdio.tape");
    let input = dir.path().join("input");
    std::fs::write(&input, b"nine bytes").unwrap();
    let source = r#"
pub fn main(i: Stdin, e: Env, out: Stdout) -> Result[(), Exit] waits {
    let mut prefix: Bytes = list.with_capacity(3)
    if result.unwrap(stdin.read(i, mut prefix, Never)) != 3 {
        return Error(Exit(status: 3))
    }
    let value = match env.get(e, "APPENV_FIXTURE_VALUE") {
        Ok(Some(s)) => s,
        _ => return Error(Exit(status: 4)),
    }
    result.unwrap(stdout.write(out, value))
    result.unwrap(stdout.write_bytes(out, prefix))
    let mut rest: Bytes = list.new()
    result.unwrap(std.io.read_all(i, mut rest))
    result.unwrap(stdout.write_bytes(out, rest))
    Ok(())
}
"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages.truncate(1);
    request.inputs.packages[0].dependencies.push(package("std"));
    let libraries = CheckRequest::libraries(&root.join("core"), &request.store).unwrap();
    request.inputs.packages.extend(libraries.inputs.packages);
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.runtime = env_record_runtime();
    options.recording = true;
    options.grant_mask = (1 << grant_kind("Stdin").unwrap())
        | (1 << grant_kind("Env").unwrap())
        | (1 << grant_kind("Stdout").unwrap());
    options.env_patterns = hirsel_core_net::EnvPatterns::parse("APPENV_FIXTURE_VALUE");
    let recorded = product.build(&entry, &options).unwrap();
    let output = Command::new(&recorded.executable)
        .env_clear()
        .env("APPENV_FIXTURE_VALUE", "snapshot:")
        .env("HIRSEL_RECORD", &tape)
        .stdin(Stdio::from(std::fs::File::open(input).unwrap()))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    assert_eq!(output.stdout, b"snapshot:nine bytes");

    options.grant_mask = 0;
    options.env_patterns = None;
    options.replay = Some(ReplayPlan {
        path: tape.to_str().unwrap().into(),
        diagnose: false,
    });
    let replay = product.build(&entry, &options).unwrap();
    let mut command = Command::new(&replay.executable);
    command.env_clear();
    // SAFETY: this changes only fd 0 in the newly forked child.
    unsafe {
        command.pre_exec(|| {
            libc::close(libc::STDIN_FILENO);
            Ok(())
        });
    }
    let output = command.output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "replay must verify the recorded stdout arguments with stdin closed and an empty environment: {:?}",
        output.stderr
    );
    assert!(
        output.stdout.is_empty(),
        "replay cannot write to the host stdout"
    );
}

/// A fixed clock and chooser drive two child waits. The engines must agree on
/// task frames and channel results, and must replay each other's recording.
#[test]
#[ignore = "explicit native integration target"]
fn recording_schedule_replays_across_engines() {
    use hirsel_tape_format::{Blocks, Chooser, Decoder, END, Frame};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/fixtures/recording/schedule.hirsel");
    let c = dir.path().join("provider.c");
    let object = dir.path().join("provider.o");
    std::fs::write(&c, include_str!("recording_schedule_provider.c")).unwrap();

    let mut options = native_options(Backend::Cranelift, dir.path());
    let compilation = Command::new(test_cc())
        .arg("-c")
        .arg(c)
        .arg("-I")
        .arg(root.join("crates/hirsel-core-rt/include"))
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(
        compilation.status.success(),
        "{}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    options.link = Link::Driver(appending_driver(
        dir.path(),
        "clang-record-schedule",
        &format!("'{}'", object.display()),
    ));
    options.runtime = root.join(
        std::env::var_os("HIRSEL_CORE_RT_SCRIPTED_RECORD_ARCHIVE")
            .expect("scripted recording runtime archive"),
    );
    options.recording = true;
    options.grant_mask = (1 << grant_kind("Clock").unwrap())
        | (1 << grant_kind("Tasks").unwrap())
        | (1 << grant_kind("Stdout").unwrap());

    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let frames = |mut bytes: &[u8]| {
        let (mut blocks, header) =
            Blocks::open(|buffer| std::io::Read::read(&mut bytes, buffer)).unwrap();
        assert_eq!(
            header.chooser,
            Chooser::Commit,
            "scripted chooser was installed"
        );
        let mut decoder = Decoder::default();
        let mut frames = Vec::new();
        while let Some((flags, payload)) = blocks
            .next(|buffer| std::io::Read::read(&mut bytes, buffer))
            .unwrap()
        {
            frames.extend(decoder.block(payload, flags & END != 0).unwrap());
        }
        assert!(
            frames
                .iter()
                .any(|frame| matches!(frame, Frame::Choose { .. })),
            "recorded a task choice"
        );
        let sleepers = frames
            .iter()
            .filter_map(|frame| match frame {
                Frame::Issue {
                    task,
                    op: hirsel_tape_format::op::SLEEP_UNTIL,
                    ..
                } => Some(*task),
                _ => None,
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(sleepers.len(), 2, "each child issues sleep");
        for task_id in sleepers {
            assert!(
                frames
                    .iter()
                    .any(|frame| matches!(frame, Frame::Wait { task, .. } if *task == task_id)),
                "WAIT for child {task_id}"
            );
            assert!(
                frames
                    .iter()
                    .any(|frame| matches!(frame, Frame::Wake { task, .. } if *task == task_id)),
                "WAKE for child {task_id}"
            );
        }
        frames
    };
    let mut recorded = Vec::new();
    for (backend, replay_backend) in [
        (Backend::Cranelift, Backend::Llvm),
        (Backend::Llvm, Backend::Cranelift),
    ] {
        let tape = dir.path().join(format!("{backend:?}.tape"));
        options.backend = backend;
        let built = product.build(&entry, &options).unwrap();
        let output = Command::new(&built.executable)
            .env("HIRSEL_RECORD", &tape)
            .output()
            .unwrap();
        assert!(output.status.success(), "{backend:?}: {output:?}");
        assert!(
            output.stdout == b"12" || output.stdout == b"21",
            "each child sends one value: {:?}",
            output.stdout
        );
        let sealed = std::fs::read(&tape).unwrap();
        recorded.push(frames(&sealed));

        let mut replay = options.clone();
        replay.backend = replay_backend;
        replay.runtime = env_observe_runtime();
        replay.link = native_options(replay_backend, dir.path()).link;
        replay.grant_mask = 0;
        replay.replay = Some(ReplayPlan {
            path: tape.to_str().unwrap().into(),
            diagnose: false,
        });
        let built = product.build(&entry, &replay).unwrap();
        let (status, stdout, stderr) = observed_tape_run(&built.executable, &[]);
        assert_eq!(status, Some(0), "{backend:?}: {stderr}");
        assert!(stdout.is_empty(), "{backend:?}: {stdout}");
        assert_eq!(std::fs::read(&tape).unwrap(), sealed);
    }
    assert_eq!(
        recorded[0], recorded[1],
        "engine recordings after the launch header"
    );
}

/// A slice end, a step-bound stop and a refused reservation replay on another
/// build (docs/recording.md, "Another build"): each engine and optimisation
/// level records the same frames for a run under step bounds, slice-end
/// `TURN`s included, and each tape seals on the other engine.
#[test]
#[ignore = "explicit native integration target"]
fn step_bounds_replay_across_engines() {
    use hirsel_tape_format::{Blocks, Decoder, END};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/fixtures/recording/step-bounds.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let frames = |mut bytes: &[u8]| {
        let (mut blocks, _) =
            Blocks::open(|buffer| std::io::Read::read(&mut bytes, buffer)).unwrap();
        let mut decoder = Decoder::default();
        let mut frames = Vec::new();
        while let Some((flags, payload)) = blocks
            .next(|buffer| std::io::Read::read(&mut bytes, buffer))
            .unwrap()
        {
            frames.extend(decoder.block(payload, flags & END != 0).unwrap());
        }
        frames
    };
    let mut recorded = Vec::new();
    for (backend, optimize, replay_backend) in [
        (Backend::Cranelift, false, Backend::Llvm),
        (Backend::Llvm, false, Backend::Cranelift),
        (Backend::Llvm, true, Backend::Cranelift),
    ] {
        let tape = dir.path().join(format!("{backend:?}-{optimize}.tape"));
        let mut options = native_options(backend, dir.path());
        options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
        options.runtime = env_record_runtime();
        options.cas = dir.path().join(format!("{backend:?}-{optimize}-record"));
        options.output = dir
            .path()
            .join(format!("{backend:?}-{optimize}-record-program"));
        options.recording = true;
        options.grant_mask =
            (1 << grant_kind("Tasks").unwrap()) | (1 << grant_kind("Stdout").unwrap());
        let built = product.build(&entry, &options).unwrap();
        let (code, printed, err) = tape_run(&built.executable, &[], Some(&tape));
        assert_eq!(code, Some(0), "{backend:?} {optimize} record: {err}");

        let sealed = std::fs::read(&tape).unwrap();
        recorded.push((printed, frames(&sealed)));

        let mut replay = native_options(replay_backend, dir.path());
        replay.runtime = env_observe_runtime();
        replay.cas = dir.path().join(format!("{backend:?}-{optimize}-replay"));
        replay.output = dir
            .path()
            .join(format!("{backend:?}-{optimize}-replay-program"));
        replay.recording = true;
        replay.grant_mask = 0;
        replay.replay = Some(ReplayPlan {
            path: tape.to_str().unwrap().into(),
            diagnose: false,
        });
        let built = product.build(&entry, &replay).unwrap();
        let (status, stdout, stderr) = observed_tape_run(&built.executable, &[]);
        assert_eq!(
            status,
            Some(0),
            "{backend:?} {optimize} on {replay_backend:?}: {stderr}"
        );
        assert!(stdout.is_empty(), "{backend:?}: {stdout}");
        assert!(
            stderr.lines().any(|line| line == "replay: build differs"),
            "{stderr}"
        );
    }
    for other in &recorded[1..] {
        assert_eq!(recorded[0].0, other.0, "what each build printed");
        assert!(recorded[0].1 == other.1, "each build's frames");
    }
    let slices = recorded[0]
        .1
        .iter()
        .filter(|frame| matches!(frame, hirsel_tape_format::Frame::Turn { slice: true, .. }))
        .count();
    assert!(slices >= 8, "the run must pass slice ends: {slices}");
}

/// Kills and reaps a spawned child process on drop so a panic in a test never
/// leaks an orphaned process.
struct ChildGuard(Option<std::process::Child>);

impl ChildGuard {
    fn new(child: std::process::Child) -> Self {
        Self(Some(child))
    }

    fn id(&self) -> u32 {
        self.0.as_ref().expect("child already waited").id()
    }

    fn take_stdout(&mut self) -> std::process::ChildStdout {
        self.0
            .as_mut()
            .expect("child already waited")
            .stdout
            .take()
            .expect("child stdout was piped")
    }

    fn wait_with_output(mut self) -> std::io::Result<std::process::Output> {
        self.0
            .take()
            .expect("child already waited")
            .wait_with_output()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn run_tape_replays_process_stop() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let tape = dir.path().join("stop.tape");
    let source = r#"
pub fn main(p: Process, out: Stdout) -> Result[(), Exit] waits {
    result.unwrap(stdout.write(out, "ready\n"))
    host.stopped(p)
    result.unwrap(stdout.write(out, "stopped\n"))
    Ok(())
}
"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.runtime = env_record_runtime();
    options.grant_mask =
        (1 << grant_kind("Process").unwrap()) | (1 << grant_kind("Stdout").unwrap());
    options.recording = true;
    let built = product.build(&entry, &options).unwrap();
    let mut child = ChildGuard::new(
        Command::new(&built.executable)
            .env("HIRSEL_RECORD", &tape)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut output = BufReader::new(child.take_stdout());
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert_eq!(line, "ready\n");
    let pid = child.id().to_string();
    let name = Command::new("ps")
        .args(["-o", "comm=", "-p", &pid])
        .output()
        .unwrap();
    assert!(name.status.success());
    assert_eq!(
        Path::new(String::from_utf8(name.stdout).unwrap().trim())
            .file_name()
            .unwrap(),
        built.executable.file_name().unwrap()
    );
    // SAFETY: this is the still-owned child, which wrote the ready marker.
    assert_eq!(
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) },
        0
    );
    line.clear();
    output.read_line(&mut line).unwrap();
    assert_eq!(line, "stopped\n");
    let record = child.wait_with_output().unwrap();
    assert!(record.status.success(), "{:?}", record.stderr);
    let sealed = std::fs::read(&tape).unwrap();

    options.backend = Backend::Llvm;
    options.grant_mask = 0;
    options.replay = Some(ReplayPlan {
        path: tape.to_str().unwrap().into(),
        diagnose: false,
    });
    let replay = product.build(&entry, &options).unwrap();
    assert_eq!(replay.revision, built.revision);
    let result = Command::new(&replay.executable).output().unwrap();
    assert_eq!(result.status.code(), Some(0), "{:?}", result.stderr);
    assert!(
        result.stdout.is_empty(),
        "replay wrote through the live Stdout"
    );
    assert_eq!(std::fs::read(tape).unwrap(), sealed);
}

#[test]
#[ignore = "explicit native integration target"]
fn run_tape_replays_cancelled_process_stop() {
    use hirsel_core_ids::host_op::STOPPED;
    use hirsel_tape_format::{Frame, Status};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
type Watcher: send {
    process: Process,
    ready: Sender[()],
    stopped: Sender[()]
}
fn watch(take watcher: Watcher) -> () waits {
    let Watcher(process: p, ready: take ready, stopped: take stopped) = take watcher
    let _ = channel.send(ready, ())
    host.stopped(p)
    let _ = channel.send(stopped, ())
}
pub fn main(p: Process, tasks: Tasks) -> Result[(), Exit] waits {
    let (a, b): (Sender[()], Receiver[()]) = channel.new(1u64)
    let (c, d): (Sender[()], Receiver[()]) = channel.new(1u64)
    let seed = Watcher(process: p, ready: take a, stopped: take c)
    let mut h = task.spawn(tasks, bytes 4096u64, take seed, watch)
    let _ = channel.receive(b)
    task.cancel(mut h)
    let _ = task.join(take h)
    let _ = take d
    Ok(())
}
"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let tape = dir.path().join("cancelled-stop.tape");
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.runtime = env_record_runtime();
    options.grant_mask =
        (1 << grant_kind("Process").unwrap()) | (1 << grant_kind("Tasks").unwrap());
    options.recording = true;
    let recording = product.build(&entry, &options).unwrap();
    let (code, _, err) = tape_run(&recording.executable, &[], Some(&tape));
    assert_eq!(code, Some(0), "record: {err}");

    let streams = unit_streams(&tape, "cancelled stop", &["root"]);
    let mut frames = streams[0].1.iter();
    let watcher = frames
        .find_map(|frame| match frame {
            Frame::Issue {
                task, op: STOPPED, ..
            } => Some(*task),
            _ => None,
        })
        .expect("watcher parked on STOPPED");
    let completion = frames
        .find_map(|frame| match frame {
            Frame::Done { task, out, .. } if *task == watcher => Some(out),
            _ => None,
        })
        .expect("watcher's stop wait completed");
    assert_eq!(completion.status, Status::Aborted);

    options.grant_mask = 0;
    options.replay = Some(ReplayPlan {
        path: tape.to_str().unwrap().into(),
        diagnose: false,
    });
    let replay = product.build(&entry, &options).unwrap();
    let (code, _, err) = tape_run(&replay.executable, &[], None);
    assert_eq!(code, Some(0), "cancelled stop replay: {err}");
}

/// Step 8.2 (RL2): divergence ends the replay at its hand-counted frame
/// position with exit status 1 and no further program output.
#[test]
#[ignore = "explicit native integration target"]
fn rl2_divergence_ends_replay_at_position() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let record_rt = PathBuf::from(env_record_runtime());
    let base = r#"
pub fn main(out: Stdout) -> Result[(), Exit] {
    result.unwrap(stdout.write(out, "alpha"))
    result.unwrap(stdout.write(out, "beta"))
    Ok(())
}
"#;
    // Frame 1 = GRANT(Stdout), Frame 2 = STDOUT("alpha"), Frame 3 = STDOUT("beta"), Frame 4 = END.
    let build = |source: &str, tag: &str, replay: Option<ReplayPlan>| {
        let mut request = source_request(source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{tag}: {:?}", product.diagnostics);
        let mut options = native_options(Backend::Cranelift, dir.path());
        options.runtime = record_rt.clone();
        options.recording = true;
        options.grant_mask = if replay.is_some() { 0 } else { 1 << 4 };
        options.replay = replay;
        options.cas = dir.path().join(format!("rl2-store-{tag}"));
        options.output = dir.path().join(format!("rl2-bin-{tag}"));
        product
            .build(&DefPath::from_full("app@1/main/main").unwrap(), &options)
            .unwrap()
            .executable
    };

    let tape = dir.path().join("rl2.tape");
    let rec = build(base, "rec", None);
    let (code, out, err) = tape_run(&rec, &[], Some(&tape));
    assert_eq!((code, out), (Some(0), "alphabeta".into()), "{err}");

    let diag = ReplayPlan {
        path: tape.to_str().unwrap().into(),
        diagnose: true,
    };

    // (a) Send different bytes at frame 4 -> Diverged(Arg) at 4.
    let other_bytes = base.replace("\"beta\"", "\"gamma\"");
    let bin = build(&other_bytes, "arg", Some(diag.clone()));
    let (code, out, err) = tape_run(&bin, &[], None);
    assert_eq!((code, out), (Some(1), String::new()), "arg: {err}");
    assert!(err.contains("replay: Diverged(Arg) at 4"), "arg: {err}");

    // (b) Omit the second send -> END reached at frame 4 -> Diverged(Extra) at 4.
    let omitted = base.replace("    result.unwrap(stdout.write(out, \"beta\"))\n", "");
    let bin = build(&omitted, "omit", Some(diag.clone()));
    let (code, out, err) = tape_run(&bin, &[], None);
    assert_eq!((code, out), (Some(1), String::new()), "omit: {err}");
    assert!(err.contains("replay: Diverged(Extra) at 4"), "omit: {err}");

    // (c) Send an extra write after beta -> commit at frame 5 where tape has END -> Diverged(Schedule) at 5.
    let extra = base.replace(
        "    Ok(())",
        "    result.unwrap(stdout.write(out, \"gamma\"))\n    Ok(())",
    );
    let bin = build(&extra, "extra", Some(diag));
    let (code, out, err) = tape_run(&bin, &[], None);
    assert_eq!((code, out), (Some(1), String::new()), "extra: {err}");
    assert!(
        err.contains("replay: Diverged(Schedule) at 5"),
        "extra: {err}"
    );
}

#[test]
#[ignore = "explicit native integration target"]
fn run_tape_replays_fifo_after_eventless_receive() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/fixtures/recording/fifo-receive.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let tape = dir.path().join("fifo.tape");
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.runtime = env_record_runtime();
    options.recording = true;
    options.grant_mask = (1 << grant_kind("Clock").unwrap()) | (1 << grant_kind("Tasks").unwrap());
    let recording = product.build(&entry, &options).unwrap();
    let (code, _, err) = tape_run(&recording.executable, &[], Some(&tape));
    assert_eq!(code, Some(0), "record: {err}");

    options.grant_mask = 0;
    options.replay = Some(ReplayPlan {
        path: tape.to_str().unwrap().into(),
        diagnose: false,
    });
    let replay = product.build(&entry, &options).unwrap();
    let (code, _, err) = tape_run(&replay.executable, &[], None);
    assert_eq!(code, Some(0), "FIFO replay: {err}");
}

/// The recorded run sends two items to its own connection and receives both.
const IDLE_RECORDED: &str = r#"
pub fn main(out: Stdout) -> Result[(), Exit] waits {
    let (c, inbox): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(2, bytes 0))
    result.unwrap(conn.send(c, 5))
    result.unwrap(conn.send(c, 7))
    let a = result.unwrap(conn.receive(inbox))
    let b = result.unwrap(conn.receive(inbox))
    if a * 10 + b != 57 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "conn"))
    Ok(())
}
"#;

/// A candidate that goes idle before the next recorded frame ends
/// `Diverged(Idle)` there (recording.md, "Replay verdicts"). It waits for a
/// third item where the recording wrote to Stdout: its only wait is on a
/// connection, which replay feeds only from the stream's takes, so no
/// later frame is reachable. The root stream's frames other than `TURN`s,
/// by hand: `GRANT` of Stdout (1), the two `CONN_SEND`s (2, 3), the two item
/// `TAKE`s (4, 5), then the Stdout write's `OP` (6), the frame the idle
/// candidate cannot reach. Two
/// replays of the same tape give the same line. A replay that parks on the
/// wait never ends, and the harness timeout stops it.
#[test]
#[ignore = "explicit native integration target"]
fn candidate_idle_before_the_next_frame_diverges() {
    hirsel_test_platform::openat2_required::require();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let build = |source: &str, tag: &str| {
        let mut request = source_request(source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{tag}: {:?}", product.diagnostics);
        let mut options = native_options(Backend::Cranelift, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.grant_mask = 1 << grant_kind("Stdout").unwrap();
        options.cas = dir.path().join(format!("idle-store-{tag}"));
        options.output = dir.path().join(format!("idle-{tag}"));
        product
            .build(&DefPath::from_full("app@1/main/main").unwrap(), &options)
            .unwrap()
            .executable
    };
    let tape = dir.path().join("idle.tape");
    let recorded = build(IDLE_RECORDED, "recorded");
    let (code, out, err) = tape_run(&recorded, &[], Some(&tape));
    assert_eq!((code, out.as_str()), (Some(0), "conn"), "{err}");
    let frames = unit_streams(&tape, "idle", &["root"]);
    let write = frame_position(&frames[0].1, 6);
    assert!(
        matches!(frames[0].1[write - 1], hirsel_tape_format::Frame::Op { .. }),
        "{:#?}",
        frames[0].1
    );
    let candidate = build(
        &IDLE_RECORDED.replace(
            "    if a * 10",
            "    let _ = result.unwrap(conn.receive(inbox))\n    if a * 10",
        ),
        "candidate",
    );
    // `hirsel tape replay --candidate IMAGE` runs the image this way.
    let replay = || {
        let output = Command::new("timeout")
            .arg("60")
            .arg(&candidate)
            .args(["--hirsel-replay-recording", "diagnose"])
            .arg(&tape)
            .env_remove("HIRSEL_RECORD")
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let (code, out, err) = replay();
    assert_eq!((code, out.as_str()), (Some(1), ""), "{err}");
    let verdict = err
        .lines()
        .find(|line| line.starts_with("replay: Diverged("))
        .unwrap_or_else(|| panic!("no verdict: {err}"));
    assert!(
        verdict.starts_with(&format!("replay: Diverged(Idle) at {write} in root ["))
            && verdict.contains("frame OP;")
            && verdict.contains("every task waits on a connection"),
        "{err}"
    );
    assert_eq!(
        replay(),
        (code, out, err),
        "the same tape gives the same verdict"
    );
}

#[test]
fn pq_exchange_guest_law() {
    let source = include_str!("../../../../core/core/tests/pq_exchange.hirsel");
    for recording in [false, true] {
        let call = if recording {
            "pq_exchange_denied(r)"
        } else {
            "pq_exchange_host(r) && pq_exchange_virtual()"
        };
        let source = format!(
            "{source}\npub fn main(r: Random) -> Result[(), Exit] {{ assert({call}); Ok(()) }}"
        );
        let dir = tempfile::tempdir().unwrap();
        let mut request = source_request(&source, dir.path());
        let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core");
        request.inputs.packages[1] =
            PackageManifest::directory(&core, package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        for backend in [Backend::Cranelift, Backend::Llvm] {
            let mut options = native_options(backend, dir.path());
            options.root_limit = 1 << 20;
            options.grant_mask = 1 << grant_kind("Random").unwrap();
            if recording {
                options.runtime = env_record_runtime();
                options.recording = true;
            }
            let built = product.build(&entry, &options).unwrap();
            if recording {
                let tape = dir.path().join(format!("{backend:?}.tape"));
                let (code, _, err) = tape_run(&built.executable, &[], Some(&tape));
                assert_eq!(code, Some(0), "{backend:?}: {err}");
                use hirsel_tape_format::Frame;
                let frames = hirsel_driver_fixtures::recording::rl8_root_frames(&tape);
                assert!(
                    frames.iter().all(|f| !matches!(
                        f,
                        Frame::Issue { .. } | Frame::Op { .. } | Frame::Done { .. }
                    )),
                    "denied PQ operations issued or delivered data"
                );
                let (code, _, err) =
                    hirsel_driver_fixtures::recording::u4_replay(&built.executable, &tape, None);
                assert_eq!(code, Some(0), "{backend:?}: {err}");
            } else {
                let symbols = crate::record_only::delivered_record_only_symbols(&built.executable);
                assert!(symbols.is_empty(), "{backend:?}: {symbols:?}");
                hirsel_driver_fixtures::run_clean(&built.executable, 0);
            }
        }
    }
}
