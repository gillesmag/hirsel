const U5_WORKERS: &str = r#"
fn inner(take k: (Secret, secret.KeyShare)) -> (Secret, secret.KeyShare) waits {
    let (c, i): (Client[(Secret, secret.KeyShare)], Inbox[(Secret, secret.KeyShare)]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(c, take k))
    result.unwrap(conn.receive(i))
}

fn outer(take input: (Tasks, (Secret, secret.KeyShare))) -> (Secret, secret.KeyShare) waits {
    let (take tasks, take k) = take input
    let (c, i): (Client[(Secret, secret.KeyShare)], Inbox[(Secret, secret.KeyShare)]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(c, take k))
    let held = result.unwrap(conn.receive(i))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, take held, inner))
    result.unwrap(task.join(take h))
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let mut b: Bytes = list.with_capacity(1)
    list.push(mut b, 5)
    let s = result.unwrap(secret.seal(take b, "mac"))
    let mut point: Bytes = list.with_capacity(32)
    let share = result.unwrap(secret.key_share(provide.random(11), X25519, mut point))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 262144, (tasks, (take s, take share)), outer))
    let back = result.unwrap(task.join(take h))
    let (c, i): (Client[(Secret, secret.KeyShare)], Inbox[(Secret, secret.KeyShare)]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(c, take back))
    let (take kept, take last) = result.unwrap(conn.receive(i))
    let profile: schedule.Profile13 = Quic(Aes128GcmSha256)
    let hash = string.as_bytes("0123456789abcdef0123456789abcdef")
    let keys = result.unwrap(schedule.tls13(profile, Client, take last, hash, hash))
    drop(take keys)
    drop(take kept)
    result.unwrap(stdout.write(out, "workers"))
    Ok(())
}
"#;

const U4D_UNITS: &str = r#"
type Job { tasks: Tasks, n: u64 }

fn inner(take n: u64) -> u64 { n * 3 }

fn outer(take job: Job) -> u64 waits {
    let h = result.unwrap(task.spawn_unit(job.tasks, bytes 65536, job.n, inner))
    result.unwrap(task.join(take h)) + 1
}

