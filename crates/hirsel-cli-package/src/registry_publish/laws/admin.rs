use super::*;

#[test]
fn scope_refuses_tampered_history_and_uses_the_latest_grant() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    let old = fixture.subject();
    let next = key_subject(
        Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .unwrap()
            .public_key()
            .as_ref(),
    );
    let evidence = serde_json::to_vec(&json!([
        "dns",
        null,
        null,
        [
            "hirsel-enroll-v1",
            format!("https://{}", peer.authority),
            "fixture.test",
            [["owner", old]]
        ],
        []
    ]))
    .unwrap();
    {
        let mut state = peer.state.lock().unwrap();
        let digest = crate::registry_laws::hex(&Sha256::digest(&evidence));
        let mut initial: Value = serde_json::from_slice(&state.rows[0]).unwrap();
        initial[3] = json!(digest);
        state.rows[0] = serde_json::to_vec(&initial).unwrap();
        state.evidence.insert(digest, evidence);
        state.rows.push(
            serde_json::to_vec(&json!([
                "scope-rebind",
                "fixture.test",
                "1",
                [["owner", next]],
                "101",
                initial[5]
            ]))
            .unwrap(),
        );
        state.tamper = Some(Tamper::Entry);
    }
    let request = ["registry", "scope", "fixture.test", "--json"];
    let (exit, out, err) = fixture.run(".", &request);
    assert_eq!(exit, Some(6), "{out}{err}");
    let refused: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(refused["error"]["code"], "registry_trust");
    peer.state.lock().unwrap().tamper = None;
    let (exit, out, err) = fixture.run(".", &request);
    assert_eq!(exit, Some(0), "{out}{err}");
    let receipt: Value = serde_json::from_str(&out).unwrap();
    // OpenSSH's wire string for ssh-ed25519 followed by the RFC 8032 public key.
    let fingerprint = |subject: &Value| {
        let mut blob = b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20".to_vec();
        blob.extend(BASE64.decode(subject[1].as_str().unwrap()).unwrap());
        format!(
            "SHA256:{}",
            BASE64.encode(Sha256::digest(blob)).trim_end_matches('=')
        )
    };
    assert_eq!(
        receipt["result"]["scope"]["grants"],
        json!([{"role":"owner", "kind":"ed25519", "fingerprint":fingerprint(&next)}])
    );
    assert_eq!(receipt["result"]["scope"]["generation"], "2");
    assert_eq!(
        receipt["result"]["history"][0]["grants"][0]["fingerprint"],
        fingerprint(&old)
    );
}

