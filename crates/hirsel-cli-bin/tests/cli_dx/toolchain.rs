use super::{Path, hirsel_bin, stderr, write_registration};
use std::process::Command;

#[test]
fn toolchain_diagnostics_corpus() {
    use serde_json::json;
    use std::fs;

    let installer = hirsel_distribution::STANDALONE_INSTALLER;
    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().canonicalize().unwrap();
    let compiler = prefix.join("hirsel");
    fs::copy(hirsel_bin(), &compiler).unwrap();
    let app = prefix.join("app");
    fs::create_dir(&app).unwrap();
    fs::write(
        app.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
    sources: [("main.hirsel", "main")], dependencies: [])"#,
    )
    .unwrap();
    fs::write(
        app.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();
    let lock = || {
        let output = Command::new(&compiler)
            .current_dir(&app)
            .args(["lock", "."])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
    };
    lock();

    let mut mismatches = Vec::new();
    let mut refuse = |compiler: &Path, args: &[&str], expected: String| {
        let output = Command::new(compiler)
            .current_dir(&app)
            .env_remove("LLVM_SYS_231_PREFIX")
            .args(args)
            .output()
            .unwrap();
        let diagnostic = stderr(&output);
        let expected = format!("hirsel: {expected}\n");
        if output.status.code() != Some(2) || diagnostic != expected {
            mismatches.push(format!(
                "{args:?} exited {}\nexpected: {expected}actual: {diagnostic}",
                output.status
            ));
        }
    };
    let registration = prefix.join("hirsel-core-toolchain.json");
    let target = hirsel_core_driver::host::HOST_TARGET.triple();

    refuse(
        &compiler,
        &["add", "store@2"],
        format!(
            "no toolchain supplier for store@2 in {}. Install the Hirsel toolchain with `{installer}`.",
            prefix.display()
        ),
    );
    refuse(
        &compiler,
        &["fleet", "sim"],
        format!(
            "fleet sim needs the toolchain registration at {}. Install the Hirsel toolchain with `{installer}`, or pass a package directory.",
            registration.display()
        ),
    );
    refuse(
        &compiler,
        &["build", ".", "--target", "riscv64-unknown-linux-gnu"],
        "unsupported target `riscv64-unknown-linux-gnu`".into(),
    );
    refuse(
        &compiler,
        &["build", "."],
        format!(
            "no link driver for {target}. Install the Hirsel toolchain with `{installer}`, pass --cc /path/to/clang, or set LLVM_SYS_231_PREFIX to an LLVM 23.1 installation with bin/clang."
        ),
    );
    write_registration(
        &registration,
        json!([]),
        json!({ (target): "link/native.json" }),
    );
    refuse(
        &compiler,
        &["build", "."],
        format!(
            "the installed link recipe for {target} is missing at {}. Reinstall the Hirsel toolchain with `{installer}`.",
            prefix.join("link/native.json").display()
        ),
    );
    fs::create_dir(prefix.join("link")).unwrap();
    fs::write(prefix.join("link/native.json"), "{}").unwrap();
    write_registration(
        &registration,
        json!([{
            "target": target, "observation": "none", "record": false, "embedded": false,
            "path": "runtime/native.a"
        }]),
        json!({ (target): "link/native.json" }),
    );
    refuse(
        &compiler,
        &["build", "."],
        format!(
            "the installed core runtime archive for {target} is missing at {}. Reinstall the Hirsel toolchain with `{installer}`.",
            prefix.join("runtime/native.a").display()
        ),
    );
    refuse(
        &compiler,
        &["fleet", "sim"],
        format!(
            "the installed fleet simulator is missing at {}. Reinstall the Hirsel toolchain with `{installer}`.",
            prefix.join("libexec/hirsel/fleet_sim").display()
        ),
    );
    fs::remove_file(&registration).unwrap();
    fs::write(
        app.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.5.0", charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [("store", Toolchain(package: "store", major: 1, authority: []))])"#,
    )
    .unwrap();
    lock();
    refuse(
        &compiler,
        &["check", "."],
        format!(
            "store@1 needs the toolchain registration at {}. Install the Hirsel toolchain with `{installer}`.",
            registration.display()
        ),
    );
    write_registration(&registration, json!([]), json!({}));
    refuse(
        &compiler,
        &["check", "."],
        format!(
            "the installed archive for store@1 is missing at {}. Restore the archive from the build that supplied this toolchain.",
            prefix.join("core-packages/store-1.hpkg").display()
        ),
    );

    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

    let version = hirsel_core_driver::installation::version().unwrap();
    let tag = format!("v{version}");
    let id = "12".repeat(16);
    let digest = "ab".repeat(32);
    let owned = prefix.join("standalone");
    let state = owned.join(".install");
    let generation = owned
        .join("toolchains")
        .join(&tag)
        .join(target)
        .join(&digest);
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&generation)
        .unwrap();
    fs::DirBuilder::new().mode(0o700).create(&state).unwrap();
    let installed = generation.join("hirsel");
    fs::hard_link(&compiler, &installed)
        .or_else(|_| fs::copy(&compiler, &installed).map(|_| ()))
        .unwrap();
    fs::set_permissions(&installed, fs::Permissions::from_mode(0o700)).unwrap();
    write_registration(
        &generation.join("hirsel-core-toolchain.json"),
        json!([]),
        json!({}),
    );

    let write = |path, value| {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        serde_json::to_writer(file, &value).unwrap();
    };
    write(state.join("owner.json"), json!({"v": 2, "install_id": id}));
    let key = hirsel_distribution::Digest::of(tag.as_bytes());
    write(
        state.join(format!("generation-{key}.json")),
        json!({
            "tag": tag, "archive": digest, "record": "32".repeat(32),
            "inventory": "34".repeat(32), "compiler_leases": true,
        }),
    );
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(state.join(format!("lease-{digest}")))
        .unwrap();
    let compiler_hash = hirsel_distribution::Digest::of(&fs::read(&compiler).unwrap());
    write(
        generation.join("hirsel-build.json"),
        json!({
            "version": version,
            "commit": "1".repeat(40),
            "hirsel_sha256": compiler_hash,
        }),
    );
    write(
        generation.join("install-receipt.json"),
        json!({
            "v": 1, "product": "hirsel", "install_id": id, "method": "standalone",
            "installed_by": "install.sh", "version": version, "target": target,
            "archive_sha256": digest, "prefix": owned,
            "path": {"policy": "no-modify", "status": "skipped"}
        }),
    );
    refuse(
        &generation.join("hirsel"),
        &["add", "store@2"],
        format!(
            "no toolchain supplier for store@2 in {} (toolchain_sha256 {digest}). Install the Hirsel toolchain with `{installer}`.",
            generation.display()
        ),
    );
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn staged_toolchain_build_record_reports_commit() {
    use serde_json::json;
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let compiler = root.join("hirsel");
    fs::copy(hirsel_bin(), &compiler).unwrap();
    write_registration(
        &root.join("hirsel-core-toolchain.json"),
        json!([]),
        json!({}),
    );
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let digest = hirsel_distribution::Digest::of(&fs::read(&compiler).unwrap());
    fs::write(
        root.join("hirsel-build.json"),
        serde_json::to_vec(&json!({
            "version": "0.0.0-dev",
            "commit": commit,
            "hirsel_sha256": digest,
        }))
        .unwrap(),
    )
    .unwrap();

    let text = Command::new(&compiler).arg("version").output().unwrap();
    assert!(text.status.success(), "{}", stderr(&text));
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(
        stdout.contains(commit),
        "missing commit in version output: {stdout}"
    );
    assert!(!stdout.contains("commit unknown"), "{stdout}");

    let json_out = Command::new(&compiler)
        .args(["version", "--json"])
        .output()
        .unwrap();
    assert!(json_out.status.success(), "{}", stderr(&json_out));
    let parsed: serde_json::Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(parsed["result"]["commit"], commit);
}

