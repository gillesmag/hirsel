/// A movable bundle's `InstalledExec` policy resolves beneath the directory that holds the
/// running image, wherever the bundle now lies and whatever the working directory, and the
/// owner spawns the bundled helper it names. Bug: a relative `Exec=FILE` resolved against
/// the launch cwd, so a moved bundle run from `/` did not start. Each escape, decoy and
/// changed helper refuses before main.
#[test]
fn installed_exec_moves_with_its_bundle() {
    use hirsel_core_net::exec::{HOST_TARGET, Request};
    use hirsel_pkg::exec_binding::{ExecBinding, PolicyBase};
    use hirsel_pkg::package_content::archive_digest;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let helper = std::fs::read("/bin/true").unwrap();
    let pin = hirsel_core_ids::hex::encode(&archive_digest(&helper));
    let policy = format!(
        "exec_v1.Policy(install: Some(Install(target: {HOST_TARGET:?}, files: [(\"bin/helper\", \"{pin}\")])), profiles: [(\"helper\", Profile(image: \"bin/helper\", sha256: \"{pin}\", argv0: \"helper\", args: [[]], env: [], dirs: [(\"bin\", \"bin\")], installed: true))])"
    );
    let app = "pub fn main(tool: Exec, out: Stdout) -> Result[(), Exit] waits {
        let l = Launch(
            program: \"helper\",
            args: list.new(),
            env: list.new(),
            dir: \"bin\",
            path: \"\",
            io: Streams(stdin: Discard, stdout: Discard, stderr: Discard),
        )
        let Spawned(take proc, _, _, _) = result.unwrap(exec.spawn(tool, l))
        let mut child = take proc
        match result.unwrap(exec.wait(mut child, Never)) {
            Exited(0) => result.unwrap(stdout.write(out, \"helper exited 0\\n\")),
            _ => result.unwrap(stdout.write(out, \"helper failed\\n\")),
        }
        let _ = take child
        Ok(())
    }";
    let mut check = source_request(app, dir.path());
    check.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(check, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = 1 << grant_kind("Stdout").unwrap();

    // Stage owner, policy and helper together, seal the policy digest there, then move the
    // bundle so the staging directory no longer exists.
    let mut bundle = |name: &str, file: &str, base: PolicyBase| {
        let staged = dir.path().join(format!("{name}.staged"));
        std::fs::create_dir_all(staged.join("bin")).unwrap();
        std::fs::write(staged.join("policy.hcfg"), &policy).unwrap();
        std::fs::write(staged.join("bin/helper"), &helper).unwrap();
        std::fs::set_permissions(
            staged.join("bin/helper"),
            std::fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        let sealed = Request::parse("policy.hcfg helper").unwrap();
        let digest = sealed.load_from(&staged).unwrap().digest;
        let binding = ExecBinding {
            request: Request::parse(&format!("{file} helper")).unwrap(),
            policy: Some(digest),
            base,
        };
        let approval = binding.argument();
        *exec_bindings(&mut options) = vec![binding];
        options.output = dir.path().join(format!("{name}.out"));
        let built = product.build(&entry, &options).unwrap();
        std::fs::copy(&built.executable, staged.join("app")).unwrap();
        let moved = dir.path().join(format!("{name}.moved"));
        std::fs::rename(&staged, &moved).unwrap();
        (moved, approval)
    };
    let run = |bundle: &(PathBuf, String), cwd: &Path| {
        Command::new(bundle.0.join("app"))
            .arg(&bundle.1)
            .current_dir(cwd)
            .output()
            .unwrap()
    };
    let refused = |output: &std::process::Output, reason: &str| {
        assert_eq!(output.status.code(), Some(103), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.starts_with("not started: ") && stderr.contains(reason),
            "{stderr}"
        );
    };

    // The working-directory grant cannot find a moved bundle's policy from `/`.
    let cwd = bundle("cwd", "policy.hcfg", PolicyBase::Cwd);
    refused(&run(&cwd, Path::new("/")), "(/policy.hcfg): could not read");

    let installed = bundle("installed", "policy.hcfg", PolicyBase::Installed);
    let output = run(&installed, Path::new("/"));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"helper exited 0\n");
    let approval = String::from_utf8_lossy(&output.stderr);
    let image = installed.0.canonicalize().unwrap().join("bin/helper");
    assert!(
        approval.starts_with(&format!(
            "exec: helper: image {}, sha256 {pin},",
            image.display()
        )),
        "{approval}"
    );
    // A cwd that holds a policy of the same name never stands in for the installation's.
    let decoy = dir.path().join("decoy");
    std::fs::create_dir(&decoy).unwrap();
    std::fs::write(decoy.join("policy.hcfg"), "not a policy").unwrap();
    let output = run(&installed, &decoy);
    assert_eq!(output.stdout, b"helper exited 0\n", "{output:?}");

    // A changed helper refuses: the installation is verified before any image is pinned.
    let moved_helper = installed.0.join("bin/helper");
    std::fs::set_permissions(&moved_helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&moved_helper, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&moved_helper, std::fs::Permissions::from_mode(0o555)).unwrap();
    refused(
        &run(&installed, Path::new("/")),
        "Exec install `bin/helper`: SHA-256 differs from the install record",
    );

    // The policy replaced by a link out of the installation.
    let linked = bundle("linked", "policy.hcfg", PolicyBase::Installed);
    let outside = dir.path().join("outside.hcfg");
    std::fs::rename(linked.0.join("policy.hcfg"), &outside).unwrap();
    symlink(&outside, linked.0.join("policy.hcfg")).unwrap();
    refused(
        &run(&linked, Path::new("/")),
        "could not read: leaves the installation through a symbolic link",
    );

    // A policy path naming `..` or an absolute path is refused before any open, even one
    // the grant parser would never write.
    for path in ["../outside.hcfg", "/tmp/policy.hcfg"] {
        assert!(
            ExecBinding::installed(Request::parse(&format!("{path} helper")).unwrap()).is_err()
        );
        let escaped = bundle(&path.replace('/', "_"), path, PolicyBase::Installed);
        refused(
            &run(&escaped, Path::new("/")),
            "could not read: is not a file path beneath the installation root",
        );
    }
}

/// Missing launch approval for an `InstalledExec` bundle refuses and points at
/// `--hirsel-exec=`, while an ordinary non-installed `Exec` grant still points at `--grant`.
#[test]
fn installed_exec_missing_approval_points_at_hirsel_exec() {
    use hirsel_core_net::exec::{HOST_TARGET, Request};
    use hirsel_pkg::exec_binding::{ExecBinding, PolicyBase};
    use hirsel_pkg::package_content::archive_digest;
    use std::os::unix::fs::PermissionsExt;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let helper = std::fs::read("/bin/true").unwrap();
    let pin = hirsel_core_ids::hex::encode(&archive_digest(&helper));
    let policy = format!(
        "exec_v1.Policy(install: Some(Install(target: {HOST_TARGET:?}, files: [(\"bin/helper\", \"{pin}\")])), profiles: [(\"helper\", Profile(image: \"bin/helper\", sha256: \"{pin}\", argv0: \"helper\", args: [[]], env: [], dirs: [(\"bin\", \"bin\")], installed: true))])"
    );
    let app = "pub fn main(tool: Exec) -> Result[(), Exit] waits {
        let _ = tool
        Ok(())
    }";
    let mut check = source_request(app, dir.path());
    check.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(check, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());

    let mut build = |name: &str, base: PolicyBase| {
        let staged = dir.path().join(format!("{name}.staged"));
        std::fs::create_dir_all(staged.join("bin")).unwrap();
        std::fs::write(staged.join("policy.hcfg"), &policy).unwrap();
        std::fs::write(staged.join("bin/helper"), &helper).unwrap();
        std::fs::set_permissions(
            staged.join("bin/helper"),
            std::fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        let request = Request::parse("policy.hcfg helper").unwrap();
        let digest = request.load_from(&staged).unwrap().digest;
        *exec_bindings(&mut options) = vec![ExecBinding {
            request,
            policy: Some(digest),
            base,
        }];
        options.output = dir.path().join(format!("{name}.out"));
        let built = product.build(&entry, &options).unwrap();
        let exe = staged.join("app");
        std::fs::copy(&built.executable, &exe).unwrap();
        exe
    };

    let installed = build("installed", PolicyBase::Installed);
    let output = Command::new(&installed).output().unwrap();
    assert_eq!(output.status.code(), Some(103), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "not started: not granted: Exec[helper]: pass --hirsel-exec='policy.hcfg helper'\n"
    );

    let cwd = build("cwd", PolicyBase::Cwd);
    let output = Command::new(&cwd).output().unwrap();
    assert_eq!(output.status.code(), Some(103), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "not started: not granted: Exec[helper]: pass --grant 'Exec=policy.hcfg helper'\n"
    );
}
