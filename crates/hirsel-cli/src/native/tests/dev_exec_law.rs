use super::super::{ALLOWANCE, Fixture, PUBLIC, place_starter};
use hirsel_core_ids::{hex, sha256::Sha256Writer};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

fn probe_binary() -> PathBuf {
    for candidate in ["/usr/bin/true", "/bin/true"] {
        let path = Path::new(candidate);
        if path.is_file() {
            return fs::canonicalize(path).unwrap();
        }
    }
    panic!("expected /usr/bin/true or /bin/true on test host");
}

fn sha256_file(path: &Path) -> String {
    let mut hash = Sha256Writer::default();
    std::io::copy(&mut File::open(path).unwrap(), &mut hash).unwrap();
    hex::encode(&hash.finish())
}

fn write_exec_policy(path: &Path, image: &Path, sha256: &str, argv0: &str, workdir: &Path) {
    let body = format!(
        "exec_v1.Policy(profiles: [(\"probe\", Profile(image: {:?}, sha256: {:?}, argv0: {:?}, args: [[]], env: [], dirs: [(\"work\", {:?})]))])\n",
        image.to_str().unwrap(),
        sha256,
        argv0,
        workdir.to_str().unwrap(),
    );
    fs::write(path, body).unwrap();
}

fn setup_deployed_exec_fixture() -> (Fixture, PathBuf, PathBuf, String) {
    let fixture = Fixture::new();
    let image = probe_binary();
    let sha256 = sha256_file(&image);
    let policy_path = fixture.law.path("profiles.hcfg");
    let workdir = fixture.law.dir.path().canonicalize().unwrap();
    write_exec_policy(&policy_path, &image, &sha256, "true", &workdir);

    let manifest = fs::read_to_string(fixture.law.path("runner/hirsel.hcfg")).unwrap();
    let entry = r#"Program(module: Some("runner"), function: Some("dev_fixture"),"#;
    assert!(manifest.contains(entry));
    fixture.law.write(
        "runner/hirsel.hcfg",
        manifest
            .replace(
                "program: Some(",
                "build: Some(Build(root_limit: Some(1610612736))),\n    deploy: Some(Deploy(places: [])),\n    program: Some(",
            )
            .replacen(
                entry,
                r#"Program(module: Some("runner"), function: Some("dev_fixture"),
                grants: Some([Dir("."), Clock, Random, Tasks, Process, Stderr, Telemetry,
                    Net(Listen(cidr: "127.0.0.1/32", first_port: 0, last_port: 65535)),
                    Exec(policy: "profiles.hcfg", profiles: ["probe"])]),"#,
                1,
            ),
    );

    let source_path = fixture.law.path("runner/dev_place.hirsel");
    let source = fs::read_to_string(&source_path).unwrap();
    let updated = source.replacen(
        "    trace_sink: Telemetry,\n) -> Result[(), Exit] waits {",
        "    trace_sink: Telemetry,\n    _exec: Exec,\n) -> Result[(), Exit] waits {",
        2,
    );
    assert_ne!(updated, source);
    fs::write(&source_path, updated).unwrap();
    (fixture, policy_path, image, sha256)
}

fn assert_describe_exit_103(result: Result<Vec<u8>, crate::describe::DescribeError>, label: &str) {
    match result {
        Err(crate::describe::DescribeError::FailedExit { status, .. }) => {
            assert_eq!(status.code(), Some(103), "{label}: {status:?}");
        }
        other => panic!("{label}: expected FailedExit(103), got {other:?}"),
    }
}

