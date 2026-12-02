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
