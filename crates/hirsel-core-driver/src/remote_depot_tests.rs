use crate::store::remote::Remote;
use hirsel_pkg::package_store::Transport;

#[test]
fn sealed_bearer_binding_refuses_the_depot_session() {
    let cache = tempfile::tempdir().unwrap();
    for field in ["read_auth", "write_auth"] {
        let config = hirsel_pkg::user_config::decode(
            format!(
                r#"user_v1.Config(contexts: [], routes: [], cache: Some(Remote(
                    url: "https://cache.invalid", trusted: ["{}"], trusted_checkers: [],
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
