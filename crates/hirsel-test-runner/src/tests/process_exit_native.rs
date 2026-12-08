/// Law (cli.md, "Test failures"): the reported wait status distinguishes a
/// signal from a numeric exit, and stderr survives on the named test's output path.
#[test]
fn test_cli_reports_abnormal_child_exits_and_preserves_stderr() {
    use hirsel_core_layout::Target;
    use std::os::unix::fs::PermissionsExt;

    // `--emulator` accepts only Linux targets. This fixture uses the host runtime.
    let loader = match hirsel_core_driver::host::HOST_TARGET {
        Target::X86_64Linux => "sysroot/lib64/ld-linux-x86-64.so.2",
        Target::Aarch64Linux => "sysroot/lib/ld-linux-aarch64.so.1",
        Target::Aarch64Darwin | Target::Aarch64Ios | Target::Aarch64IosSim => return,
    };
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")], dependencies: [],
 tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),"#,
    );
    law.write(
        "app/main.hirsel",
        "@test\nfn crashes() -> Result[(), ()] { Ok(()) }\n",
    );
    law.write(loader, b"");
    let test = "local/app@1/main/crashes";
    let stream = b"last line before termination\nsecond line\n";
    let signal = libc::SIGSEGV;
    for (kind, end, exit) in [
        ("signal", format!("kill -{signal} $$"), None),
        ("exit", format!("exit {}", 128 + signal), Some(128 + signal)),
    ] {
        // The emulator override is an actual child at the CLI's wait boundary.
        // It emits stderr before ending, without relying on a runtime fault hook.
        let emulator = law.path("emulator");
        law.write(
            "emulator",
            format!(
                "#!/bin/sh\nulimit -c 0\nprintf '%s' '{}' >&2\n{end}\n",
                String::from_utf8_lossy(stream)
            ),
        );
        std::fs::set_permissions(&emulator, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out_dir = law.path(kind);
        let stderr_path = out_dir.join(format!("{test}.7.stderr"));
        let run = |json| {
            let mut args = vec![
                "test",
                "app",
                "--exact",
                test,
                "--seed",
                "7",
                "--emulator",
                emulator.to_str().unwrap(),
                "--sysroot",
                "sysroot",
                "--test-outputs",
                out_dir.to_str().unwrap(),
            ];
            if json {
                args.push("--json");
            }
            let (status, stdout, stderr) = driver.run(&law, &args);
            assert_eq!(status, Some(1), "{stdout}\n{stderr}");
            assert_eq!(std::fs::read(&stderr_path).unwrap(), stream);
            stdout
        };
        let reason = exit.map_or_else(
            || format!("signal: {signal} (SIGSEGV)"),
            |exit| format!("exit status {exit}"),
        );
        let terminal = run(false);
        let failed = terminal
            .lines()
            .find(|line| line.starts_with("fail executed"))
            .unwrap();
        assert!(
            failed.contains(test) && failed.contains(&reason),
            "{terminal}"
        );
        assert!(
            failed.contains("last line before termination | second line"),
            "{terminal}"
        );
        assert!(
            terminal.contains(&format!("  stderr: {}", stderr_path.display())),
            "{terminal}"
        );
        std::fs::remove_file(&stderr_path).unwrap();

        let report: serde_json::Value = serde_json::from_str(&run(true)).unwrap();
        let row = &report["result"]["tests"][0];
        assert_eq!(row["definition"], test, "{report}");
        assert_eq!(row["passed"], false, "{row}");
        assert_eq!(row["timed_out"], false, "{row}");
        assert_eq!(row["status"].as_i64(), exit.map(i64::from), "{row}");
        assert_eq!(row["failure"]["kind"], kind, "{row}");
        assert_eq!(
            row["failure"]["signal"].as_i64(),
            exit.is_none().then_some(i64::from(signal)),
            "{row}"
        );
        assert_eq!(row["stderr_path"], stderr_path.to_str().unwrap(), "{row}");
        let reason = exit.map_or(reason, |exit| format!("status {exit}"));
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diag| {
                    diag["message"].as_str().is_some_and(|message| {
                        message.contains(test)
                            && message.contains(&reason)
                            && message.contains(stderr_path.to_str().unwrap())
                    })
                }),
            "{report}"
        );
    }
}
