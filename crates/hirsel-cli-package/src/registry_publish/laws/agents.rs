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
fn workspace_checks_every_scope_before_discovering_signers_or_submitting() {
    let fixture = Fixture::new();
    let bound = Peer::start();
    let missing = Peer::start();
    {
        let mut state = bound.state.lock().unwrap();
        state.cache_checkpoints = true;
        let (status, checkpoint) = state.get(&bound.authority, "/log/checkpoint");
        assert_eq!(status, 200);
        state
            .stale_checkpoints
            .insert("/log/checkpoint", checkpoint);
    }
    fixture.configure(&bound);
    let home = fixture.dir.path().join("data");
    fs::create_dir(&home).unwrap();
    fs::write(home.join("sentinel"), b"existing custody").unwrap();
    let workspace = fixture.dir.path().join("workspace");
    fs::write(
        workspace.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["base", "second"])"#,
    )
    .unwrap();
    fs::create_dir(workspace.join("second")).unwrap();
    let manifest = fs::read_to_string(workspace.join("base/hirsel.hcfg")).unwrap();
    fs::write(
        workspace.join("second/hirsel.hcfg"),
        manifest.replace("fixture.test/base", "other.test/second"),
    )
    .unwrap();
    fs::copy(
        workspace.join("base/lib.hirsel"),
        workspace.join("second/lib.hirsel"),
    )
    .unwrap();
    let first = route("fixture.test/*", &bound.authority, true, 42);
    let second = route("other.test/*", &missing.authority, true, 42);
    let mut config = first;
    let prefix = "user_v1.Config(routes: [";
    let other = second
        .strip_prefix(prefix)
        .unwrap()
        .strip_suffix("])")
        .unwrap();
    config.insert_str(prefix.len(), other);
    fs::write(fixture.dir.path().join("config/hirsel/config.hcfg"), config).unwrap();
    let before = key_snapshot(&home);
    for flags in [&[][..], &["--yes"], &["--dry-run"], &["--yes", "--dry-run"]] {
        let mut args = vec!["--workspace", "--key", "/absent-signer", "--json"];
        args.extend_from_slice(flags);
        let report = output(fixture.publish_as("workspace", &args, &[]), 3);
        assert_eq!(report["error"]["code"], "registry_enrollment_refused");
        assert_eq!(report["outcome"]["effect"], "none");
        assert_eq!(
            report["result"]["missing_scopes"],
            json!([{
                "origin": format!("https://{}", missing.authority),
                "scope": "other.test",
                "next": "hirsel registry enroll other.test --generate-owner --yes",
            }])
        );
        assert_eq!(key_snapshot(&home), before);
        for peer in [&bound, &missing] {
            let state = peer.state.lock().unwrap();
            assert!(state.connections > 0);
            assert_eq!(state.submissions, 0);
            assert!(state.signed.is_empty());
        }
    }
    missing.state.lock().unwrap().checkpoint_unavailable = true;
    let unavailable = output(
        fixture.publish_as("workspace", &["--workspace", "--json"], &[]),
        6,
    );
    assert_eq!(unavailable["error"]["code"], "registry_trust");
    assert!(unavailable["result"]["missing_scopes"].is_null());
    assert_eq!(bound.state.lock().unwrap().submissions, 0);
    // Selecting only the bound member excludes the other scope and needs no signer for a preview.
    let plan = output(
        fixture.publish_as(
            "workspace/base",
            &["--key", "/absent-signer", "--dry-run", "--json"],
            &[],
        ),
        0,
    );
    assert_eq!(plan["result"]["scope"]["generation"], "1");
    assert_eq!(plan["result"]["entries"].as_array().unwrap().len(), 1);
    assert_eq!(key_snapshot(&home), before);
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
