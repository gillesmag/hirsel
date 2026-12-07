use crate::remote::Remote;
use hirsel_config_schema::user_v1::{Tester, Tier};
use hirsel_pkg::package_store::Transport;

#[test]
fn sealed_bearer_binding_refuses_the_depot_session() {
    let cache = tempfile::tempdir().unwrap();
    for field in ["read_auth", "write_auth"] {
        let config = hirsel_config_schema::user_config::decode(
            format!(
                r#"user_v1.Config(routes: [], cache: Some(Remote(
                    url: "https://cache.invalid", trusted: ["{}"], trusted_checkers: [], trusted_testers: [], verdict_epochs: [],
                    {field}: Some(Bearer(Sealed("depot-token"))),
                    settings: Some(RemoteSettings(record_bytes: Some(4096),
                        blob_bytes: Some(4096), work_bytes: Some(65536))))))"#,
                "01".repeat(32),
            )
            .as_bytes(),
        )
        .unwrap();
        let result = Remote::new(
            config.cache.unwrap(),
            &Transport::online(),
            Default::default(),
            hirsel_compiler_id::IDENTITY,
            cache.path(),
        );
        assert_eq!(
            result.err().as_deref(),
            Some("sealed depot tokens are not supported; use env or file binding"),
            "{field}"
        );
    }
}

#[test]
fn depot_reader_refuses_key_reuse_across_all_three_roles() {
    let cache = tempfile::tempdir().unwrap();
    let config = hirsel_config_schema::user_config::decode(r#"user_v1.Config(routes: [],
        cache: Some(Remote(url: "https://cache.invalid", trusted: [], trusted_checkers: [], trusted_testers: [], verdict_epochs: [],
            settings: Some(RemoteSettings(record_bytes: Some(4096), blob_bytes: Some(4096), work_bytes: Some(65536))))))"#.as_bytes())
        .unwrap().cache.unwrap();
    let key = "ab".repeat(32);
    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        let mut config = config.clone();
        for (role, key) in [(a, key.clone()), (b, key.to_uppercase())] {
            match role {
                0 => config.trusted.push(key),
                1 => config.trusted_checkers.push(key),
                _ => config.trusted_testers.push(Tester {
                    key,
                    tier: Tier::Sentinel,
                }),
            }
        }
        for transport in [Transport::offline(), Transport::online()] {
            let result = Remote::new(
                config.clone(),
                &transport,
                Default::default(),
                hirsel_compiler_id::IDENTITY,
                cache.path(),
            );
            assert!(
                result
                    .err()
                    .is_some_and(|error| error.contains("only one role")),
                "roles {a} and {b}"
            );
        }
    }
}

#[test]
fn verdict_domain_rejects_leading_zero_versions() {
    use crate::remote::verdict::Domain;
    assert!("tool:lean-v01".parse::<Domain>().is_err());
    assert!("tool:lean-v00".parse::<Domain>().is_err());
    assert_eq!(
        "tool:lean-v0".parse::<Domain>().unwrap().to_string(),
        "tool:lean-v0"
    );
    assert_eq!(
        "tool:lean-v1".parse::<Domain>().unwrap().to_string(),
        "tool:lean-v1"
    );
    let cache = tempfile::tempdir().unwrap();
    let config = hirsel_config_schema::user_config::decode(
        format!(
            r#"user_v1.Config(routes: [], cache: Some(Remote(
                url: "https://cache.invalid", trusted: [], trusted_checkers: [],
                trusted_testers: [Tester(key: "{}", tier: Sentinel)],
                verdict_epochs: [VerdictEpoch(domain: "tool:lean-v01", epoch: 5)],
                settings: Some(RemoteSettings(record_bytes: Some(4096),
                    blob_bytes: Some(4096), work_bytes: Some(65536))))))"#,
            "01".repeat(32),
        )
        .as_bytes(),
    )
    .unwrap()
    .cache
    .unwrap();
    assert!(
        Remote::new(
            config,
            &Transport::online(),
            Default::default(),
            hirsel_compiler_id::IDENTITY,
            cache.path(),
        )
        .is_err()
    );
}