fn next(take n: u64) -> u64 { n + 1 }

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 262144, Job(tasks: tasks, n: 7), outer))
    let g = result.unwrap(task.spawn_unit(tasks, bytes 65536, 4, next))
    let a = result.unwrap(task.join(take h))
    let b = result.unwrap(task.join(take g))
    if a != 22 || b != 5 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "units"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn u4d_helper_streams_replay_as_units() {
    crate::openat2_required::require();
    use hirsel_tape_format::Index;
    use std::os::unix::fs::FileExt;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(U4D_UNITS, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let builds = [
        (Backend::Cranelift, "dev"),
        (Backend::Llvm, "dev"),
        (Backend::Llvm, "release"),
        (Backend::Llvm, "partitioned"),
    ];
    for (backend, build) in builds {
        let mut options = native_options(backend, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.codegen = hirsel_core_ids::CodegenProfile::native_default(build != "dev");
        options.grant_mask = ["Tasks", "Stdout"]
            .iter()
            .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
        let backend = format!("{backend:?}-{build}");
        options.cas = dir.path().join(format!("u4d-store-{backend}"));
        options.output = dir.path().join(format!("u4d-{backend}"));
        super::release::RELEASE_PARTITION.set((build == "partitioned").then_some(1));
        let program = product.build(&entry, &options).unwrap().executable;
        super::release::RELEASE_PARTITION.set(None);
        let path = dir.path().join(format!("u4d-{backend}.tape"));
        let (code, out, err) = tape_run(&program, &[], Some(&path));
        assert_eq!((code, out.as_str()), (Some(0), "units"), "{backend}: {err}");
        for unit in [
            None,
            Some("root.1"),
            Some("root"),
            Some("root.0"),
            Some("root.0.0"),
        ] {
            let (code, out, err) = u4_replay(&program, &path, unit);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend} {unit:?}"
            );
        }
        let tape = std::fs::read(&path).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let read = |at: u64, b: &mut [u8]| file.read_at(b, at);
        let (index, header) = Index::open(read).unwrap();
        let paths: std::collections::BTreeMap<String, u32> =
            index.paths().map(|(s, n)| (n, s)).collect();
        let names: Vec<_> = paths.keys().map(String::as_str).collect();
        assert_eq!(names, ["root", "root.0", "root.0.0", "root.1"], "{backend}");

        let streams = unit_streams(&path, &backend, &names);
        let take = streams[1]
            .1
            .iter()
            .position(|f| matches!(f, hirsel_tape_format::Frame::Take { .. }))
            .unwrap()
            + 1;
        let wrong = u4_patched(
            &tape,
            &header.tape_id,
            paths["root.0"],
            u4_take_to_99(&[21]),
        );
        let corrupt = dir.path().join(format!("u4d-{backend}-take.tape"));
        std::fs::write(&corrupt, &wrong).unwrap();
        for unit in [None, Some("root.0")] {
            let (code, out, err) = u4_replay(&program, &corrupt, unit);
            assert_eq!(
                (code, out.as_str()),
                (Some(1), ""),
                "{backend} {unit:?}: {err}"
            );
            let lines: Vec<_> = err.lines().collect();
            assert!(
                matches!(&lines[..], [l] if l.starts_with(&format!("replay: Diverged(Take) at {take} in root.0 "))
                    && l.contains("no helper with ordinal 99")),
                "{backend} {unit:?}: {err}"
            );
        }

        let stream = paths["root.1"];
        let descriptor = streams[3].0.as_ref().unwrap().body().descriptor;
        assert_eq!(
            descriptor, b"\x03app@1/main/next(take u64)->u64",
            "{backend}: root.1 records the PROG-9 identity of next"
        );
        let unknown = u4_patched(&tape, &header.tape_id, stream, |payload| {
            let Some(at) = payload
                .windows(descriptor.len())
                .position(|w| w == descriptor)
            else {
                return false;
            };
            payload[at + descriptor.len() - 1] ^= 0xff;
            true
        });
        let unresolved = dir.path().join(format!("u4d-{backend}-entry.tape"));
        std::fs::write(&unresolved, &unknown).unwrap();
        let (code, out, err) = u4_replay(&program, &unresolved, None);
        assert_eq!((code, out.as_str()), (Some(1), ""), "{backend}: {err}");
        let lines: Vec<_> = err.lines().collect();
        assert!(
            matches!(&lines[..], [l] if l.starts_with("replay: Diverged(Op) at 0 in root.1 ")),
            "{backend}: {err}"
        );
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn u5_replays_at_another_worker_count() {
    crate::openat2_required::require();

    let run = |program: &Path, argv: &[&str], record: Option<&Path>| {
        let mut cmd = std::process::Command::new(program);
        cmd.args(argv);
        match record {
            Some(path) => cmd.env("HIRSEL_RECORD", path),
            None => cmd.env_remove("HIRSEL_RECORD"),
        };
        let (output, timed_out) = hirsel_test_runner::test_run::capture(
            &mut cmd,
            Some(std::time::Duration::from_secs(120)),
        )
        .unwrap();
        assert!(!timed_out, "{program:?} exceeded 120 seconds: {output:?}");
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(U5_WORKERS, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let mut options = native_options(backend, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.grant_mask = ["Tasks", "Stdout"]
            .iter()
            .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
        options.cas = dir.path().join(format!("u5w-store-{backend:?}"));

        let mut opts1 = options.clone();
        opts1.workers = Some(1);
        opts1.output = dir.path().join(format!("u5w-{backend:?}-1"));
        let built1 = product.build(&entry, &opts1).unwrap();

        let mut opts8 = options.clone();
        opts8.workers = Some(8);
        opts8.output = dir.path().join(format!("u5w-{backend:?}-8"));
        let built8 = product.build(&entry, &opts8).unwrap();

        assert_eq!(
            built1.identity, built8.identity,
            "{backend:?}: build.workers must not change executable identity"
        );
        assert_eq!(
            built8.compiled, 0,
            "{backend:?}: builds differing only in build.workers must share compiled content"
        );
        let builds = [(1u32, &built1.executable), (8u32, &built8.executable)];
        for (recorded, rec_prog) in builds {
            let path = dir.path().join(format!("u5w-{backend:?}-{recorded}.tape"));
            let (code, out, err) = run(rec_prog, &[], Some(&path));
            assert_eq!(
                (code, out.as_str()),
                (Some(0), "workers"),
                "{backend:?} recorded at {recorded}: {err}"
            );
            let frames = unit_streams(
                &path,
                &format!("{backend:?} recorded at {recorded}"),
                &["root", "root.0", "root.0.0"],
            );
            for (_, frames) in &frames {
                assert_eq!(
                    frames.first(),
                    Some(&hirsel_tape_format::Frame::Turn {
                        gap: 0,
                        task: 0,
                        slice: false
                    }),
                    "{backend:?} recorded at {recorded}"
                );
            }
            let tape = path.to_str().unwrap();
            for (replayed, rep_prog) in builds {
                let at = format!("{backend:?} recorded at {recorded}, replayed at {replayed}");
                let argv = ["--hirsel-replay-recording", "same", tape];
                let (code, out, err) = run(rep_prog, &argv, None);
                assert_eq!(
                    (code, out.as_str(), err.as_str()),
                    (Some(0), "", ""),
                    "{at}: {frames:#?}"
                );
                for helper in ["root.0", "root.0.0"] {
                    let argv = ["--hirsel-replay-recording", "same", tape, helper];
                    assert_eq!(
                        run(rep_prog, &argv, None),
                        (Some(0), String::new(), String::new()),
                        "{at} {helper}"
                    );
                }
            }
        }
        let path = dir.path().join(format!("u5w-{backend:?}-1.tape"));
        let tape = std::fs::read(&path).unwrap();
        let tape_id = hirsel_tape_format::Index::open(|at: u64, b: &mut [u8]| {
            std::os::unix::fs::FileExt::read_at(&std::fs::File::open(&path).unwrap(), b, at)
        })
        .unwrap()
        .1
        .tape_id;
        let wrong = u4_patched(&tape, &tape_id, 1, |payload| {
            let Some(i) = payload
                .windows(8)
                .position(|w| w[..2] == [1, 7] && w[3..] == [1, 0, 0, 0, 0])
            else {
                return false;
            };
            payload[i + 4] = 99;
            true
        });
        let corrupt = dir.path().join(format!("u5w-{backend:?}-diverged.tape"));
        std::fs::write(&corrupt, wrong).unwrap();
        let argv = [
            "--hirsel-replay-recording",
            "same",
            corrupt.to_str().unwrap(),
        ];
        let (code, out, err) = run(&built1.executable, &argv, None);
        assert_eq!(
            (code, out.as_str()),
            (Some(1), ""),
            "{backend:?} diverged: {err}"
        );
        let lines: Vec<_> = err.lines().collect();
        assert!(
            matches!(&lines[..], [l] if l.starts_with("replay: Diverged(Arg) at 2 in root.0 ")),
            "{backend:?} diverged: {err}"
        );
    }
}

const RL9_EXEC: &str = r#"
pub fn main(e: Exec, out: Stdout) -> Result[(), Exit] waits {
    let n = result.unwrap(exec.narrow(e, Programs(names: "cat")))
    let (c, i): (Client[Exec], Inbox[Exec]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.try_send(c, n))
    let _got = result.unwrap(conn.try_receive(i))
    result.unwrap(stdout.write(out, "exec"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn rl9_narrowed_exec_crosses() {
    crate::openat2_required::require();
    use hirsel_pkg::package_content::archive_digest;
    use hirsel_tape_format::{Arrival, Frame};

    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("image");
    std::fs::copy("/bin/cat", &image).unwrap();
    let pin = hirsel_core_ids::hex::encode(&archive_digest(&std::fs::read(&image).unwrap()));
    let policy = dir.path().join("policy.hcfg");
    std::fs::write(
        &policy,
        format!(
            "exec_v1.Policy(profiles: [(\"cat\", Profile(image: {:?}, sha256: \"{pin}\", argv0: \"cat\", args: [[]], env: [], dirs: [(\"work\", {:?})]))])",
            image.to_str().unwrap(),
            dir.path().to_str().unwrap(),
        ),
    )
    .unwrap();
    let request =
        hirsel_core_net::exec::Request::parse(&format!("{} cat", policy.display())).unwrap();
    let digest = request.load().unwrap().digest;
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut source = source_request(RL9_EXEC, dir.path());
        source.inputs.packages[1] =
            PackageManifest::directory(&workspace.join("core/core"), package("core"), true)
                .unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(source, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "exec: {:?}", product.diagnostics);
        let mut options = native_options(backend, dir.path());
        options.runtime = env_record_runtime();
        options.recording = true;
        options.grant_mask = 1 << grant_kind("Stdout").unwrap();
        options.output = dir.path().join(format!("exec-{backend:?}"));
        let binding = hirsel_pkg::exec_binding::ExecBinding {
            request: request.clone(),
            policy: Some(digest),
            base: hirsel_pkg::exec_binding::PolicyBase::Cwd,
        };
        let argument = binding.argument();
        exec_bindings(&mut options).push(binding);
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let program = product.build(&entry, &options).unwrap().executable;
        let path = dir.path().join(format!("exec-{backend:?}.tape"));
        let (code, out, err) = tape_run(&program, &[&argument], Some(&path));
        assert_eq!(
            (code, out.as_str()),
            (Some(0), "exec"),
            "exec/{backend:?}: {err}"
        );
        assert!(!err.contains("truncated"), "exec/{backend:?}: {err}");
        let root = &rl8_root_frames(&path);
        let g = root
            .iter()
            .filter(|f| matches!(f, Frame::Grant { .. }))
            .count() as u8;
        let items: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Take { body, .. } if matches!(body.arrival(), Arrival::Item(..)) => {
                    Some(body.bytes().to_vec())
                }
                _ => None,
            })
            .collect();
        let item = [
            vec![0, g + 2, 8],
            vec![0; 8],
            vec![1, 1, 6, g + 4, 13, 0, 0, 0, 0],
        ]
        .concat();
        assert_eq!(items, [item], "{backend:?}: the narrowed Exec");
    }
}