#[test]
fn status_uses_the_verified_predecessor_and_checks_the_committed_event() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    let root = "aa".repeat(32);
    {
        let mut state = peer.state.lock().unwrap();
        state.committed.insert("base".into(), (1, Root([0xaa; 32])));
        let auth: Value = serde_json::from_slice::<Value>(&state.rows[0]).unwrap()[5].clone();
        state.rows.push(
            serde_json::to_vec(&json!([
                "release",
                "fixture.test/base@1",
                "1.2.3",
                "0.4.4",
                root,
                "fixture",
                null,
                "100",
                "1",
                "bb".repeat(32),
                "cc".repeat(32),
                "256",
                auth,
            ]))
            .unwrap(),
        );
    }
    let name = "fixture.test/base@1.2.3";
    let key = fixture.dir.path().join("signing.pem");
    let env = [("HIRSEL_OWNER_KEY", key.to_str().unwrap().to_owned())];
    let retire = [
        "registry",
        "retire",
        name,
        "--reason",
        "security",
        "-m",
        "broken example",
    ];
    let (exit, out, err) =
        fixture.run_env(".", &[&retire[..], &["--json", "--dry-run"]].concat(), &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let plan: Value = serde_json::from_str(&out).unwrap();
    let expected = json!([
        "hirsel-intent-v1",
        format!("https://{}", peer.authority),
        "retire",
        "fixture.test",
        "1",
        root,
        [null, ["security", "broken example"]],
    ]);
    assert_eq!(plan["result"]["plan"]["intent"], expected);
    assert!(peer.state.lock().unwrap().status_rows.is_empty());
    peer.state.lock().unwrap().corrupt_status_bundle = true;
    let (exit, out, err) = fixture.run_env(".", &[&retire[..], &["--json"]].concat(), &env);
    assert_eq!(exit, Some(6), "{out}{err}");
    let refusal: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(refusal["error"]["code"], "registry_trust");
    peer.state.lock().unwrap().corrupt_status_bundle = false;
    let predecessor = {
        let state = peer.state.lock().unwrap();
        let raw = &state.status_rows[0];
        crate::registry_laws::hex(&Sha256::new().chain_update([0]).chain_update(raw).finalize())
    };
    let reinstate = ["registry", "reinstate", name, "--json"];
    peer.state.lock().unwrap().cache_checkpoints = true;
    let (exit, out, err) = fixture.run_env(".", &reinstate, &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let receipt: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(receipt["result"]["event"], "1");
    let current: Value =
        serde_json::from_slice(&peer.state.lock().unwrap().status_rows[1]).unwrap();
    assert_eq!(current[2], predecessor);
    assert_eq!(current[0], "reinstate");
    assert_eq!(current[1], root);
    peer.state.lock().unwrap().cache_checkpoints = false;

    // The writer hands the strict checker RFC 8785 bytes: `1e21` and `1.0`
    // respelled, keys in UTF-16 order (U+1F600 before U+FB33, which UTF-8
    // order reverses). The expected bytes are node's `JSON.stringify` of
    // the same object with its keys sorted.
    let osv = fixture.dir.path().join("advisory.json");
    fs::write(&osv, br#"{
        "id":"OSV-6424",
        "modified":"2026-01-02T03:04:05Z",
        "database_specific":{"\ufb33":1e21,"\ud83d\ude00":1.0,"n":9007199254740992},
        "affected":[{"versions":["1.2.3"], "package":{"name":"fixture.test/base","ecosystem":"Hirsel"}}]
    }"#).unwrap();
    let (exit, out, err) = fixture.run_env(
        ".",
        &[
            "registry",
            "advise",
            name,
            "--osv",
            osv.to_str().unwrap(),
            "--json",
        ],
        &env,
    );
    assert_eq!(exit, Some(0), "{out}{err}");
    let canonical = concat!(
        r#"{"affected":[{"package":{"ecosystem":"Hirsel","name":"fixture.test/base"},"versions":["1.2.3"]}],"#,
        "\"database_specific\":{\"n\":9007199254740992,\"\u{1f600}\":1,\"\u{fb33}\":1e+21},",
        r#""id":"OSV-6424","modified":"2026-01-02T03:04:05Z"}"#
    )
    .as_bytes();
    let digest = crate::registry_laws::hex(&Sha256::digest(canonical));
    assert_eq!(peer.state.lock().unwrap().evidence[&digest], canonical);
    let (exit, out, err) = fixture.run_env(
        ".",
        &[
            "registry",
            "advise",
            name,
            "--withdraw",
            "OSV-6424",
            "--json",
        ],
        &env,
    );
    assert_eq!(exit, Some(0), "{out}{err}");
    {
        let state = peer.state.lock().unwrap();
        let row: Value = serde_json::from_slice(&state.status_rows[3]).unwrap();
        let withdrawal: Value =
            serde_json::from_slice(&state.evidence[row[4].as_str().unwrap()]).unwrap();
        assert_eq!(
            withdrawal["affected"],
            serde_json::from_slice::<Value>(canonical).unwrap()["affected"]
        );
        assert_eq!(withdrawal["id"], "OSV-6424");
        assert_eq!(withdrawal["withdrawn"], withdrawal["modified"]);
    }

    let legal_key = fixture.dir.path().join("legal.pem");
    // RFC 8410's Ed25519 PrivateKeyInfo containing the legal fixture's 32-byte seed.
    let mut der = b"\x30\x2e\x02\x01\x00\x30\x05\x06\x03\x2b\x65\x70\x04\x22\x04\x20".to_vec();
    der.extend([42; 32]);
    fs::write(&legal_key, pem("PRIVATE KEY", &der)).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&legal_key, fs::Permissions::from_mode(0o600)).unwrap();
    let takedown = [
        "registry",
        "takedown",
        name,
        "--reason",
        "legal",
        "--key",
        legal_key.to_str().unwrap(),
        "--json",
    ];
    let (exit, out, err) = fixture.run_env(".", &takedown, &env);
    assert_eq!(exit, Some(5), "{out}{err}");
    let refusal: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(refusal["error"]["retry"]["after_seconds"], 23);
    let (exit, out, err) = fixture.run_env(".", &takedown, &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let receipt: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(receipt["result"]["event"], "4");
    assert_eq!(receipt["result"]["signer"]["role"], "legal");
}

#[test]
fn grant_and_revoke_verify_each_generation_and_confirm_one_owner() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    peer.state.lock().unwrap().cache_checkpoints = true;
    fixture.configure(&peer);
    let secondary = key_subject(
        Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .unwrap()
            .public_key()
            .as_ref(),
    );
    let path = fixture.dir.path().join("publisher.json");
    fs::write(&path, secondary.to_string()).unwrap();
    let key = fixture.dir.path().join("signing.pem");
    let env = [("HIRSEL_OWNER_KEY", key.to_str().unwrap().to_owned())];
    let grant = [
        "registry",
        "grant",
        "fixture.test",
        path.to_str().unwrap(),
        "--role",
        "publisher",
        "--labels",
        "base",
        "--advise",
        "--json",
    ];
    let (exit, out, err) = fixture.run_env(".", &grant, &env);
    assert_eq!(exit, Some(4), "{out}{err}");
    let refusal: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(refusal["error"]["code"], "needs_yes");
    let prior = peer.state.lock().unwrap().scope().unwrap();
    assert_eq!(prior, (1, vec![json!(["owner", fixture.subject()])]));

    let (exit, out, err) = fixture.run_env(".", &[&grant[..], &["--yes"]].concat(), &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let receipt: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(receipt["result"]["generation"], "2");
    let mut desired = vec![
        json!(["owner", fixture.subject()]),
        json!(["publisher", secondary, ["base"], ["advise", "publish"]]),
    ];
    desired.sort_by_cached_key(|row| row[1].to_string());
    assert_eq!(peer.state.lock().unwrap().scope().unwrap(), (2, desired));

    let mut wire = b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20".to_vec();
    wire.extend(BASE64.decode(secondary[1].as_str().unwrap()).unwrap());
    let fingerprint = format!(
        "SHA256:{}",
        BASE64.encode(Sha256::digest(wire)).trim_end_matches('=')
    );
    let revoke = [
        "registry",
        "revoke",
        "fixture.test",
        &fingerprint,
        "--yes",
        "--json",
    ];
    let (exit, out, err) = fixture.run_env(".", &revoke, &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let receipt: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(receipt["result"]["generation"], "3");
    assert_eq!(
        peer.state.lock().unwrap().scope().unwrap(),
        (3, vec![json!(["owner", fixture.subject()])])
    );
}

#[test]
fn generated_enrollment_resumes_the_exact_pending_plan_then_publishes_a_release() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.route_to(&peer);
    peer.state.lock().unwrap().cache_checkpoints = true;
    let env = [("HIRSEL_TEST_GENESIS_PEER", peer.authority.clone())];
    let home = fixture.dir.path().join("data");
    let run = |extra: &[&str], exit| {
        let output = fixture.run_env(
            ".",
            &[&["registry", "enroll", "--json"][..], extra].concat(),
            &env,
        );
        assert_eq!(output.0, Some(exit), "{output:?}");
        serde_json::from_str::<Value>(&output.1).unwrap()
    };
    let before = key_snapshot(&home);
    let plan = run(
        &[
            "fixture.test",
            "--generate-owner",
            "--generate-recovery",
            "--dry-run",
        ],
        0,
    );
    assert_eq!(
        plan["result"]["scope"]["grants"],
        json!([
            {"role":"owner", "kind":"ml-dsa-65", "generate":"owner"},
            {"role":"owner", "kind":"ml-dsa-65", "generate":"recovery"},
        ])
    );
    assert!(plan["result"]["intent_digest"].is_null());
    assert!(!plan.to_string().contains("hirsel-enroll="));
    let hazard = run(&["fixture.test", "--generate-owner"], 4);
    assert_eq!(hazard["error"]["code"], "needs_yes");
    assert_eq!(key_snapshot(&home), before);
    let unavailable = run(
        &[
            "fixture.test",
            "--generate-owner",
            "--key",
            "/absent",
            "--yes",
        ],
        3,
    );
    assert_eq!(unavailable["error"]["code"], "registry_authority");
    assert_eq!(key_snapshot(&home), before);

    let pending = run(
        &["fixture.test", "--generate-owner", "--generate-recovery"],
        7,
    );
    assert_eq!(pending["error"]["code"], "registry_pending_proof");
    assert_eq!(
        pending["result"]["next"],
        "hirsel registry enroll --resume fixture.test"
    );
    let line = pending["result"]["proof"]["line"]
        .as_str()
        .unwrap()
        .to_owned();
    let rows = pending["result"]["grants"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for field in ["store", "recovery"] {
        let path = rows.iter().find_map(|row| row[field].as_str()).unwrap();
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let key = fs::read_to_string(path).unwrap();
        assert!(
            !pending
                .to_string()
                .contains(key.lines().find(|line| !line.starts_with("---")).unwrap())
        );
    }
    let prepared = key_snapshot(&home);
    assert_eq!(
        run(&["--resume", "fixture.test"], 7)["result"]["proof"]["line"],
        line
    );
    let preview = run(&["--resume", "fixture.test", "--dry-run"], 0);
    assert_eq!(preview["result"]["scope"]["proof"]["line"], line);
    assert_eq!(key_snapshot(&home), prepared);
    assert_eq!(
        run(&["fixture.test", "--generate-owner", "--yes"], 3)["error"]["code"],
        "registry_enrollment_refused"
    );
    assert_eq!(
        run(&["--resume", "fixture.test", "--generate-owner"], 2)["error"]["code"],
        "invalid_input"
    );
    let different = Peer::start();
    fixture.route_to(&different);
    assert_eq!(
        run(&["--resume", "fixture.test"], 6)["error"]["code"],
        "registry_trust"
    );
    assert_eq!(different.state.lock().unwrap().submissions, 0);
    fixture.route_to(&peer);

    peer.state.lock().unwrap().enroll_document = line;
    let report = run(&["--resume", "fixture.test"], 0);
    assert_eq!(report["result"]["scope"]["generation"], "1");
    assert_eq!(report["result"]["scope"]["proof"]["channel"], "https");
    assert_eq!(key_snapshot(&home), prepared);
    let state = peer.state.lock().unwrap();
    assert_eq!(state.rows.len(), 1);
    assert!(state.committed.is_empty());
    assert_eq!(state.submissions, 1);
    drop(state);
    let published = fixture.publish_as("workspace/base", &["--json"], &[]);
    assert_eq!(published.0, Some(0), "{published:?}");
    let state = peer.state.lock().unwrap();
    let intent: Value = serde_json::from_slice(&state.signed[0].1).unwrap();
    assert_eq!(intent[4], "1");
    assert!(intent[6][6].is_null());
}

#[test]
fn enrollment_with_external_keys_commits_only_the_explicit_grants() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.route_to(&peer);
    let env = [("HIRSEL_TEST_GENESIS_PEER", peer.authority.clone())];
    let dir = fixture.dir.path();
    let [owner, external] = [23, 24].map(|byte| {
        key_subject(
            Ed25519KeyPair::from_seed_unchecked(&[byte; 32])
                .unwrap()
                .public_key()
                .as_ref(),
        )
    });
    let publisher = fixture.subject();
    fs::write(dir.join("owner.pub"), owner.to_string()).unwrap();
    fs::write(dir.join("external.pub"), external.to_string()).unwrap();
    fs::write(dir.join("publisher.pub"), publisher.to_string()).unwrap();
    let args = [
        "registry",
        "enroll",
        "fixture.test",
        "--json",
        "--owner",
        "external.pub",
        "--key",
        "signing.pem",
    ];
    let run = |extra: &[&str], exit| {
        let output = fixture.run_env(".", &[&args[..], extra].concat(), &env);
        assert_eq!(output.0, Some(exit), "{output:?}");
        serde_json::from_str::<Value>(&output.1).unwrap()
    };
    let only = run(&["--dry-run"], 3);
    assert_eq!(only["error"]["code"], "registry_role");
    assert_eq!(
        run(&["--owner", "owner.pub", "--publisher", "owner.pub"], 2)["error"]["code"],
        "invalid_input"
    );
    let grants = ["--owner", "owner.pub", "--publisher", "publisher.pub"];
    let plan = run(&[&grants[..], &["--dry-run"]].concat(), 0);
    let mut expected = [
        json!(["owner", owner]),
        json!(["owner", external]),
        json!(["publisher", publisher, null, ["publish"]]),
    ];
    expected.sort_by_key(|row| row[1].to_string());
    assert_eq!(plan["result"]["plan"]["intent"][6], json!(expected));
    let home = dir.join("data");
    assert!(!home.exists());
    let line = plan["result"]["scope"]["proof"]["line"].as_str().unwrap();
    peer.state.lock().unwrap().enroll_document = line.to_owned();
    let receipt = run(&grants, 0);
    assert_eq!(receipt["result"]["signer"]["role"], "publisher");
    assert_eq!(
        receipt["result"]["intent_digest"],
        plan["result"]["intent_digest"]
    );
    assert!(!home.join("hirsel/keys").exists());
    assert!(!home.join("hirsel/recovery").exists());
    assert_eq!(peer.state.lock().unwrap().scope().unwrap().1, expected);
}

#[test]
fn self_certified_enrollment_can_read_back_a_lost_reply() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.route_to(&peer);
    let conf = fixture.dir.path().join("config/hirsel/config.hcfg");
    fs::write(conf, route("k.hirsel.ai/*", &peer.authority, true, 42)).unwrap();
    let run = |extra: &[&str], exit| {
        let output = fixture.run(
            ".",
            &[&["registry", "enroll", "--json"][..], extra].concat(),
        );
        assert_eq!(output.0, Some(exit), "{output:?}");
        serde_json::from_str::<Value>(&output.1).unwrap()
    };
    let args = [
        "--self-certified",
        "--generate-owner",
        "--generate-recovery",
    ];
    let preview = run(&[&args[..], &["--dry-run"]].concat(), 0);
    assert!(preview["result"]["scope"]["name"].is_null());
    assert!(preview["result"]["intent_digest"].is_null());
    assert!(!fixture.dir.path().join("data").exists());
    peer.state.lock().unwrap().lose_enrollment_reply = true;
    let lost = run(&args, 5);
    let scope = lost["result"]["scope"].as_str().unwrap();
    assert_eq!(
        lost["result"]["next"],
        format!("hirsel registry enroll --resume {scope}")
    );
    let keys = key_snapshot(&fixture.dir.path().join("data"));
    let found = run(&["--resume", scope], 0);
    assert_eq!(found["result"]["scope"]["name"], scope);
    assert_eq!(
        found["result"]["scope"]["proof"]["channel"],
        "self-certified"
    );
    assert_eq!(found["result"]["recovered_receipt"], true);
    assert_eq!(found["outcome"]["effect"], "none");
    assert_eq!(key_snapshot(&fixture.dir.path().join("data")), keys);
    assert_eq!(peer.state.lock().unwrap().submissions, 1);
}

