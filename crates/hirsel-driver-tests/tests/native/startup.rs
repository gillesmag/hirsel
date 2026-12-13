use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, Driver, Meter, package};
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

    // Bug: the run stopped at the first missing grant, so each rebuild named one
    // more. Three kinds, the Secret read before the others: every one is named,
    // in parameter order.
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

    // Bug: run directly, a Compiler grant started and every compiler call then
    // failed with "compiler worker was not designated". LAUNCH (launcher
    // services): the run does not start, and names the grant; a designation
    // that is present but malformed has its own line.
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

    // LAUNCH (Place classes): run without the launcher's places service, a
    // `Places` or `Seed` grant does not start, and each is named; a carrier that
    // is present but malformed has its own line.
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

    // CAP-11: a `Telemetry` grant is a configuration grant like `Clock`. Bug: a
    // kind the launch loop does not hand to the entry, so a granted run does not
    // start or enters with no capability. Granted, main runs and its sink calls
    // return with no sink attached; not granted, it does not start.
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

    // DRV-4 1: a declared Secret whose source is absent blocks a serving start
    // with 103 before main, and the same image still enters main for Describe,
    // which reads no serving credential and stops at its first host call.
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

    // DRV-4 1: one named binding never satisfies an input twice. A
    // configuration that grants `key` twice (as a recorded recipe can) is
    // refused before launch and writes no image; one grant for it builds.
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

    // Only Linux exposes openat2 and allows its denial via seccomp.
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
    // MEM-19's logical task record and primary cause cell charge: 256 + 32.
    // These hand-derived boundary cases also prove that refusal is before main.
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
    // Bug: an argument that is not UTF-8 was reported as "host grants could
    // not be configured". PROG-3: its own line, numbered by its index in the
    // process argv (the program name is 0).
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

    // A recording opens its tape beneath the tape's directory, so the same
    // host refuses it by name before main, and writes no tape.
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
