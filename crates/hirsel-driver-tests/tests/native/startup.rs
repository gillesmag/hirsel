use crate::support::{native_options, source_request};
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{Driver, Meter, native::Backend, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::{assert_not_started, host_triple, record_runtime, test_cc};
use std::path::Path;
use std::process::Command;

fn startup_refusals(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let effects = dir.path().join("effects");
    std::fs::create_dir(&effects).unwrap();
    let mut options = native_options(backend, dir.path());
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let source = r#"pub fn main(files: Dir, output: Stdout) -> Result[(), Exit] waits {
        let f = result.unwrap(host.open(files, "effect", CreateNew));
        result.unwrap(host.close(take f));
        result.unwrap(stdout.write(output, "entered\n"));
        Ok(())
    }"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{}",
        serde_json::to_string(&(
            product.machine_diagnostics().unwrap(),
            product.machine_incomplete().unwrap()
        ))
        .unwrap()
    );

    for (missing, capability, hint, directories, grants) in [
        ("files", "Dir", "--dir PATH", vec![], 1 << 4),
        (
            "output",
            "Stdout",
            "--grant Stdout",
            vec![effects.display().to_string()],
            0,
        ),
    ] {
        options.directories = directories;
        options.grant_mask = grants;
        options.output = dir.path().join(format!("missing-{missing}"));
        let built = product.build(&entry, &options).unwrap();
        assert_not_started(
            &Command::new(built.executable).output().unwrap(),
            &format!(
                "not started: grant `{capability}` for parameter `{missing}` is not in the run's configuration; pass {hint}\n"
            ),
        );
        assert_eq!(std::fs::read_dir(&effects).unwrap().count(), 0);
    }

    let three = r#"pub fn main(files: Dir, key: Secret, output: Stdout) -> Result[(), Exit] waits {
        result.unwrap(stdout.write(output, "entered\n"));
        Ok(())
    }"#;
    let mut request = source_request(three, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let three = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(three.accepted());
    options.directories = vec![];
    options.grant_mask = 0;
    options.output = dir.path().join("missing-three");
    let built = three.build(&entry, &options).unwrap();
    assert_not_started(
        &Command::new(built.executable).output().unwrap(),
        "not started: grant `Dir` for parameter `files` is not in the run's configuration; pass --dir PATH\n\
         not started: grant `Secret` for parameter `key` is not in the run's configuration; for example, pass --grant 'Secret:key=env:APP_KEY verify'\n\
         not started: grant `Stdout` for parameter `output` is not in the run's configuration; pass --grant Stdout\n",
    );

    let compiler = r#"pub fn main(c: Compiler, output: Stdout) -> Result[(), Exit] waits {
        result.unwrap(stdout.write(output, "entered\n"))
        Ok(())
    }"#;
    let mut request = source_request(compiler, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let compiler = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(compiler.accepted());
    let kind = |name| 1 << hirsel_pkg::grant::kind(name).unwrap();
    options.grant_mask = kind("Compiler") | kind("Stdout");
    options.output = dir.path().join("no-compiler-worker");
    let built = compiler.build(&entry, &options).unwrap();
    let worker = hirsel_core_ids::launch::COMPILER_WORKER_ENV;
    let start = "; start it with `hirsel launcher run IMAGE`\n";
    assert_not_started(
        &Command::new(&built.executable)
            .env_remove(worker)
            .output()
            .unwrap(),
        &format!("not started: grant `c` needs the launcher's compiler worker{start}"),
    );
    assert_not_started(
        &Command::new(&built.executable)
            .env(worker, "relative/hirsel")
            .output()
            .unwrap(),
        &format!(
            "not started: the launcher's compiler worker is malformed: \
             HIRSEL_LAUNCH_COMPILER is not an absolute path{start}"
        ),
    );

    let places = r#"pub fn main(hub: places.Places, seed: places.Seed, output: Stdout) -> Result[(), Exit] waits {
        result.unwrap(stdout.write(output, "entered\n"))
        Ok(())
    }"#;
    let mut request = source_request(places, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let places = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(places.accepted());
    options.grant_mask = kind("Places") | kind("Seed") | kind("Stdout");
    options.output = dir.path().join("no-places-service");
    let built = places.build(&entry, &options).unwrap();
    let carrier = hirsel_core_ids::launch::PLACES_ENV;
    let host = "; run it under a platform host, hirsel dev or hirsel test\n";
    assert_not_started(
        &Command::new(&built.executable)
            .env_remove(carrier)
            .output()
            .unwrap(),
        &format!(
            "not started: grant `hub` needs the launcher's places service{host}\
             not started: grant `seed` needs the launcher's places service{host}"
        ),
    );
    assert_not_started(
        &Command::new(&built.executable)
            .env(carrier, "abc")
            .output()
            .unwrap(),
        &format!(
            "not started: the launcher's places service is malformed: \
             HIRSEL_PLACES is not a descriptor number{host}"
        ),
    );

    let telemetry = r#"pub fn main(t: Telemetry, output: Stdout) -> Result[(), Exit] waits {
        telemetry.emit(t, telemetry.Name(id: 1), 7u64)
        telemetry.add(t, telemetry.Cell(index: 0), 1)
        result.unwrap(stdout.write(output, "entered\n"))
        Ok(())
    }"#;
    let mut request = source_request(telemetry, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let telemetry = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(telemetry.accepted());
    options.grant_mask = kind("Telemetry") | kind("Stdout");
    options.output = dir.path().join("telemetry-granted");
    let built = telemetry.build(&entry, &options).unwrap();
    let output = Command::new(&built.executable).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"entered\n");
    options.grant_mask = kind("Stdout");
    options.output = dir.path().join("telemetry-missing");
    let built = telemetry.build(&entry, &options).unwrap();
    assert_not_started(
        &Command::new(built.executable).output().unwrap(),
        "not started: grant `Telemetry` for parameter `t` is not in the run's configuration; pass --grant Telemetry\n",
    );

    let serving = r#"pub fn main(key: Secret, output: Stdout) -> Result[(), Exit] waits {
        result.unwrap(stdout.write(output, "entered\n"))
        Ok(())
    }"#;
    let mut request = source_request(serving, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let serving = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(serving.accepted());
    let absent = "HIRSEL_ABSENT_SERVING_KEY";
    options.grant_mask = kind("Stdout");
    options.secret_grants =
        vec![hirsel_core_net::SecretGrant::new("key", &format!("env:{absent}"), "verify").unwrap()];
    options.output = dir.path().join("secret-absent");
    let built = serving.build(&entry, &options).unwrap();
    assert_not_started(
        &Command::new(&built.executable)
            .env_remove(absent)
            .output()
            .unwrap(),
        &format!(
            "not started: grant `key` [secret] source environment variable `{absent}` is not set\n"
        ),
    );
    let described = Command::new(&built.executable)
        .args(["--hirsel-describe", "--hirsel-n-place=1"])
        .env_remove(absent)
        .output()
        .unwrap();
    assert_eq!(described.status.code(), Some(102), "{described:?}");
    assert_eq!(described.stderr, b"run stop: DescribeCapability\n");
    assert!(described.stdout.is_empty());

    let source = |n| format!("env:HIRSEL_DUPLICATE_KEY_{n}");
    let grant = |n| hirsel_core_net::SecretGrant::new("key", &source(n), "verify").unwrap();
    options.secret_grants = vec![grant(1), grant(2)];
    options.output = dir.path().join("secret-twice");
    let refused = serving.build(&entry, &options).err().map(|e| e.to_string());
    assert_eq!(
        refused.as_deref(),
        Some("entry: Secret grants must name distinct Secret parameters")
    );
    assert!(!options.output.exists());
    options.secret_grants = vec![grant(1)];
    options.output = dir.path().join("secret-once");
    serving.build(&entry, &options).unwrap();
    options.secret_grants.clear();

    let host_target = hirsel_core_layout::Target::from_triple(host_triple()).unwrap();
    let launcher = match host_target.os() {
        hirsel_core_layout::Os::Linux => {
            let launcher_source = dir.path().join("host.c");
            let launcher = dir.path().join("host");
            std::fs::write(&launcher_source, include_str!("deny_openat2.c")).unwrap();
            let compiled = Command::new(test_cc())
                .args(["-std=c11", "-O0"])
                .arg(&launcher_source)
                .arg("-o")
                .arg(&launcher)
                .output()
                .unwrap();
            assert!(
                compiled.status.success(),
                "{}",
                String::from_utf8_lossy(&compiled.stderr)
            );
            options.output = dir.path().join("unavailable-dir");
            options.directories = vec![effects.display().to_string()];
            options.grant_mask = 1 << 4;
            let built = product.build(&entry, &options).unwrap();
            assert_not_started(
                &Command::new(&launcher)
                    .arg(built.executable)
                    .output()
                    .unwrap(),
                "not started: Dir requires openat2 (Linux 5.6 or later, permitted by the sandbox)\n",
            );
            assert_eq!(std::fs::read_dir(&effects).unwrap().count(), 0);
            Some(launcher)
        }
        hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => None,
    };

    let source = r#"pub fn main(output: Stdout) -> Result[(), Exit] waits {
        result.unwrap(stdout.write(output, "entered\n"));
        Ok(())
    }"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted());
    options.directories.clear();
    options.grant_mask = 1 << 4;
    for limit in [0, 287] {
        options.root_limit = limit;
        options.output = dir.path().join(format!("limit-{limit}"));
        let built = product.build(&entry, &options).unwrap();
        assert_not_started(
            &Command::new(built.executable).output().unwrap(),
            "not started: the root limit is below main's startup charge of 288 bytes\n",
        );
    }
    options.root_limit = 288;
    options.output = dir.path().join("no-dir");
    let built = product.build(&entry, &options).unwrap();
    let output = match &launcher {
        Some(launcher) => Command::new(launcher).arg(&built.executable).output(),
        None => Command::new(&built.executable).output(),
    }
    .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"entered\n");
    assert!(output.stderr.is_empty());
    assert_eq!(std::fs::read_dir(&effects).unwrap().count(), 0);
    use std::os::unix::ffi::OsStrExt;
    assert_not_started(
        &Command::new(&built.executable)
            .args([
                std::ffi::OsStr::new("ok"),
                std::ffi::OsStr::from_bytes(b"\xff"),
            ])
            .output()
            .unwrap(),
        "not started: argument 2 is not valid UTF-8\n",
    );

    if let Some(launcher) = launcher {
        options.runtime = record_runtime(&root);
        options.recording = true;
        options.output = dir.path().join("no-dir-recorded");
        let built = product.build(&entry, &options).unwrap();
        let tape = effects.join("run.tape");
        assert_not_started(
            &Command::new(launcher)
                .arg(built.executable)
                .env("HIRSEL_RECORD", &tape)
                .output()
                .unwrap(),
            "tape: the tape directory requires openat2 (Linux 5.6 or later, permitted by the sandbox)\n",
        );
        assert_eq!(std::fs::read_dir(effects).unwrap().count(), 0);
    }
}
fn installed_dir_moves_with_its_image(backend: Backend) {
    use hirsel_core_ids::launch::{INSTALLED_DIR_MARKER, READ_ONLY_DIR_PREFIX, installed_dir_slot};
    use std::os::unix::fs::symlink;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut options = native_options(backend, dir.path());
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let source = r#"pub fn main(assets: Dir, output: Stdout) -> Result[(), Exit] waits {
        let mut file = result.unwrap(host.open(assets, "a.txt", Read))
        let mut data: Bytes = list.with_capacity(64)
        let _ = result.unwrap(host.read(mut file, mut data))
        result.unwrap(host.close(take file))
        result.unwrap(stdout.write_bytes(output, data))
        Ok(())
    }"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted());
    options.grant_mask = 1 << hirsel_pkg::grant::kind("Stdout").unwrap();
    let mut bundle = |name: &str, slot: String| {
        options.directories = vec![slot];
        options.output = dir.path().join(format!("{name}.out"));
        let built = product.build(&entry, &options).unwrap();
        let staged = dir.path().join(format!("{name}.staged"));
        std::fs::create_dir_all(staged.join("assets")).unwrap();
        std::fs::copy(&built.executable, staged.join("app")).unwrap();
        std::fs::write(staged.join("assets/a.txt"), format!("{name} asset\n")).unwrap();
        let moved = dir.path().join(format!("{name}.moved"));
        std::fs::rename(&staged, &moved).unwrap();
        moved
    };
    let run = |image: &Path| Command::new(image).current_dir("/").output().unwrap();

    let moved = bundle("installed", installed_dir_slot("assets").unwrap());
    let output = run(&moved.join("app"));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"installed asset\n");
    let elsewhere = dir.path().join("bin");
    std::fs::create_dir(&elsewhere).unwrap();
    symlink(moved.join("app"), elsewhere.join("app")).unwrap();
    std::fs::create_dir(elsewhere.join("assets")).unwrap();
    std::fs::write(elsewhere.join("assets/a.txt"), "beside the link\n").unwrap();
    let output = run(&elsewhere.join("app"));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"installed asset\n");

    let refusal = |path: &str, reason: &str| {
        format!(
            "not started: installed directory grant `{path}` ({}): {reason}\n",
            moved.join(path).display()
        )
    };
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("a.txt"), "outside\n").unwrap();
    std::fs::rename(moved.join("assets"), moved.join("kept")).unwrap();
    symlink(&outside, moved.join("assets")).unwrap();
    assert_not_started(
        &run(&moved.join("app")),
        &refusal("assets", "leaves the installation through a symbolic link"),
    );
    std::fs::remove_file(moved.join("assets")).unwrap();
    assert_not_started(
        &run(&moved.join("app")),
        &refusal(
            "assets",
            "directory does not exist beneath the installation root",
        ),
    );
    let output = Command::new(moved.join("app"))
        .current_dir(&elsewhere)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(103), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");

    for (name, path, reason) in [
        (
            "parent",
            "../outside",
            "leaves the installation through `.` or `..`",
        ),
        (
            "absolute",
            "/tmp",
            "is absolute; an installed path is relative to the installation root",
        ),
    ] {
        assert!(installed_dir_slot(path).is_err());
        let moved = bundle(
            name,
            format!("{READ_ONLY_DIR_PREFIX}{INSTALLED_DIR_MARKER}{path}"),
        );
        let shown = match path.strip_prefix('/') {
            Some(_) => format!("`{path}`"),
            None => format!("`{path}` (/{path})"),
        };
        assert_not_started(
            &run(&moved.join("app")),
            &format!("not started: installed directory grant {shown}: {reason}\n"),
        );
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn installed_dir_moves_with_its_image_cranelift() {
    installed_dir_moves_with_its_image(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn prog3_startup_refusals_cranelift() {
    startup_refusals(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn prog3_startup_refusals_llvm() {
    startup_refusals(Backend::Llvm);
}
