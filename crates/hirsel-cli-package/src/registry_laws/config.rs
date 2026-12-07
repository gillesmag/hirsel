use super::*;
use hirsel_pkg_registry::registry_verify::decode_base64;

pub(crate) fn route(prefix: &str, authority: &str, preview: bool, legal: u8) -> String {
    routes(&route_row(prefix, authority, preview, legal))
}

pub(super) fn routes(rows: &str) -> String {
    format!("user_v1.Config(routes: [{rows}])")
}

pub(super) fn route_row(prefix: &str, authority: &str, preview: bool, legal: u8) -> String {
    let prefix = match prefix.split('/').collect::<Vec<_>>().as_slice() {
        ["*"] => "Global".to_string(),
        [host, "*"] => format!("HostPrefix({host:?})"),
        [host, tenant, "*"] => format!("Tenant(host: {host:?}, tenant: {tenant:?})"),
        _ => panic!("bad fixture scope"),
    };
    let quorum = if preview {
        "Preview".into()
    } else {
        let [first, second] = witnesses().map(|key| c2sp_key(key).0);
        format!("Witnessed(first: {first:?}, second: {second:?})")
    };
    format!(
        "Route(prefix: {prefix}, url: \"https://{authority}\", release_key: {:?}, status_key: {:?}, legal_key: {:?}, quorum: {quorum}),",
        c2sp_key((&format!("{authority}/log"), 1, 1)).0,
        c2sp_key((&format!("{authority}/status"), 2, 1)).0,
        b64(signer(legal).public_key().as_ref())
    )
}

/// The built-in route's trust pins (`deploy/config/registry.json` in `hirsel-lang/registry`).
const DEPLOY: &str = include_str!("../../../hirsel-pkg-registry/src/public_registry.json");

/// A user `Global` row carrying the deployed trust pins.
fn deployed_row() -> String {
    let deploy: serde_json::Value = serde_json::from_str(DEPLOY).unwrap();
    let trust = &deploy["trust"];
    assert_eq!(trust["witness"], "Preview");
    format!(
        "Route(prefix: Global, url: {:?}, release_key: {:?}, status_key: {:?}, legal_key: {:?}, quorum: Preview),",
        trust["origin"].as_str().unwrap(),
        trust["release_key"].as_str().unwrap(),
        trust["status_key"].as_str().unwrap(),
        trust["legal_key"].as_str().unwrap(),
    )
}

pub(super) fn route_checks() {
    // Bug: a fresh install has no route to the public registry, or ships pins
    // that differ from the deployment config.
    let builtin = parse_routes(&routes("")).unwrap();
    let builtin = builtin.for_name(TARGET).unwrap();
    let deployed = parse_routes(&routes(&deployed_row())).unwrap();
    let deployed = deployed.for_name(TARGET).unwrap();
    assert_eq!(builtin.origin().to_string(), "https://pkg.hirsel.ai");
    assert!(builtin.preview());
    assert_eq!(builtin.trust_digest(), deployed.trust_digest());
    assert_eq!(builtin.legal_key(), deployed.legal_key());
    // Bug: the built-in route shadows a longer user prefix, or a user prefix
    // drops the built-in default for every other scope.
    let tenant = parse_routes(&routes(&route_row("fixture.test/*", BETA, true, 3))).unwrap();
    assert_eq!(
        tenant.for_name(TARGET).unwrap().origin().to_string(),
        format!("https://{BETA}")
    );
    assert_eq!(
        tenant.for_name("another.test/wrap").unwrap().trust_digest(),
        builtin.trust_digest()
    );

    let rows = route_row("*", "default.test", false, 3)
        + &route_row("fixture.test/*", BETA, false, 3)
        + &route_row("fixture.test/tenant/*", ALPHA, true, 3);
    let text = routes(&rows);
    let client = |fields: &str| {
        text.replace(
            "routes:",
            &format!("host:Some(ClientHost(registry:Some(RegistryClient({fields})))), routes:"),
        )
    };
    for (key, value) in [
        ("fetch_workers", 0),
        ("fetch_workers", u64::MAX),
        ("worker_silence", 0),
    ] {
        let config = client(&format!("{key}:Some({value})"));
        let error = parse_routes(&config).err().unwrap();
        assert!(error.contains(&format!("host.registry.{key}")), "{error}");
    }
    let configured = client(
        "min_age_s:Some(11),witness_fresh_s:Some(12),fetch_workers:Some(1),worker_silence:Some(13)",
    );
    let policy = parse_routes(&configured).unwrap().policy();
    assert_eq!(
        (
            policy.age,
            policy.freshness,
            policy.workers,
            policy.silence.as_secs()
        ),
        (11, 12, 1, 13)
    );
    let routes = parse_routes(&text).unwrap();
    // Bug: the built-in `Global` route survives beside a user `Global` row.
    assert_ne!(
        routes.for_name("another.test/wrap").unwrap().trust_digest(),
        builtin.trust_digest()
    );
    for (name, origin) in [
        (TARGET, ALPHA),
        ("fixture.test/tenant", BETA),
        ("fixture.test/tenant-team/wrap", BETA),
        ("another.test/wrap", "default.test"),
    ] {
        assert_eq!(
            routes.for_name(name).unwrap().origin().to_string(),
            format!("https://{origin}")
        );
    }
    assert!(routes.for_name("fixture.test/tenant/wrap/extra").is_err());
    assert!(
        routes
            .for_pin(TARGET, &Origin::parse("https://beta.test").unwrap())
            .is_err()
    );
    assert!(
        parse_routes(&self::routes(
            &(rows.clone() + &route_row("*", ALPHA, true, 3))
        ))
        .is_err()
    );
    assert!(
        parse_routes(&self::routes(
            &(rows.clone() + &route_row("another.test/*", ALPHA, false, 3))
        ))
        .is_err()
    );
    assert!(parse_routes(&text.replace("Witnessed(first:", "Preview(first:")).is_err());
    assert!(parse_routes(&text.replace("quorum: Preview", "quorum: 1")).is_err());
    assert!(parse_routes(&text.replace("https://alpha.test", "https://alpha.test/path")).is_err());
    let witness = c2sp_key(("another.test/witness", 7, 4)).0;
    assert!(parse_routes(&text.replace(&c2sp_key(witnesses()[1]).0, &witness)).is_err());
}