#[test]
fn deployed_place_with_exec_grant_describes_serves_in_dev_and_generates_sdk_ts() {
    let (fixture, policy_path, image, sha256) = setup_deployed_exec_fixture();
    let workdir = fixture.law.dir.path().canonicalize().unwrap();

    let refused_grant = place_starter::fixture_command_with_prefix(&fixture, "dev", &[])
        .args(["--grant", "Exec=profiles.hcfg probe"])
        .output()
        .unwrap();
    assert!(!refused_grant.status.success());
    let refused_stderr = String::from_utf8_lossy(&refused_grant.stderr);
    assert!(
        refused_stderr.contains("a deployed Place declares grants in Program"),
        "{refused_stderr}"
    );

    let built = fixture.law.path("runner-exec-bin");
    let build_output = Command::new(&fixture.compiler)
        .args([
            "build",
            "runner",
            "--set",
            &format!("place.n_place={}", fixture.allowance),
            "--backend",
            "cranelift",
            "--source-core",
            "--source-std",
            "--runtime",
        ])
        .arg(&fixture.runtime)
        .arg("--libraries")
        .arg(fixture.law.path("libraries"))
        .arg("--store")
        .arg(fixture.law.path("runner/.hirsel-dev/compiler"))
        .arg("-o")
        .arg(&built)
        .current_dir(&workdir)
        .env("XDG_CACHE_HOME", fixture.law.path("cache"))
        .env("XDG_STATE_HOME", fixture.law.path("cache/state"))
        .output()
        .unwrap();
    assert!(
        build_output.status.success(),
        "build failed:\n{}\n{}",
        String::from_utf8_lossy(&build_output.stdout),
        String::from_utf8_lossy(&build_output.stderr)
    );

    assert_describe_exit_103(
        crate::describe::describe_child_at(
            &built,
            ALLOWANCE,
            Duration::from_secs(10),
            Some(&workdir),
            &[],
        ),
        "missing exec approval",
    );
    assert_describe_exit_103(
        crate::describe::describe_child_at(
            &built,
            ALLOWANCE,
            Duration::from_secs(10),
            Some(&workdir),
            &["--hirsel-exec=profiles.hcfg wrong".into()],
        ),
        "mismatched exec profile",
    );

    let described = crate::describe::describe_child_at(
        &built,
        ALLOWANCE,
        Duration::from_secs(10),
        Some(&workdir),
        &["--hirsel-exec=profiles.hcfg probe".into()],
    )
    .expect("describe_child_at with matching Exec prefix must succeed");
    let parsed = hirsel_sdk::Describe::read(&described).unwrap();
    let manifest = hirsel_sdk::manifest_json(&parsed).unwrap();
    assert!(
        manifest.contains("\"name\":\"dev_fixture_read\""),
        "expected dev_fixture_read in Describe manifest:\n{manifest}"
    );

    write_exec_policy(&policy_path, &image, &sha256, "tampered", &workdir);
    assert_describe_exit_103(
        crate::describe::describe_child_at(
            &built,
            ALLOWANCE,
            Duration::from_secs(10),
            Some(&workdir),
            &["--hirsel-exec=profiles.hcfg probe".into()],
        ),
        "tampered exec policy digest",
    );
    write_exec_policy(&policy_path, &image, &sha256, "true", &workdir);

    let raw_sdk_out = fixture.law.path("raw-sdk-ts-out");
    let raw_sdk = Command::new(&fixture.compiler)
        .args(["sdk", "ts"])
        .arg(&built)
        .args(["-o"])
        .arg(&raw_sdk_out)
        .current_dir(&workdir)
        .output()
        .unwrap();
    assert!(!raw_sdk.status.success());
    let raw_sdk_err = String::from_utf8_lossy(&raw_sdk.stderr);
    assert!(
        raw_sdk_err.contains("103") || raw_sdk_err.contains("not granted: Exec"),
        "expected exit 103 refusal for raw binary sdk ts:\n{raw_sdk_err}"
    );
    assert!(!raw_sdk_out.exists());

    let sdk_out = fixture.law.path("sdk-ts-out");
    let sdk_output = Command::new(&fixture.compiler)
        .args([
            "sdk",
            "ts",
            "runner",
            "--set",
            &format!("place.n_place={}", fixture.allowance),
            "--backend",
            "cranelift",
            "--source-core",
            "--source-std",
            "--runtime",
        ])
        .arg(&fixture.runtime)
        .arg("--libraries")
        .arg(fixture.law.path("libraries"))
        .arg("--store")
        .arg(fixture.law.path("runner/.hirsel-dev/compiler"))
        .arg("-o")
        .arg(&sdk_out)
        .current_dir(&workdir)
        .env("XDG_CACHE_HOME", fixture.law.path("cache"))
        .env("XDG_STATE_HOME", fixture.law.path("cache/state"))
        .output()
        .unwrap();
    assert!(
        sdk_output.status.success(),
        "sdk ts failed:\n{}\n{}",
        String::from_utf8_lossy(&sdk_output.stdout),
        String::from_utf8_lossy(&sdk_output.stderr)
    );
    let generated_ts = fs::read_to_string(sdk_out.join("entries.js")).unwrap();
    assert!(
        generated_ts.contains("dev_fixture_read"),
        "expected dev_fixture_read in generated TS SDK:\n{generated_ts}"
    );

    let mut dev = fixture.dev("exec-program", &[]);
    dev.wait_for(PUBLIC);
    let stdout = fs::read_to_string(&dev.output).unwrap();
    let address = stdout
        .lines()
        .find_map(|line| line.strip_prefix(PUBLIC))
        .and_then(|rest| rest.strip_suffix(" place=runner"))
        .unwrap();

    let mut socket = TcpStream::connect(address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    write!(
        socket,
        "GET /hirsel/status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    let status: Value = serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(status["phase"], "ready");

    let help = Command::new(&fixture.compiler)
        .args([
            "call",
            "--url",
            &format!("ws://{address}/hirsel"),
            "--",
            "--help",
        ])
        .current_dir(&workdir)
        .output()
        .unwrap();
    assert!(
        help.status.success(),
        "{}",
        String::from_utf8_lossy(&help.stderr)
    );
    assert!(String::from_utf8_lossy(&help.stdout).contains("runner/dev_fixture_read"));
    let dev_log = dev.stop();
    assert!(dev_log.contains("activation 1,"), "{dev_log}");
    assert!(
        dev_log.contains("exec: probe: image "),
        "expected Exec approval record in dev log:\n{dev_log}"
    );
}