#[test]
fn workspace_test_skips_testless_members_and_accepts_attached_jobs() {
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(
        root.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"iface\"])\n",
    )
    .unwrap();
    fs::create_dir(root.join("iface")).unwrap();
    fs::write(
        root.join("iface/hirsel.hcfg"),
        "pkg_v1.Package(name: \"local/iface\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n",
    )
    .unwrap();
    fs::write(
        root.join("iface/main.hirsel"),
        "pub fn one() -> u64 { 1u64 }\n",
    )
    .unwrap();

    // A workspace with only test-less members exits 0 cleanly and accepts `-j2`.
    let testless = Command::new(hirsel_bin())
        .current_dir(&root)
        .args(["test", ".", "--workspace", "-j2"])
        .output()
        .unwrap();
    assert!(
        testless.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&testless.stdout),
        stderr(&testless)
    );
    assert!(
        !String::from_utf8_lossy(&testless.stdout).contains("== iface"),
        "{}",
        String::from_utf8_lossy(&testless.stdout)
    );

    // With a tested member alongside `iface`, only `app` is dispatched (never `iface`).
    fs::write(
        root.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"iface\", \"app\"])\n",
    )
    .unwrap();
    fs::create_dir(root.join("app")).unwrap();
    fs::write(
        root.join("app/hirsel.hcfg"),
        "pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [], tests: Some(Tests(sources: [(\"app_test.hirsel\", \"app_test\")], root_limit: Some(16777216), grants: [], runs: [])))\n",
    )
    .unwrap();
    fs::write(
        root.join("app/main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();
    fs::write(
        root.join("app/app_test.hirsel"),
        "@test\nfn ok() -> Result[(), ()] { Ok(()) }\n",
    )
    .unwrap();

    let locked = Command::new(hirsel_bin())
        .current_dir(&root)
        .args(["lock", "."])
        .output()
        .unwrap();
    assert!(locked.status.success(), "{}", stderr(&locked));

    let tested = Command::new(hirsel_bin())
        .current_dir(&root)
        .args(["test", ".", "--workspace", "--backend", "eval", "-j2"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&tested.stdout);
    let err = stderr(&tested);
    assert!(stdout.contains("== app"), "stdout: {stdout}\nstderr: {err}");
    assert!(
        !stdout.contains("== iface"),
        "stdout: {stdout}\nstderr: {err}"
    );
    assert!(!err.contains("root_limit"), "stderr: {err}");
    assert!(!err.contains("unknown option"), "stderr: {err}");
}

#[test]
fn compiler_worker_skips_manager_home_lease_under_inaccessible_home() {
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().canonicalize().unwrap();
    let version = hirsel_core_driver::installation::version().unwrap();
    let tag = format!("v{version}");
    let target = hirsel_core_driver::host::HOST_TARGET.triple();
    let id = "12".repeat(16);
    let digest = "ab".repeat(32);
    let owned = prefix.join(".hirsel");
    let state = owned.join(".install");
    let generation = owned
        .join("toolchains")
        .join(&tag)
        .join(target)
        .join(&digest);
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&generation)
        .unwrap();
    fs::DirBuilder::new().mode(0o700).create(&state).unwrap();
    let installed = generation.join("hirsel");
    let source = hirsel_bin();
    fs::hard_link(&source, &installed)
        .or_else(|_| fs::copy(&source, &installed).map(|_| ()))
        .unwrap();
    fs::set_permissions(&installed, fs::Permissions::from_mode(0o700)).unwrap();

    let write = |path, value| {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        serde_json::to_writer(file, &value).unwrap();
    };
    write(state.join("owner.json"), json!({"v": 2, "install_id": id}));
    let key = hirsel_distribution::Digest::of(tag.as_bytes());
    write(
        state.join(format!("generation-{key}.json")),
        json!({
            "tag": tag, "archive": digest, "record": "32".repeat(32),
            "inventory": "34".repeat(32), "compiler_leases": true,
        }),
    );
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(state.join(format!("lease-{digest}")))
        .unwrap();
    let compiler_hash = hirsel_distribution::Digest::of(&fs::read(&source).unwrap());
    write(
        generation.join("hirsel-build.json"),
        json!({
            "version": version,
            "commit": "1".repeat(40),
            "hirsel_sha256": compiler_hash,
        }),
    );
    write(
        generation.join("install-receipt.json"),
        json!({
            "v": 1, "product": "hirsel", "install_id": id, "method": "standalone",
            "installed_by": "install.sh", "version": version, "target": target,
            "archive_sha256": digest, "prefix": owned,
            "path": {"policy": "no-modify", "status": "skipped"}
        }),
    );

    // Search-only manager home: the binary under toolchains/.../hirsel can still
    // be executed, while opening the manager home directory fails with EACCES
    // (mirroring Landlock confinement of Compiler-grant workers).
    struct RestoreMode(std::path::PathBuf);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
        }
    }
    fs::set_permissions(&owned, fs::Permissions::from_mode(0o100)).unwrap();
    let _restore = RestoreMode(owned.clone());

    // Normal top-level invocation must still enforce the generation lease.
    let top = Command::new(&installed)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        top.status.code(),
        Some(75),
        "top-level invocation must fail closed on inaccessible manager home: {}",
        stderr(&top)
    );
    assert!(
        stderr(&top).contains("open manager home"),
        "expected manager home error, got: {}",
        stderr(&top)
    );

    // Sandboxed Compiler-grant workers rely on the parent's active lease and
    // must not fail with EACCES trying to open the manager home at startup.
    for worker_arg in [
        "__check-library",
        "__read-source",
        "__compile-source-module",
        "__evaluate-guest",
        "__restore-publication-module",
        "__build-module",
    ] {
        let out = Command::new(&installed)
            .arg(worker_arg)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let err = stderr(&out);
        assert_ne!(
            out.status.code(),
            Some(75),
            "{worker_arg} failed generation lease under inaccessible manager home: {err}"
        );
        assert!(
            !err.contains("open manager home"),
            "{worker_arg} attempted to open manager home: {err}"
        );
    }
}