#[test]
fn a_listed_forge_key_outside_the_initial_grants_cannot_claim_the_scope() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.route_to(&peer);
    let dir = fixture.dir.path();
    fs::write(
        dir.join("config/hirsel/config.hcfg"),
        route("github.com/acme/*", &peer.authority, true, 42),
    )
    .unwrap();
    let public = BASE64
        .decode(fixture.subject()[1].as_str().unwrap())
        .unwrap();
    let blob = super::super::signer::ssh::ed25519_blob(&public);
    peer.state.lock().unwrap().forge_signing_key =
        Some(format!("ssh-ed25519 {}", BASE64.encode(blob)));
    let env = [("HIRSEL_TEST_GENESIS_PEER", peer.authority.clone())];
    let args = [
        "registry",
        "enroll",
        "github.com/acme",
        "--generate-owner",
        "--yes",
        "--json",
    ];
    let run = |extra: &[&str], exit| {
        let output = fixture.run_env(".", &[&args[..], extra].concat(), &env);
        assert_eq!(output.0, Some(exit), "{output:?}");
        serde_json::from_str::<Value>(&output.1).unwrap()
    };
    let wrong = run(&["--key", "signing.pem"], 3);
    assert_eq!(wrong["error"]["code"], "registry_role");
    assert!(!dir.join("data").exists());
    let fallback = run(&["--dry-run"], 0);
    assert_eq!(fallback["result"]["scope"]["proof"]["channel"], "forge-bio");
    fs::write(dir.join("publisher.pub"), fixture.subject().to_string()).unwrap();
    let allowed = run(
        &[
            "--publisher",
            "publisher.pub",
            "--key",
            "signing.pem",
            "--dry-run",
        ],
        0,
    );
    assert_eq!(allowed["result"]["scope"]["proof"]["channel"], "forge-keys");
    assert_eq!(peer.state.lock().unwrap().submissions, 0);
}

