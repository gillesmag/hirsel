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
    assert_eq!(refused["code"], "trust");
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
        receipt["scope"]["grants"],
        json!([{"role":"owner", "kind":"ed25519", "fingerprint":fingerprint(&next)}])
    );
    assert_eq!(receipt["scope"]["generation"], "2");
    assert_eq!(
        receipt["history"][0]["grants"][0]["fingerprint"],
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
    assert_eq!(plan["plan"]["intent"], expected);
    assert!(peer.state.lock().unwrap().status_rows.is_empty());
    peer.state.lock().unwrap().corrupt_status_bundle = true;
    let (exit, out, err) = fixture.run_env(".", &[&retire[..], &["--json"]].concat(), &env);
    assert_eq!(exit, Some(6), "{out}{err}");
    let refusal: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(refusal["code"], "trust");
    peer.state.lock().unwrap().corrupt_status_bundle = false;
    let predecessor = {
        let state = peer.state.lock().unwrap();
        let raw = &state.status_rows[0];
        crate::registry_laws::hex(&Sha256::new().chain_update([0]).chain_update(raw).finalize())
    };
    let reinstate = ["registry", "reinstate", name, "--json"];
    let (exit, out, err) = fixture.run_env(".", &reinstate, &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let receipt: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(receipt["event"], "1");
    let current: Value =
        serde_json::from_slice(&peer.state.lock().unwrap().status_rows[1]).unwrap();
    assert_eq!(current[2], predecessor);
    assert_eq!(current[0], "reinstate");
    assert_eq!(current[1], root);

    let osv = fixture.dir.path().join("advisory.json");
    fs::write(&osv, br#"{
        "id":"OSV-6424",
        "modified":"2026-01-02T03:04:05Z",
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
    let canonical = br#"{"affected":[{"package":{"ecosystem":"Hirsel","name":"fixture.test/base"},"versions":["1.2.3"]}],"id":"OSV-6424","modified":"2026-01-02T03:04:05Z"}"#;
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
    assert_eq!(refusal["retry_after"], 23);
    let (exit, out, err) = fixture.run_env(".", &takedown, &env);
    assert_eq!(exit, Some(0), "{out}{err}");
    let receipt: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(receipt["event"], "4");
    assert_eq!(receipt["signer"]["role"], "legal");
}
