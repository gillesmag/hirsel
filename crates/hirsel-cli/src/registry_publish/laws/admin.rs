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
fn enroll_reuses_its_pending_challenge_and_commits_a_bind_without_a_release() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    peer.state.lock().unwrap().cache_checkpoints = true;
    fixture.route_to(&peer);
    let env = [("HIRSEL_TEST_GENESIS_PEER", peer.authority.clone())];
    let args = ["registry", "enroll", "fixture.test", "--json"];
    for (flags, code) in [
        (&["--no-recovery"][..], "needs_yes"),
        (&[][..], "registry_pending_proof"),
    ] {
        let (exit, out, err) = fixture.run_env(".", &[&args[..], flags].concat(), &env);
        assert_eq!(
            exit,
            Some(if flags.is_empty() { 7 } else { 4 }),
            "{out}{err}"
        );
        let report: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(report["error"]["code"], code);
        assert!(peer.state.lock().unwrap().rows.is_empty());
        if code == "registry_pending_proof" {
            let line = report["result"]["proof"]["line"].as_str().unwrap();
            let store = report["result"]["store"].as_str().unwrap();
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(store).unwrap().permissions().mode() & 0o777,
                0o600
            );
            let other = report["result"]["grants"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|grant| grant["recovery"].as_str())
                .unwrap();
            assert_eq!(
                fs::metadata(other).unwrap().permissions().mode() & 0o777,
                0o600
            );
            peer.state.lock().unwrap().enroll_document = line.to_owned();
        }
    }
    let (exit, out, err) = fixture.run_env(".", &args, &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["result"]["scope"]["name"], "fixture.test");
    assert_eq!(report["result"]["scope"]["generation"], "1");
    assert_eq!(report["result"]["scope"]["proof"]["channel"], "https");
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["severity"] == "warning" && d["code"] == "registry_recovery_on_disk"),
        "{report}"
    );
    let state = peer.state.lock().unwrap();
    let [bind] = state.rows.as_slice() else {
        panic!("no release may follow the bind");
    };
    let bind: Value = serde_json::from_slice(bind).unwrap();
    assert_eq!(bind[0], "scope-bind");
    assert_eq!(bind[1], "fixture.test");
    assert!(state.committed.is_empty());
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