#[test]
fn whoami_ignores_a_forged_directory_role_and_an_unbound_scope() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    let config = fixture.dir.path().join("config/hirsel/config.hcfg");
    fs::write(config, route("*", &peer.authority, true, 42)).unwrap();
    let subject = fixture.subject();
    let owner = key_subject(
        Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .unwrap()
            .public_key()
            .as_ref(),
    );
    let mut grants = vec![
        json!(["owner", owner]),
        json!(["publisher", subject, ["base"], ["publish"]]),
    ];
    grants.sort_by_cached_key(|grant| grant[1].to_string());
    let mut blob = b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20".to_vec();
    blob.extend(BASE64.decode(subject[1].as_str().unwrap()).unwrap());
    let fingerprint = format!(
        "SHA256:{}",
        BASE64.encode(Sha256::digest(blob)).trim_end_matches('=')
    );
    {
        let mut state = peer.state.lock().unwrap();
        let prior: Value = serde_json::from_slice(&state.rows[0]).unwrap();
        state.rows.push(
            serde_json::to_vec(&json!([
                "scope-rebind",
                "fixture.test",
                "1",
                grants,
                "101",
                prior[5]
            ]))
            .unwrap(),
        );
        state.discovery_subject = Some(json!({"fingerprint": fingerprint, "scopes": [
            {"scope":"fixture.test", "role":"owner", "bind_leaf_index":0},
            {"scope":"invented.test", "role":"owner", "bind_leaf_index":0},
        ]}));
    }
    let signer = fixture.dir.path().join("signing.pem");
    let output = fixture.run_env(
        ".",
        &["registry", "whoami", "--json"],
        &[("HIRSEL_SIGNING_KEY", signer.to_str().unwrap().to_owned())],
    );
    assert_eq!(output.0, Some(0), "{output:?}");
    let response: Value = serde_json::from_str(&output.1).unwrap();
    assert_eq!(
        response["result"]["signers"][0]["scopes"],
        json!([{
            "name":"fixture.test", "origin":format!("https://{}", peer.authority), "generation":"2",
            "grant":{"role":"publisher", "kind":"ed25519", "fingerprint":fingerprint, "packages":["base"], "actions":["publish"]},
        }])
    );
}

