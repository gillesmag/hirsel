use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

#[path = "sealed_backup_laws.rs"]
mod backup_delivery;

const FIRST: &[u8] = b"9172 synthetic private fixture, version one";
const SECOND: &[u8] = b"9172 synthetic private fixture, version two";

fn assert_no_plaintext(bytes: &[u8]) {
    for marker in [FIRST, SECOND] {
        assert!(
            !bytes.windows(marker.len()).any(|part| part == marker),
            "cleartext escaped"
        );
    }
}
fn check_files(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            check_files(&path);
        } else {
            assert_no_plaintext(&std::fs::read(path).unwrap());
        }
    }
}

fn invoke(host: &Path, state: &Path, args: &[&str], input: &[u8]) -> Output {
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let mut command = Command::new(binary);
    command.arg("secret").args(args);
    if !matches!(args[0], "encrypt" | "recovery-public") {
        command.arg("--state").arg(state);
    }
    let mut child = command
        .env("XDG_CONFIG_HOME", host)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input);
    let output = child.wait_with_output().unwrap();
    assert_no_plaintext(&output.stdout);
    assert_no_plaintext(&output.stderr);
    output
}

#[test]
fn sealed_rotation_and_host_recovery() {
    if let Some(state) = std::env::var_os("HIRSEL_TEST_SEALED_STATE") {
        if std::env::var_os("HIRSEL_TEST_SEALED_RECEIVE").is_some() {
            check_rights(
                Path::new(&state),
                &std::env::var("HIRSEL_TEST_SEALED_PHASE").unwrap(),
            );
        } else {
            send_rights(Path::new(&state));
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("host-a");
    let b = dir.path().join("host-b");
    let state = dir.path().join("state");
    let run = |host: &Path, args: &[&str], input: &[u8]| {
        let out = invoke(host, &state, args, input);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let recovery = [0x67; 32];
    let recipient = run(&a, &["recovery-public"], &recovery);
    let status = run(&a, &["init", "--recovery-recipient", recipient.trim()], b"");
    let public = status
        .split_whitespace()
        .find_map(|s| s.strip_prefix("recipient="))
        .unwrap();
    let other = dir.path().join("other");
    let other_status = invoke(
        &b,
        &other,
        &["init", "--recovery-recipient", recipient.trim()],
        b"",
    );
    assert!(
        other_status.status.success(),
        "{}",
        String::from_utf8_lossy(&other_status.stderr)
    );
    let other_status = String::from_utf8(other_status.stdout).unwrap();
    let other_public = other_status
        .split_whitespace()
        .find_map(|s| s.strip_prefix("recipient="))
        .unwrap();
    assert_ne!(other_public, public);
    let marker = FIRST;
    run(&a, &["set", "api"], marker);
    let active = state.join("sealed/values/api");
    let first = std::fs::read(&active).unwrap();
    assert!(!first.windows(marker.len()).any(|bytes| bytes == marker));
    assert!(
        !invoke(&a, &state, &["set", "api"], b"collision")
            .status
            .success()
    );
    assert_eq!(std::fs::read(&active).unwrap(), first);
    let second = SECOND;
    run(&a, &["rotate", "api"], second);
    let rotated = std::fs::read(&active).unwrap();
    assert_ne!(rotated, first);
    let response = invoke(&b, &other, &["set", "api", "--encrypted"], &first);
    assert!(!response.status.success());
    assert!(String::from_utf8_lossy(&response.stderr).contains("HostSealRefused"));
    assert!(!other.join("sealed/values/api").exists());
    let for_third = run(
        &a,
        &["encrypt", "api", "--recipient", public, "--generation", "3"],
        marker,
    );
    assert!(
        !invoke(
            &a,
            &state,
            &["rotate", "wrong", "--encrypted"],
            for_third.as_bytes()
        )
        .status
        .success()
    );
    let for_other_name = run(
        &a,
        &[
            "encrypt",
            "another",
            "--recipient",
            public,
            "--generation",
            "3",
        ],
        marker,
    );
    let refused = invoke(
        &a,
        &state,
        &["rotate", "api", "--encrypted"],
        for_other_name.as_bytes(),
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("HostSealRefused"));
    assert_eq!(std::fs::read(&active).unwrap(), rotated);
    let mut damaged = for_third.clone().into_bytes();
    let at = damaged
        .iter()
        .rposition(|b| b.is_ascii_alphabetic())
        .unwrap();
    damaged[at] = if damaged[at] == b'a' { b'b' } else { b'a' };
    assert!(
        !invoke(&a, &state, &["rotate", "api", "--encrypted"], &damaged)
            .status
            .success()
    );
    assert_eq!(std::fs::read(&active).unwrap(), rotated);
    run(&a, &["rotate", "api", "--encrypted"], for_third.as_bytes());
    assert_eq!(
        std::fs::read_dir(active.parent().unwrap()).unwrap().count(),
        1
    );
    assert!(invoke(&b, &other, &["set", "api"], marker).status.success());
    for generation in ["4", "7"] {
        let name = format!("edge.{generation}");
        for (host, target, recipient) in [(&a, &state, public), (&b, &other, other_public)] {
            let blob = run(&a, &["edge-key", generation, "--recipient", recipient], b"");
            assert!(
                invoke(
                    host,
                    target,
                    &["set", &name, "--encrypted"],
                    blob.as_bytes()
                )
                .status
                .success()
            );
        }
    }
    rights_on_host(&a, &state, "issue");
    rights_on_host(&b, &other, "read");
    let generation_four = run(
        &a,
        &["encrypt", "api", "--recipient", public, "--generation", "4"],
        marker,
    );
    let race = || {
        invoke(
            &a,
            &state,
            &["rotate", "api", "--encrypted"],
            generation_four.as_bytes(),
        )
    };
    let (left, right) = std::thread::scope(|scope| {
        let left = scope.spawn(race);
        let right = race();
        (left.join().unwrap(), right)
    });
    let (installed, refused) = if left.status.success() {
        (left, right)
    } else {
        (right, left)
    };
    assert!(installed.status.success());
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("HostSealRefused"));
    let foreign = invoke(&b, &state, &["status"], b"");
    assert!(!foreign.status.success());
    assert!(String::from_utf8_lossy(&foreign.stderr).contains("HostSealRefused"));
    assert!(
        !invoke(&b, &state, &["recover"], &[0x68; 32])
            .status
            .success()
    );
    run(&b, &["recover"], &recovery);
    run(&b, &["status"], b"");
    assert!(!invoke(&a, &state, &["status"], b"").status.success());
    rights_on_host(&b, &state, "read");
    run(&b, &["rotate", "api"], marker);
    check_files(dir.path());
}

fn rights_on_host(host: &Path, state: &Path, phase: &str) {
    let mut child = hirsel_test_platform::process::command();
    child
        .env("HIRSEL_TEST_SEALED_STATE", state)
        .env("HIRSEL_TEST_SEALED_PHASE", phase)
        .env("XDG_CONFIG_HOME", host);
    hirsel_test_platform::process::run_exactly(
        child,
        "sealed_laws::sealed_rotation_and_host_recovery",
    );
}

fn send_rights(state: &Path) {
    let mut child = hirsel_test_platform::process::command();
    child.env("HIRSEL_TEST_SEALED_RECEIVE", "1");
    // A non-sealed Secret precedes the sealed one. The index comes from the
    // admitted recipe, with independent ordinal spaces for Secret and Cred.
    use hirsel_core_ids::launch::GrantKind;
    use hirsel_core_ir::release_recipe::GrantBinding;
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    let entries = ["env:UNUSED", "sealed:api"]
        .into_iter()
        .enumerate()
        .map(|(index, source)| GrantBinding {
            ordinal: index as u32,
            kind: GrantKind::Secret,
            values: vec![source.into(), "mac".into()],
            archive: None,
            policy: None,
        })
        .collect::<Vec<_>>();
    let mut slots = Vec::new();
    crate::launcher::write_test_entry_rights(&entries, state, &mut child, &mut slots);
    // SAFETY: only async-signal-safe descriptor operations run before exec.
    unsafe {
        child.pre_exec(move || {
            for (source, target) in &slots {
                if libc::dup2(source.as_raw_fd(), *target) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    hirsel_test_platform::process::run_exactly(
        child,
        "sealed_laws::sealed_rotation_and_host_recovery",
    );
}

fn check_rights(state: &Path, phase: &str) {
    use crate::launch_settings::{Edge, edge_start};
    use hirsel_core_net::{
        SecretPolicy, key_wrap,
        secret_rights::{EDGE_KEK, ENTRY_SECRET, label, pipe},
    };
    use hirsel_rt_host::secret::rights::receive;

    // The launcher installs the pipe at the designated slot. Startup takes the
    // owned descriptor; the application cannot reopen a store from the right.
    let designation = std::env::var(hirsel_core_net::secret_rights::SECRET_RIGHTS_ENV).unwrap();
    // SAFETY: getppid has no precondition.
    assert_eq!(
        designation,
        hirsel_core_net::secret_rights::designation(unsafe { libc::getppid() }, 3)
    );
    let fd = hirsel_rt_host::entry::take_inherited(3).unwrap();
    let received = receive(fd).unwrap();
    let [(at, secret)] = received.as_slice() else {
        panic!("one sealed entry")
    };
    assert_eq!(*at, label(ENTRY_SECRET, 1));
    assert!(secret.origin.opaque());
    assert_eq!(secret.policy, SecretPolicy::parse("mac").unwrap());
    assert_eq!(
        secret.bytes.as_ref().unwrap().as_slice(),
        b"9172 synthetic private fixture, version one"
    );
    let edge = Edge { kek: vec![4, 7] };
    let (rights, _) = edge_start(&edge, None, state).unwrap();
    let (fd, writer) = pipe().unwrap();
    std::fs::File::from(writer)
        .write_all(&hirsel_core_net::secret_rights::encode(&rights).unwrap())
        .unwrap();
    let received = receive(fd).unwrap();
    assert_eq!(received.len(), 2);
    let keys: Vec<_> = received
        .iter()
        .zip([4, 7])
        .map(|((at, secret), generation)| {
            assert_eq!(*at, label(EDGE_KEK, generation));
            assert!(secret.origin.opaque());
            assert_eq!(secret.policy, SecretPolicy::parse("wrap").unwrap());
            secret.bytes.as_ref().unwrap().as_slice()
        })
        .collect();
    let fixture = state.parent().unwrap().join("wrapped-certificate");
    let policy = "tls_serve sign(p256)";
    let material = b"synthetic certificate private key";
    if phase == "issue" {
        std::fs::write(
            &fixture,
            key_wrap::wrap_with_salt(keys[0], policy, material, false, key_wrap::salt()).unwrap(),
        )
        .unwrap();
    }
    let previous = std::fs::read(&fixture).unwrap();
    let mut plain = Vec::new();
    assert!(key_wrap::unwrap_into(keys[1], &previous, &mut plain).is_err());
    assert_eq!(
        key_wrap::unwrap_into(keys[0], &previous, &mut plain).unwrap(),
        policy
    );
    assert_eq!(plain, material);
    let next = key_wrap::wrap_with_salt(keys[1], policy, &plain, false, key_wrap::salt()).unwrap();
    assert!(key_wrap::unwrap_into(keys[0], &next, &mut plain).is_err());
    assert_eq!(
        key_wrap::unwrap_into(keys[1], &next, &mut plain).unwrap(),
        policy
    );
    assert_eq!(plain, material);
}

#[test]
fn secret_status_manifest_reconciliation() {
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let temp = crate::operator_cli::test_root::operator_test_root();
    let root = temp.path().to_owned();

    let host = root.join("host");
    fs::create_dir_all(&host).unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o700)).unwrap();
    let state = root.join("state");

    let run_ok = |args: &[&str], input: &[u8]| -> String {
        let out = invoke(&host, &state, args, input);
        assert!(
            out.status.success(),
            "{:?} failed ({:?}): {}\n{}",
            args,
            out.status.code(),
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8(out.stdout).unwrap()
    };

    let recovery = [0x42; 32];
    let recovery_pub = run_ok(&["recovery-public"], &recovery);
    let init_out = run_ok(&["init", "--recovery-recipient", recovery_pub.trim()], b"");
    let host_recipient = init_out
        .split_whitespace()
        .find_map(|s| s.strip_prefix("recipient="))
        .unwrap()
        .to_owned();

    // Install an edge key and a host-reserved fleet credential; neither should show up as stale.
    let edge_blob = run_ok(&["edge-key", "4", "--recipient", &host_recipient], b"");
    run_ok(&["set", "edge.4", "--encrypted"], edge_blob.as_bytes());
    run_ok(&["set", "fleet_bucket"], FIRST);

    // Prepare both a directory manifest (hirsel.hcfg) and a direct *.hcfg manifest file.
    let recipe = "b".repeat(64);
    let manifest_text = format!(
        r#"pkg_v1.Stack(
    members: [
        ("web", StackMember(
            role: Root,
            recipe: Some("{recipe}"),
            package: Package(
                name: "local/web",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [],
                program: Some(Program(grants: Some([
                    Clock,
                    Secret(parameter: "api", source: Sealed("api_token"), policy: "mac"),
                    Secret(parameter: "signing", source: Sealed("signing_key"), policy: "kdf"),
                    Secret(parameter: "env_only", source: Environment("IGNORED_ENV"), policy: "mac"),
                ]))),
                deploy: Some(Deploy(
                    places: [],
                )),
            ),
        )),
        ("worker", StackMember(
            role: Root,
            recipe: Some("{recipe}"),
            package: Package(
                name: "local/worker",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [],
                program: Some(Program(grants: Some([
                    Secret(parameter: "api", source: Sealed("api_token"), policy: "mac"),
                ]))),
                deploy: Some(Deploy(
                    places: [],
                )),
            ),
        )),
    ],
)"#
    );
    let stack_dir = root.join("deploy-dir");
    fs::create_dir_all(&stack_dir).unwrap();
    fs::write(stack_dir.join("hirsel.hcfg"), &manifest_text).unwrap();
    let direct_manifest = root.join("deploy.hcfg");
    fs::write(&direct_manifest, &manifest_text).unwrap();

    // 1. Only api_token installed -> api_token present, signing_key missing -> exit 1.
    run_ok(&["set", "api_token"], FIRST);
    let missing_out = invoke(
        &host,
        &state,
        &["status", "--manifest", stack_dir.to_str().unwrap()],
        b"",
    );
    assert_eq!(missing_out.status.code(), Some(1));
    let missing_text = String::from_utf8(missing_out.stdout).unwrap();
    assert!(
        missing_text.contains("api_token") && missing_text.contains("present"),
        "{missing_text}"
    );
    assert!(
        missing_text.contains("signing_key") && missing_text.contains("missing"),
        "{missing_text}"
    );
    assert!(!missing_text.contains("edge.4"), "{missing_text}");
    assert!(!missing_text.contains("fleet_bucket"), "{missing_text}");

    let missing_json_out = invoke(
        &host,
        &state,
        &[
            "status",
            "--manifest",
            direct_manifest.to_str().unwrap(),
            "--json",
        ],
        b"",
    );
    assert_eq!(missing_json_out.status.code(), Some(1));
    let missing_env: Value = serde_json::from_slice(&missing_json_out.stdout).unwrap();
    assert_eq!(missing_env["v"], 2);
    assert_eq!(missing_env["exit"], 1);
    assert_eq!(missing_env["error"]["code"], "credentials_required");
    let missing_doc = &missing_env["result"];
    assert_eq!(missing_doc["summary"]["present"], 1);
    assert_eq!(missing_doc["summary"]["missing"], 1);
    assert_eq!(missing_doc["summary"]["stale"], 0);
    assert_eq!(missing_doc["bindings"][0]["name"], "api_token");
    assert_eq!(missing_doc["bindings"][0]["status"], "present");
    assert_eq!(missing_doc["bindings"][0]["generation"], 1);
    assert_eq!(
        missing_doc["bindings"][0]["members"],
        serde_json::json!(["web", "worker"])
    );
    assert_eq!(missing_doc["bindings"][1]["name"], "signing_key");
    assert_eq!(missing_doc["bindings"][1]["status"], "missing");
    assert_eq!(missing_doc["bindings"][1]["generation"], Value::Null);

    // 2. Install signing_key (and rotate api_token to generation 2) -> all present -> exit 0
    //    for both directory and direct .hcfg manifest paths.
    run_ok(&["set", "signing_key"], SECOND);
    run_ok(&["rotate", "api_token"], SECOND);
    for target in [
        stack_dir.to_str().unwrap(),
        direct_manifest.to_str().unwrap(),
    ] {
        let ok_json = run_ok(&["status", "--manifest", target, "--json"], b"");
        let env: Value = serde_json::from_str(&ok_json).unwrap();
        assert_eq!(env["exit"], 0, "{target}: {env}");
        let doc = &env["result"];
        assert_eq!(doc["summary"]["present"], 2, "{target}: {doc}");
        assert_eq!(doc["summary"]["missing"], 0, "{target}: {doc}");
        assert_eq!(doc["summary"]["stale"], 0, "{target}: {doc}");
        assert_eq!(doc["bindings"][0]["generation"], 2);
        assert_eq!(doc["bindings"][1]["generation"], 1);
    }

    // 3. Extra unused host secret -> reported as stale, exit 0 since all required are present.
    run_ok(&["set", "unused_legacy"], FIRST);
    let stale_text = run_ok(
        &["status", "--manifest", direct_manifest.to_str().unwrap()],
        b"",
    );
    assert!(
        stale_text.contains("unused_legacy") && stale_text.contains("stale"),
        "{stale_text}"
    );
    let stale_json = run_ok(
        &[
            "status",
            "--manifest",
            direct_manifest.to_str().unwrap(),
            "--json",
        ],
        b"",
    );
    let stale_env: Value = serde_json::from_str(&stale_json).unwrap();
    assert_eq!(stale_env["exit"], 0);
    let stale_doc = &stale_env["result"];
    assert_eq!(stale_doc["summary"]["present"], 2);
    assert_eq!(stale_doc["summary"]["missing"], 0);
    assert_eq!(stale_doc["summary"]["stale"], 1);
    assert_eq!(stale_doc["bindings"][2]["name"], "unused_legacy");
    assert_eq!(stale_doc["bindings"][2]["status"], "stale");
    assert_eq!(stale_doc["bindings"][2]["generation"], 1);
    assert_eq!(stale_doc["bindings"][2]["members"], serde_json::json!([]));

    // 4. Works via --context NAME (pinned local operator context) without --state.
    let hirsel_cfg = host.join("hirsel");
    fs::create_dir_all(&hirsel_cfg).unwrap();
    fs::set_permissions(&hirsel_cfg, fs::Permissions::from_mode(0o700)).unwrap();
    let contexts_path = hirsel_cfg.join("contexts.json");
    fs::write(
        &contexts_path,
        serde_json::json!({
            "active": "local-test",
            "entries": {
                "local-test": {
                    "kind": "local",
                    "state": state,
                    "authority": "0102030405060708090a0b0c0d0e0f10",
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::set_permissions(&contexts_path, fs::Permissions::from_mode(0o600)).unwrap();
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let ctx_out = Command::new(&binary)
        .env("XDG_CONFIG_HOME", &host)
        .args([
            "secret",
            "status",
            "--context",
            "local-test",
            "--manifest",
            direct_manifest.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_no_plaintext(&ctx_out.stdout);
    assert_no_plaintext(&ctx_out.stderr);
    assert_eq!(
        ctx_out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ctx_out.stderr)
    );
    let ctx_env: Value = serde_json::from_slice(&ctx_out.stdout).unwrap();
    assert_eq!(ctx_env["exit"], 0);
    let ctx_doc = &ctx_env["result"];
    assert_eq!(ctx_doc["summary"]["present"], 2);
    assert_eq!(ctx_doc["summary"]["stale"], 1);

    // 5. Standalone pkg_v1.Package manifest (direct .hcfg) and missing manifest path.
    let standalone_manifest = root.join("standalone.hcfg");
    fs::write(
        &standalone_manifest,
        r#"pkg_v1.Package(
    name: "local/solo",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
    program: Some(Program(grants: Some([
        Secret(parameter: "api", source: Sealed("api_token"), policy: "mac"),
    ]))),
    deploy: Some(Deploy(places: [])),
)"#,
    )
    .unwrap();
    let solo_json = run_ok(
        &[
            "status",
            "--manifest",
            standalone_manifest.to_str().unwrap(),
            "--json",
        ],
        b"",
    );
    let solo_env: Value = serde_json::from_str(&solo_json).unwrap();
    assert_eq!(solo_env["exit"], 0);
    let solo_doc = &solo_env["result"];
    assert_eq!(solo_doc["summary"]["present"], 1);
    assert_eq!(solo_doc["summary"]["missing"], 0);
    assert_eq!(solo_doc["summary"]["stale"], 2);

    // 6. Plain `secret status --json` without --manifest reports host seal + installed names/generations.
    let host_json = run_ok(&["status", "--json"], b"");
    let host_env: Value = serde_json::from_str(&host_json).unwrap();
    let host_doc = &host_env["result"];
    assert_eq!(host_doc["recipient"], host_recipient);
    assert_eq!(host_doc["secrets"].as_array().unwrap().len(), 3);

    // 7. Missing manifest path fails cleanly with non-zero exit.
    let bad_manifest = root.join("does-not-exist.hcfg");
    let bad_out = invoke(
        &host,
        &state,
        &["status", "--manifest", bad_manifest.to_str().unwrap()],
        b"",
    );
    assert!(!bad_out.status.success());

    // 8. Host config (`state/host.hcfg`, `--settings FILE`, and `identity/dns.hcfg`)
    //    `Sealed(...)` bindings are reported as `host` rather than `stale`.
    run_ok(&["set", "cloudflare_dns_token"], FIRST);
    run_ok(&["set", "route53_dns_secret"], FIRST);
    run_ok(&["set", "otel_bearer_token"], FIRST);
    run_ok(&["set", "host_bucket_cred"], FIRST);
    run_ok(&["set", "steering_dns_token"], FIRST);

    let host_cfg_text = r#"host_v1.Host(
        edge: Some(EdgeSettings(kek: [4])),
        certs: Some(CertSettings(
            dns: Some([
                DnsEntry(
                    name: "cloudflare-main",
                    provider: Cloudflare(
                        zone_id: "zone-cf",
                        token: Sealed("cloudflare_dns_token"),
                    ),
                ),
                DnsEntry(
                    name: "route53-main",
                    provider: Route53(
                        hosted_zone: "Z123456",
                        access_key_id: "AKIAEXAMPLE",
                        secret_key: Sealed("route53_dns_secret"),
                    ),
                ),
            ]),
        )),
        telemetry: Some(TelemetrySettings(
            endpoint: Some("https://otel.example"),
            credential: Some("sealed:otel_bearer_token"),
        )),
        bucket: Some(BucketCredentials(cred: "sealed:host_bucket_cred")),
    )"#;
    let external_host_cfg = root.join("custom-host.hcfg");
    fs::write(&external_host_cfg, host_cfg_text).unwrap();
    fs::create_dir_all(state.join("identity")).unwrap();
    fs::write(
        state.join("identity/dns.hcfg"),
        r#"host_v1.FleetDnsSteering(
            record_name: "edge.example",
            address_zone: "example",
            provider: Cloudflare(
                zone_id: "zone-steer",
                token: Sealed("steering_dns_token"),
            ),
            edges: [],
        )"#,
    )
    .unwrap();

    let assert_host_bound = |env: &Value| {
        assert_eq!(env["exit"], 0, "{env}");
        let doc = &env["result"];
        assert_eq!(doc["summary"]["present"], 2, "{doc}");
        assert_eq!(doc["summary"]["missing"], 0, "{doc}");
        assert_eq!(doc["summary"]["host"], 5, "{doc}");
        assert_eq!(doc["summary"]["stale"], 1, "{doc}");
        let by_name: std::collections::BTreeMap<&str, &Value> = doc["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["name"].as_str().unwrap(), row))
            .collect();
        for (name, expected_member) in [
            ("cloudflare_dns_token", "host.certs.dns"),
            ("route53_dns_secret", "host.certs.dns"),
            ("otel_bearer_token", "host.telemetry"),
            ("host_bucket_cred", "host.bucket"),
            ("steering_dns_token", "host.identity.dns"),
        ] {
            assert_eq!(by_name[name]["status"], "host", "{name}: {doc}");
            assert_eq!(by_name[name]["generation"], 1, "{name}: {doc}");
            assert_eq!(
                by_name[name]["members"],
                serde_json::json!([expected_member]),
                "{name}: {doc}"
            );
        }
        assert_eq!(by_name["unused_legacy"]["status"], "stale", "{doc}");
    };

    // Via explicit `--settings FILE`.
    let explicit_json = run_ok(
        &[
            "status",
            "--manifest",
            direct_manifest.to_str().unwrap(),
            "--settings",
            external_host_cfg.to_str().unwrap(),
            "--json",
        ],
        b"",
    );
    assert_host_bound(&serde_json::from_str::<Value>(&explicit_json).unwrap());

    // Via auto-discovered `state/host.hcfg`.
    fs::write(state.join("host.hcfg"), host_cfg_text).unwrap();
    let auto_json = run_ok(
        &[
            "status",
            "--manifest",
            direct_manifest.to_str().unwrap(),
            "--json",
        ],
        b"",
    );
    assert_host_bound(&serde_json::from_str::<Value>(&auto_json).unwrap());

    let auto_text = run_ok(
        &["status", "--manifest", direct_manifest.to_str().unwrap()],
        b"",
    );
    assert!(
        auto_text
            .lines()
            .any(|line| line.contains("cloudflare_dns_token")
                && line.contains("host")
                && !line.contains("stale")),
        "{auto_text}"
    );

    // `--settings` without `--manifest` and `--settings` pointing to a missing file both refuse.
    let no_manifest = invoke(
        &host,
        &state,
        &["status", "--settings", external_host_cfg.to_str().unwrap()],
        b"",
    );
    assert!(!no_manifest.status.success());
    assert!(
        String::from_utf8_lossy(&no_manifest.stderr).contains("--settings requires --manifest"),
        "{}",
        String::from_utf8_lossy(&no_manifest.stderr)
    );
    let missing_settings = invoke(
        &host,
        &state,
        &[
            "status",
            "--manifest",
            direct_manifest.to_str().unwrap(),
            "--settings",
            root.join("missing-host.hcfg").to_str().unwrap(),
        ],
        b"",
    );
    assert!(!missing_settings.status.success());
}

#[test]
fn store_backup_keys_are_host_reserved_and_generated_without_leaks() {
    use crate::launcher::sealed as launcher_sealed;
    use crate::sealed_store::{self, STORE_BACKUP_CHECKPOINT, Vault};
    use hirsel_core_ids::launch::GrantKind;
    use hirsel_core_ir::release_recipe::GrantBinding;
    use hirsel_core_net::{hse1, key_wrap};

    let dir = tempfile::tempdir().unwrap();
    let host = dir.path().join("host");
    let custody = dir.path().join("custody");
    std::fs::create_dir_all(&host).unwrap();

    let recovery = [0x51; 32];
    let rec_out = invoke(&host, &custody, &["recovery-public"], &recovery);
    assert!(rec_out.status.success());
    let rec_pub = String::from_utf8(rec_out.stdout).unwrap();
    let init_out = invoke(
        &host,
        &custody,
        &["init", "--recovery-recipient", rec_pub.trim()],
        b"",
    );
    assert!(
        init_out.status.success(),
        "{}",
        String::from_utf8_lossy(&init_out.stderr)
    );
    let host_pub = String::from_utf8(init_out.stdout)
        .unwrap()
        .split_whitespace()
        .find_map(|s| s.strip_prefix("recipient="))
        .unwrap()
        .to_owned();

    // `hirsel secret set` refuses every `store_backup_*` name (plain and --encrypted).
    for name in [
        "store_backup_checkpoint",
        "store_backup_opener",
        "store_backup_opener_1",
        "store_backup_custom",
    ] {
        let refused = invoke(&host, &custody, &["set", name], &[0x33; 64]);
        assert!(!refused.status.success(), "{name} was accepted");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("HostSealRefused"),
            "{name}: {}",
            String::from_utf8_lossy(&refused.stderr)
        );
        assert!(!custody.join("sealed/values").join(name).exists());
    }
    let enc_blob = invoke(
        &host,
        &custody,
        &[
            "encrypt",
            "store_backup_opener_1",
            "--recipient",
            &host_pub,
            "--generation",
            "1",
        ],
        &[0x44; 64],
    );
    assert!(enc_blob.status.success());
    let enc_set = invoke(
        &host,
        &custody,
        &["set", "store_backup_opener_1", "--encrypted"],
        &enc_blob.stdout,
    );
    assert!(!enc_set.status.success());
    assert!(String::from_utf8_lossy(&enc_set.stderr).contains("HostSealRefused"));

    // Generate both backup custody keys inside `custody/sealed/` under `host`.
    let vault = Vault::staging(&custody, &host);

    // 1. Checkpoint key: 48-byte Ed25519 PKCS#8 v1, returns 32-byte public key only.
    let cp_pub = vault.make_store_backup_checkpoint().unwrap();
    assert_eq!(
        vault.make_store_backup_checkpoint().unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    let cp_doc = vault.resolve(STORE_BACKUP_CHECKPOINT).unwrap();
    assert_eq!(cp_doc.len(), 48);
    assert_eq!(key_wrap::ed25519_public(&cp_doc).unwrap(), cp_pub);
    let sig = key_wrap::sign(
        key_wrap::SignAlg::Ed25519,
        &cp_doc,
        b"checkpoint-body",
        key_wrap::SigningRandom::Host,
        None,
    )
    .unwrap();
    assert!(
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &cp_pub)
            .verify(b"checkpoint-body", &sig)
            .is_ok()
    );
    let cp_seed = &cp_doc[16..48];
    let cp_on_disk = std::fs::read(custody.join("sealed/values/store_backup_checkpoint")).unwrap();
    assert!(!cp_on_disk.windows(cp_seed.len()).any(|w| w == cp_seed));

    // 2. Opener key: 64-byte ML-KEM-1024 seed, returns 1,568-byte public key only.
    let op1_pub = vault.make_store_backup_opener(1).unwrap();
    assert_eq!(op1_pub.len(), 1568);
    assert_eq!(
        vault.make_store_backup_opener(1).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    let op1_seed_vec = vault.resolve("store_backup_opener_1").unwrap();
    assert_eq!(op1_seed_vec.len(), 64);
    let op1_seed = zeroize::Zeroizing::new(<[u8; 64]>::try_from(&op1_seed_vec[..]).unwrap());
    let derived = hse1::Opener::from_seed(&op1_seed).unwrap();
    assert_eq!(derived.recipient().public_bytes(), &op1_pub);
    let op1_on_disk = std::fs::read(custody.join("sealed/values/store_backup_opener_1")).unwrap();
    assert!(!op1_on_disk.windows(64).any(|w| w == &op1_seed[..]));

    let op2_pub = vault.make_store_backup_opener(2).unwrap();
    assert_ne!(op2_pub, op1_pub);

    // 3. Recipes naming any host-reserved `store_backup_*` (or `fleet_control_write`)
    //    under `kdf` (or any policy) are refused at admission and at start.
    for (kind, source, policy) in [
        (GrantKind::Secret, "sealed:store_backup_opener_1", "kdf"),
        (
            GrantKind::Secret,
            "sealed:store_backup_opener",
            "store_restore",
        ),
        (
            GrantKind::Secret,
            "sealed:store_backup_checkpoint",
            "sign(ed25519)",
        ),
        (GrantKind::Secret, "sealed:fleet_control_write", "kdf"),
        (GrantKind::Cred, "sealed:store_backup_opener_1", "kdf"),
    ] {
        let grants = vec![GrantBinding {
            ordinal: 0,
            kind,
            values: vec![source.into(), policy.into()],
            archive: None,
            policy: None,
        }];
        let err = launcher_sealed::Entry::check_recipe(&grants)
            .err()
            .expect("reserved recipe grant must be refused");
        assert!(sealed_store::is_refused(&err), "{source}: {err}");
        let start_err = launcher_sealed::rights(&launcher_sealed::Entry::recipe(&grants), &custody)
            .err()
            .expect("reserved start right must be refused");
        assert!(
            sealed_store::is_refused(&start_err),
            "{source}: {start_err}"
        );
    }

    // `hirsel secret rotate` also refuses existing `store_backup_*` keys, and status hides them.
    for name in ["store_backup_checkpoint", "store_backup_opener_1"] {
        let rot = invoke(&host, &custody, &["rotate", name], &[0x77; 64]);
        assert!(!rot.status.success(), "rotate {name} was accepted");
        assert!(String::from_utf8_lossy(&rot.stderr).contains("HostSealRefused"));
    }
    let status_out = invoke(&host, &custody, &["status", "--json"], b"");
    assert!(status_out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(doc["result"]["secrets"].as_array().unwrap().len(), 0);
}
