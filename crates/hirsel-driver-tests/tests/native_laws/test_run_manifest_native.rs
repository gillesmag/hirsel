#[test]
#[ignore = "explicit native integration target"]
fn rebind_dir_run_changes_only_the_named_manifest_root() {
    let law = PackageLaw::new();
    law.write("first/sentinel", "first");
    law.write("old/sentinel", "old");
    law.write("new=root/sentinel", "new");
    let first = law.path("first");
    let old = law.path("old");
    let new = law.path("new=root");
    let binding = format!("scratch={}", new.display());
    let fields = |slot: &str| {
        format!(
            "sources: [(\"main.hirsel\", \"main\")], dependencies: [], program: Some(Program(grants: Some([ReadOnlyDir({first:?}), Stdout{slot}]))),"
        )
    };
    let physical = format!(", Dir({old:?})");
    law.manifest("app", "local/app", "1.0.0", &fields(&physical));
    law.write(
        "app/main.hirsel",
        r#"
fn sentinel(d: Dir, out: Stdout) waits {
    let mut file = result.unwrap(host.open(d, "sentinel", Read))
    let mut data: Bytes = list.with_capacity(16)
    let _ = result.unwrap(host.read(mut file, mut data))
    result.unwrap(host.close(take file))
    result.unwrap(stdout.write_bytes(out, data))
    result.unwrap(stdout.write(out, "\n"))
}
pub fn main(input: Dir, out: Stdout, scratch: Dir) -> Result[(), Exit] waits {
    sentinel(input, out)
    sentinel(scratch, out)
    let file = result.unwrap(host.open(scratch, "wrote", CreateNew))
    result.unwrap(host.close(take file))
    Ok(())
}
"#,
    );
    let (status, stdout, stderr) = law.run(&["run", "app", "--rebind-dir", &binding]);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    assert_eq!(stdout, "first\nnew\n");
    assert!(
        stderr.contains("local/app@1/main/main") && stderr.contains("scratch"),
        "{stderr}"
    );
    assert!(
        stderr.contains(old.to_str().unwrap()) && stderr.contains(new.to_str().unwrap()),
        "{stderr}"
    );
    assert!(stderr.contains("read_write"), "{stderr}");
    assert!(new.join("wrote").exists());
    assert!(!old.join("wrote").exists());
    std::fs::remove_file(new.join("wrote")).unwrap();

    let hirsel = hirsel_native_fixtures::workspace()
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let output = Command::new("/bin/sh")
        .args(["-c", "exec \"$0\" \"$@\" 3>guest.stdout 4>guest.stderr"])
        .arg(hirsel)
        .args(law.request_args(
            &["run", "app", "--rebind-dir", &binding, "--json"],
            "packages",
        ))
        .current_dir(law.dir.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        json["result"]["rebindings"],
        serde_json::json!([{
            "definition": "local/app@1/main/main", "parameter": "scratch",
            "old_root": old, "new_root": new, "rights": "read_write",
        }])
    );
    assert_eq!(
        std::fs::read(law.path("guest.stdout")).unwrap(),
        b"first\nnew\n"
    );
    std::fs::remove_file(new.join("wrote")).unwrap();
    assert!(!law.path("app/hirsel.lock").exists());

    let (status, stdout, stderr) = law.run(&["run", "app"]);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    assert_eq!(stdout, "first\nold\n");
    assert!(old.join("wrote").exists());

    let refuse = |args: &[&str], reason| {
        let (status, out, err) = law.run(args);
        assert_eq!(status, Some(2), "{args:?}: {out}\n{err}");
        assert!(err.contains(reason), "{args:?}: {err}");
        assert!(!new.join("wrote").exists());
    };
    let unknown = format!("other={}", new.display());
    let wrong = format!("out={}", new.display());
    let file = format!("scratch={}", new.join("sentinel").display());
    let absent = format!("scratch={}", new.join("absent").display());
    for (value, reason) in [
        ("scratch", "PARAM=ABS_PATH"),
        ("1dir=/", "invalid parameter"),
        ("scratch=relative", "absolute"),
        (&file, "not a directory"),
        (&absent, "directory"),
        (&unknown, "unknown parameter"),
        (&wrong, "not a Dir"),
    ] {
        refuse(&["run", "app", "--rebind-dir", value], reason);
    }
    refuse(
        &[
            "run",
            "app",
            "--rebind-dir",
            &binding,
            "--rebind-dir",
            &binding,
        ],
        "duplicate parameter",
    );
    refuse(
        &["publish", "app", "--rebind-dir", &binding],
        "--rebind-dir",
    );
    refuse(
        &["run", "app", "--rebind-dir", &binding, "-o", "exported"],
        "--rebind-dir",
    );
    assert!(!law.path("exported").exists());
    law.manifest("app", "local/app", "1.0.0", &fields(""));
    refuse(
        &["run", "app", "--rebind-dir", &binding],
        "no bound physical manifest",
    );
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        &fields(", ScopedDir(kind: CacheDir, app: \"rebind\")"),
    );
    refuse(
        &["run", "app", "--rebind-dir", &binding],
        "scoped or simulated",
    );
}

#[test]
fn package_manifest_refusals_follow_workspace_member_and_key_order() {
    let law = PackageLaw::new();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"zeta\", \"alpha\"])\n",
    );
    law.write(
        "work/zeta/hirsel.hcfg",
        "pkg_v1.Package(zzz: true, aaa: true, name: \"local/zeta\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [], dependencies: [])\n",
    );
    law.library("work/alpha", "Alpha", "1.0.0", PACKAGE_X_SOURCE, "");

    for directory in ["work", "work/zeta"] {
        let (status, stdout, stderr) = law.run(&["lock", directory]);
        assert_eq!(status, Some(2), "{stdout}\n{stderr}");
        let diagnostics: Vec<_> = stderr
            .lines()
            .map(|line| line.strip_prefix("hirsel: ").unwrap_or(line))
            .filter(|line| line.starts_with("work/") && line.contains("/hirsel.hcfg:"))
            .collect();
        assert_eq!(
            diagnostics,
            [
                "work/zeta/hirsel.hcfg:1:27: unknown field `aaa`",
                "work/zeta/hirsel.hcfg:1:16: unknown field `zzz`",
                "work/alpha/hirsel.hcfg: package.name: \"Alpha\" is not a scoped or local name",
            ],
            "{stderr}"
        );
        assert!(!law.path("work/hirsel.lock").exists());
    }
}
