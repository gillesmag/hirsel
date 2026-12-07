use super::*;

fn output(result: (Option<i32>, String, String), exit: i32) -> Value {
    assert_eq!(result.0, Some(exit), "{result:?}");
    let payload: Value = serde_json::from_str(&result.1).expect("one JSON object on stdout");
    assert_eq!(payload["v"], 2, "{payload}");
    assert_eq!(payload["exit"], exit, "{payload}");
    assert_eq!(payload["error"].is_null(), exit == 0, "{payload}");
    payload
}

#[test]
fn first_publish_proves_scope_and_verifies_both_commits() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.route_to(&peer);
    let home = fixture.dir.path().join("data/hirsel");
    let recovery = home.join("recovery/fixture.test.txt");
    let owner = home.join("keys/fixture.test");
    let key = fixture.dir.path().join("signing.pem");
    let env = [("HIRSEL_TEST_GENESIS_PEER", peer.authority.clone())];
    let publish = |extra: &[&str]| {
        let mut args = vec!["--key", key.to_str().unwrap(), "--json"];
        args.extend_from_slice(extra);
        fixture.publish_as("workspace/base", &args, &env)
    };
    let hazard = output(publish(&["--no-recovery"]), 4);
    assert_eq!(hazard["error"]["code"], "needs_yes");
    let plan = output(publish(&["--dry-run"]), 0);
    assert!(!owner.exists() && !recovery.exists());
    assert_eq!(plan["contract"], "plan");
    assert_eq!(plan["outcome"]["effect"], "none");
    assert_eq!(plan["result"]["scope"]["generation"], "0");
    assert_eq!(plan["result"]["entries"][0]["entry"], "scope-bind");
    assert_eq!(
        plan["result"]["entries"][1]["identity"],
        "fixture.test/base@1"
    );

    let pending = output(publish(&[]), 7);
    assert_eq!(pending["error"]["code"], "registry_pending_proof");
    let line = pending["result"]["proof"]["line"]
        .as_str()
        .unwrap()
        .to_owned();
    let code = fs::read_to_string(&recovery).unwrap();
    let secret = fs::read_to_string(&owner).unwrap();
    assert_eq!(
        fs::metadata(&recovery).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&owner).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!pending.to_string().contains(code.trim_end()));
    assert!(!pending.to_string().contains(secret.lines().nth(1).unwrap()));

    peer.state.lock().unwrap().enroll_document = line;
    let receipt = output(publish(&[]), 0);
    let state = peer.state.lock().unwrap();
    let (_, root) = state.committed["base"];
    let r = &receipt["result"];
    assert_eq!(r["root"], root.to_string());
    assert_eq!(r["release"], "1");
    assert_eq!(r["scope"]["generation"], "1");
    assert_eq!(r["scope"]["enrolled_now"], true);
    assert_eq!(r["scope"]["proof"]["channel"], "https");
    assert_eq!(r["signer"]["role"], "owner");
    assert_eq!(r["signer"]["kind"], "ml-dsa-65");
    assert_eq!(r["card"], json!({"reach":[],"exports":1}));
    assert!(
        receipt["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["severity"] == "warning" && d["code"] == "registry_recovery_on_disk"),
        "{receipt}"
    );
    assert_eq!(
        r["url"],
        format!("https://{}/p/fixture.test/base@1", peer.authority)
    );
    assert!(!receipt.to_string().contains(code.trim_end()));
    assert!(!receipt.to_string().contains(secret.lines().nth(1).unwrap()));
    assert_eq!(fs::read_to_string(recovery).unwrap(), code);
    assert_eq!(fs::read_to_string(owner).unwrap(), secret);
    let (generation, grants) = state.scope().unwrap();
    assert_eq!(generation, 1);
    assert!(grants.contains(&json!(["publisher", fixture.subject(), null, ["publish"]])));
    let auth = &state.signed[0];
    let intent: Value = serde_json::from_slice(&auth.1).unwrap();
    assert_eq!(intent[4], "0");
    assert_eq!(intent[6][6], json!(grants));
    drop(state);

    let retried = output(publish(&[]), 0);
    assert_eq!(retried["result"]["root"], r["root"]);
    assert_eq!(retried["result"]["release"], "1");
    assert_eq!(retried["result"]["scope"]["enrolled_now"], false);
    assert_eq!(retried["result"]["signer"], r["signer"]);
}

#[test]
fn publish_agent_refuses_unverified_receipts() {
    for tamper in [Tamper::Checkpoint, Tamper::Proof, Tamper::Entry] {
        let fixture = Fixture::new();
        let peer = Peer::start();
        fixture.configure(&peer);
        peer.state.lock().unwrap().tamper = Some(tamper);
        let receipt = output(fixture.publish("workspace/base", &["--json"]), 6);
        assert_eq!(
            receipt["error"]["code"], "registry_trust",
            "{tamper:?}: {receipt}"
        );
    }
}

#[test]
fn publish_agent_preserves_server_retry_and_refusal_codes() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    for (status, body, exit, code) in [
        (
            403,
            br#"["role","publisher is limited to another package"]"#.as_slice(),
            3,
            "registry_role",
        ),
        (
            422,
            br#"["min-hirsel","0.4.4","0.4.3-pre"]"#.as_slice(),
            3,
            "registry_min_hirsel",
        ),
        (
            429,
            br#"["quota","releases","60"]"#.as_slice(),
            3,
            "registry_quota",
        ),
        (429, b"rate limit".as_slice(), 5, "registry_rate_limited"),
        (503, br#"["unavailable"]"#.as_slice(), 5, "registry_busy"),
        (503, br#"["busy"]"#.as_slice(), 5, "registry_busy"),
        (
            503,
            br#"["rate-limited"]"#.as_slice(),
            5,
            "registry_rate_limited",
        ),
        (500, br#"["internal"]"#.as_slice(), 1, "internal"),
    ] {
        peer.state.lock().unwrap().refusal = Some((status, body.to_vec()));
        let report = output(fixture.publish("workspace/base", &["--json"]), exit);
        assert_eq!(report["error"]["code"], code, "{report}");
        if exit == 5 {
            assert_eq!(report["error"]["retry"]["after_seconds"], 23);
        }
    }
}
