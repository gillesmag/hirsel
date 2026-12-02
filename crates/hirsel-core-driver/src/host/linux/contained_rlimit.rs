/// FW30: a host memory refusal in contained code stops the run with
/// `HostMemory` (status 102, FFI-13 Bytes / FAIL-15) instead of falling into
/// `trap_text`'s abort arm: the reservation of a fresh slot under `RLIMIT_AS`
/// = 2 GiB (below the 4 GiB + 64 MiB reservation), and a granted grow on a
/// reused slot under `RLIMIT_DATA` = 96 MiB, whose 128 MiB `mprotect` the host
/// refuses.
#[cfg(target_os = "linux")]
#[test]
fn contained_host_memory_refusal_stops_with_host_memory() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    let law = PackageLaw::new();
    stage_wasm_laws(&law);
    law.write(
        "wasm_laws/main.hirsel",
        r#"fn first(take f: Foreign[laws.Box]) -> u64 {
    native.count(f)
}

fn grows(take parts: (Foreign[laws.Box], Stdout)) -> i32 waits {
    let (f, out) = take parts
    let _ = native.count(f)
    result.unwrap(stdout.write(out, "FW30 grow\n"))
    native.grow(f, 2048)
}

pub fn main(f: Foreign[laws.Box], tasks: Tasks, argv: Args, out: Stdout) -> Result[(), Exit] waits {
    result.unwrap(stdout.write(out, "FW30 before\n"))
    let Some(mode) = args.get(argv, 0) else {
        return Error(Exit(status: 3))
    }
    if mode == "reserve" {
        let _ = native.count(f)
        return Ok(())
    }
    let one = task.spawn(tasks, bytes 1048576, f, first)
    let _ = task.join(take one)
    let two = task.spawn(tasks, bytes 201326592, (f, out), grows)
    let _ = task.join(take two)
    Ok(())
}
"#,
    );
    let options = native_options(Backend::Cranelift, law.dir.path());
    let runtime = options.runtime.canonicalize().unwrap();
    for engine in ["cranelift", "llvm"] {
        let image = law.path(&format!("image-{engine}"));
        let request = [
            "build",
            "wasm_laws",
            "--backend",
            engine,
            "--libraries",
            law.libraries.to_str().unwrap(),
            "--runtime",
            runtime.to_str().unwrap(),
            "--store",
            law.path("build").to_str().unwrap(),
            "--package-store",
            law.path("packages").to_str().unwrap(),
            "-o",
            image.to_str().unwrap(),
            "--grant",
            "Foreign=hirsel.ai/wasm_laws@1/laws/Box",
            "--grant",
            "Stdout",
            "--grant",
            "Tasks",
            "--set",
            "build.root_limit=268435456",
            "--set",
            "build.workers=1",
        ]
        .map(str::to_owned);
        let (status, output, error) =
            hirsel_native_fixtures::process::tape_request(&request, law.dir.path());
        assert_eq!(status, Some(0), "{engine}: build\n{output}\n{error}");
        for (mode, resource, bytes, lines) in [
            ("reserve", libc::RLIMIT_AS, 2u64 << 30, "FW30 before\n"),
            (
                "grow",
                libc::RLIMIT_DATA,
                96 << 20,
                "FW30 before\nFW30 grow\n",
            ),
        ] {
            let mut command = Command::new(&image);
            command.arg(mode).current_dir(law.dir.path());
            // SAFETY: `setrlimit` is async-signal-safe and caps only this child.
            unsafe {
                command.pre_exec(move || {
                    let no_core = libc::rlimit {
                        rlim_cur: 0,
                        rlim_max: 0,
                    };
                    let cap = libc::rlimit {
                        rlim_cur: bytes,
                        rlim_max: bytes,
                    };
                    if libc::setrlimit(libc::RLIMIT_CORE, &no_core) != 0
                        || libc::setrlimit(resource, &cap) != 0
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let out = command.output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(stdout, lines, "{engine} {mode}: {out:?}\n{stderr}");
            assert_eq!(
                out.status.code(),
                Some(102),
                "{engine} {mode}: {out:?}\n{stderr}"
            );
            assert_eq!(stderr, "run stop: HostMemory\n", "{engine} {mode}: {out:?}");
        }
    }
}