#[test]
fn public_preview_requires_the_operator_signature_and_release_proof() {
    use hirsel_pkg_registry::registry_verify::{Error, ReleaseClaim};

    let authority = "pkg.hirsel.ai";
    let configured = route("*", authority, true, 3)
        .replace("https://pkg.hirsel.ai", "https://PKG.HIRSEL.AI:443");
    let preview = parse_routes(&configured).unwrap();
    let preview = preview.for_name(TARGET).unwrap();
    assert_eq!(preview.origin().to_string(), "https://pkg.hirsel.ai");
    assert!(preview.preview());

    let witnessed = parse_routes(&route("*", authority, false, 3)).unwrap();
    let witnessed = witnessed.for_name(TARGET).unwrap();
    assert_ne!(preview.trust_digest(), witnessed.trust_digest());

    let root = Root([3; 32]);
    let rows = [release_row(root)];
    let digest = merkle(&rows);
    let log = Log::Release;
    let identity = format!("{TARGET}@1");
    let claim = ReleaseClaim {
        identity: &identity,
        version: "1.2.3",
        root,
        facts: Some([0xbb; 32]),
    };
    let signed = note(authority, log, 1, digest, None);
    let trust = preview.trust(log);
    let head = trust.authenticate(&signed).unwrap();
    assert!(head.is_preview());
    assert_eq!(
        head.release(0, claim, |_| Ok(bundle(&rows)))
            .unwrap()
            .root(),
        root
    );

    let unsigned = format!("{authority}/log\n1\n{}\n\n", b64(&digest));
    assert!(trust.authenticate(unsigned.as_bytes()).is_err());
    let signed_text = std::str::from_utf8(&signed).unwrap();
    let (body, signature) = signed_text.split_once("\n\n").unwrap();
    let (_, data) = signature.trim_end().rsplit_once(' ').unwrap();
    let mut bytes = decode_base64(data).unwrap();
    bytes[4] ^= 1;
    let bad_signature = format!("{body}\n\n— {authority}/log {}\n", b64(&bytes));
    assert_eq!(
        trust.authenticate(bad_signature.as_bytes()).unwrap_err(),
        Error::Signature
    );

    let wrong_digest = note(authority, log, 1, [0; 32], None);
    let wrong_head = trust.authenticate(&wrong_digest).unwrap();
    assert_eq!(
        wrong_head
            .release(0, claim, |_| Ok(bundle(&rows)))
            .unwrap_err(),
        Error::MerkleRoot
    );

    // Bug: the built-in route accepts a checkpoint for the public log that
    // the pinned release key did not sign.
    let builtin = parse_routes(&routes("")).unwrap();
    assert_eq!(
        builtin
            .for_name(TARGET)
            .unwrap()
            .trust(log)
            .authenticate(&signed)
            .unwrap_err(),
        Error::Signature
    );

    let witnessed = witnessed.trust(log);
    let both = note(authority, log, 1, digest, Some(NOW));
    let one = std::str::from_utf8(&both)
        .unwrap()
        .trim_end()
        .rsplit_once('\n')
        .unwrap()
        .0;
    let one = format!("{one}\n");
    assert_eq!(
        witnessed.authenticate(one.as_bytes()).unwrap_err(),
        Error::WitnessQuorum
    );
    assert!(!witnessed.authenticate(&both).unwrap().is_preview());
}