#[test]
fn watch_retires_an_unexpected_release_once_and_replays_its_status() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    let root = "aa".repeat(32);
    {
        let mut state = peer.state.lock().unwrap();
        let auth: Value = serde_json::from_slice::<Value>(&state.rows[0]).unwrap()[5].clone();
        state.rows.push(
            serde_json::to_vec(&json!([
                "release",
                "fixture.test/base@1",
                "1.2.3",
                "0.4.4",
                root,
                "fixture",
                null,
                "100",
                "1",
                "bb".repeat(32),
                "cc".repeat(32),
                "256",
                auth,
            ]))
            .unwrap(),
        );
    }
    let key = fixture.dir.path().join("signing.pem");
    let state = fixture.dir.path().join("state");
    let env = [
        ("HIRSEL_OWNER_KEY", key.to_str().unwrap().to_owned()),
        ("XDG_STATE_HOME", state.to_str().unwrap().to_owned()),
    ];
    let other = format!("SHA256:{}", BASE64.encode([33; 32]).trim_end_matches('='));
    let watch = [
        "registry",
        "watch",
        "fixture.test",
        "--expect",
        &other,
        "--retire-unexpected",
        "--json",
    ];
    let (exit, out, err) = fixture.run_env(".", &[&watch[..], &["--dry-run"]].concat(), &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let plan: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        plan["result"]["scopes"][0]["retirements"][0]["plan"]["intent"][5],
        root
    );
    assert!(!state.exists());
    assert!(peer.state.lock().unwrap().status_rows.is_empty());

    let (exit, out, err) = fixture.run_env(".", &watch, &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let first: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        first["result"]["scopes"][0]["events"][0]["fields"]["root"],
        root
    );
    assert_eq!(first["result"]["scopes"][0]["retirements"][0]["event"], "0");
    let (exit, out, err) = fixture.run_env(".", &watch, &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let next: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(next["result"]["scopes"][0]["retirements"], json!([]));
    let event = &next["result"]["scopes"][0]["events"][0];
    assert_eq!(event["action"], "retire");
    assert_eq!(event["fields"]["root"], root);
}
