use super::*;

#[test]
fn worker_success_requires_complete_input() {
    let dir = tempfile::tempdir().unwrap();
    let lines = r#"if IFS= read -r line; then printf '%s' "$line" >&2; fi"#;
    let pending = b"pending\n";
    let large = [0; 128 << 10];
    for (script, input, source_error, expected) in [
        (
            format!("{lines}; exit 0"),
            pending.as_slice(),
            false,
            Some((0, "pending")),
        ),
        (format!("{lines}; exit 0"), pending.as_slice(), true, None),
        (
            format!("{lines}; exit 2"),
            pending.as_slice(),
            true,
            Some((2, "")),
        ),
        (
            "exec 0<&-; printf 'early refusal' >&2; exit 2".into(),
            large.as_slice(),
            false,
            Some((2, "early refusal")),
        ),
    ] {
        let compiler = service(dir.path(), &script, caps(), 1, 0);
        let reply = worker::run_module(
            &compiler,
            input.len() as u64,
            &AtomicBool::new(false),
            "ignored",
            caps(),
            caps().diagnostics_bytes,
            |out| {
                out.write_all(input)?;
                if source_error {
                    return Err(std::io::Error::other("staged input failed"));
                }
                Ok(())
            },
        );
        if let Some((exit, diagnostics)) = expected {
            let reply = reply.unwrap();
            assert_eq!(reply.status.code(), Some(exit));
            assert_eq!(reply.diagnostics, diagnostics.as_bytes());
        } else {
            assert!(matches!(reply, Err(Refusal::Unavailable(reason))
                if reason == "worker input: staged input failed"));
        }
        assert!(compiler.seat(input.len() as u64).is_ok());
        assert_scratch_empty(&compiler.scratch);
    }
}

#[test]
fn wall_deadline_covers_inherited_pipes_after_the_worker_exits() {
    for (publication, fd) in [(false, 2), (true, 0), (true, 1), (true, 2)] {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            r#"import os
from pathlib import Path
import time

root = Path.cwd().parent.parent
ready = root / "pipe-ready"
release = root / "pipe-release"
until = time.monotonic() + 5
if os.fork() == 0:
    os.setsid()
    for fd in (0, 1, 2):
        if fd != {fd}:
            os.close(fd)
    ready.touch()
    while time.monotonic() < until and root.exists() and not release.exists():
        time.sleep(0.01)
    os.close({fd})
    (root / "pipe-closed").touch()
    os._exit(0)
while time.monotonic() < until and not ready.exists():
    time.sleep(0.01)
os._exit(0)
"#
        );
        // Python reads its program from a file, leaving stdin as the worker pipe.
        std::fs::write(dir.path().join("hold-pipe.py"), script).unwrap();
        let mut compiler = service(
            dir.path(),
            "exec /usr/bin/python3 ../../hold-pipe.py",
            Caps {
                wall_ms: 500,
                input_bytes: 2 << 20,
                ..caps()
            },
            1,
            0,
        );

        compiler.grant = Grant::new(1, 0, compiler.caps.input_bytes);

        let start = Instant::now();
        let result = if publication {
            let hash = ContentHash([0; 32]);
            compiler.compile_publication(
                &PublishRequest {
                    recipe: hash,
                    name: "test".into(),
                    address: hash,
                    signature: hash,
                },
                &vec![0; 1 << 20],
            )
        } else {
            compiler.compile(&request(Target::X86_64Linux))
        };
        let elapsed = start.elapsed();
        let retained =
            dir.path().join("pipe-ready").exists() && !dir.path().join("pipe-closed").exists();
        std::fs::write(dir.path().join("pipe-release"), []).unwrap();
        while !dir.path().join("pipe-closed").exists() && start.elapsed() < Duration::from_secs(6) {
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(result, Err(Refusal::Limit(Limit::Wall)), "fd {fd}");
        assert!(
            retained,
            "fd {fd} must still be held when the request returns"
        );
        assert!(elapsed < Duration::from_secs(2), "fd {fd}: {elapsed:?}");
        assert!(dir.path().join("pipe-closed").exists());
        assert!(
            compiler.seat(2 << 20).is_ok(),
            "the job's seat and input charge were released"
        );
        assert_scratch_empty(&compiler.scratch);
    }
}

#[test]
fn publication_pipe_output_and_diagnostics_keep_their_limits() {
    let dir = tempfile::tempdir().unwrap();
    let hash = ContentHash([0; 32]);
    let request = PublishRequest {
        recipe: hash,
        name: "test".into(),
        address: hash,
        signature: hash,
    };
    let run = |script| {
        let limits = Caps {
            diagnostics_bytes: 4,
            ..caps()
        };
        service(dir.path(), script, limits, 1, 0).compile_publication(&request, &[])
    };

    assert_eq!(
        run("exec /usr/bin/head -c 4097 /dev/zero"),
        Err(Refusal::Limit(Limit::Output))
    );
    assert_eq!(
        run("printf 'keep' >&2; /usr/bin/head -c 262144 /dev/zero >&2; exit 1"),
        Err(Refusal::ToolRefusal("keep".into()))
    );
}

#[test]
fn cancellation_interrupts_a_worker_that_does_not_read_its_request() {
    let dir = tempfile::tempdir().unwrap();
    let started = dir.path().join("started");
    let worker = service(
        dir.path(),
        &format!(": > '{}'; exec /bin/sleep 5", started.display()),
        caps(),
        1,
        0,
    )
    .worker;
    let settings = GrantSettings::read(None, &[], 2 << 30).unwrap();
    let compiler = grant::Designation::new(worker, settings);
    let cancelled = AtomicBool::new(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    let reply = std::thread::scope(|scope| {
        let signal = scope.spawn(|| {
            while !started.exists() {
                assert!(Instant::now() < deadline, "worker never started");
                std::thread::sleep(Duration::from_millis(5));
            }
            cancelled.store(true, Ordering::Release);
        });
        let result = compiler.compile_module(&vec![0; 1 << 20], &cancelled);
        signal.join().unwrap();
        result
    });
    assert_eq!(reply, (9, b"cancelled".to_vec()));
    assert!(Instant::now() < deadline);
}
