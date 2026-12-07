use super::*;

#[test]
fn test_runs_resolve_relative_secret_file_grants_against_manifest_dir() {
    let manifest = PathBuf::from("/tmp/certs-pkg/hirsel.hcfg");
    let secret = |parameter: &str, source: cfg::Binding| cfg::Grant::Secret {
        parameter: parameter.to_owned(),
        source,
        policy: "wrap".to_owned(),
    };
    let config = cfg::Tests {
        dependencies: None,
        sources: Vec::new(),
        root_limit: None,
        grants: vec![
            secret("rel_pkg", cfg::Binding::File("fixtures/pkg.key".to_owned())),
            secret(
                "abs_pkg",
                cfg::Binding::File("/etc/certs/abs.key".to_owned()),
            ),
        ],
        runs: vec![(
            "local/pkg@1/laws/override_secret".to_owned(),
            cfg::TestRun {
                root_limit: None,
                place_seed: None,
                open_places: None,
                sealed_creds: None,
                grant_change: Some(cfg::GrantChange::ReplaceAll(vec![
                    secret("rel_run", cfg::Binding::File("fixtures/run.key".to_owned())),
                    secret("env_run", cfg::Binding::Environment("RUN_KEY".to_owned())),
                ])),
            },
        )],
        refusals: None,
    };

    let parsed = TestRuns::from_config(&config, &manifest).expect("test runs decode");
    assert_eq!(
        parsed.package.grants.secrets[0].source().text(),
        "file:/tmp/certs-pkg/fixtures/pkg.key"
    );
    assert_eq!(
        parsed.package.grants.secrets[1].source().text(),
        "file:/etc/certs/abs.key"
    );
    let run = &parsed.named[&DefPath::from_full("local/pkg@1/laws/override_secret").unwrap()];
    assert_eq!(
        run.grants.secrets[0].source().text(),
        "file:/tmp/certs-pkg/fixtures/run.key"
    );
    assert_eq!(run.grants.secrets[1].source().text(), "env:RUN_KEY");
}

#[test]
fn test_runs_open_places_parses_and_refuses_bad_entries() {
    let manifest = PathBuf::from("/tmp/open-places-pkg/hirsel.hcfg");
    let make = |open_places: Option<Vec<String>>| cfg::Tests {
        dependencies: None,
        sources: Vec::new(),
        root_limit: None,
        grants: Vec::new(),
        runs: vec![(
            "local/pkg@1/laws/open_class".to_owned(),
            cfg::TestRun {
                root_limit: None,
                place_seed: None,
                open_places,
                sealed_creds: None,
                grant_change: None,
            },
        )],
        refusals: None,
    };
    let test = DefPath::from_full("local/pkg@1/laws/open_class").unwrap();
    let parsed = TestRuns::from_config(
        &make(Some(vec!["apps".to_owned(), "workers".to_owned()])),
        &manifest,
    )
    .expect("valid open_places");
    assert_eq!(parsed.open_places(&test), &["apps", "workers"]);
    assert!(
        TestRuns::from_config(&make(Some(vec!["".to_owned()])), &manifest).is_err(),
        "empty parameter name must be refused"
    );
    assert!(
        TestRuns::from_config(
            &make(Some(vec!["apps".to_owned(), "apps".to_owned()])),
            &manifest,
        )
        .is_err(),
        "duplicate parameter name must be refused"
    );
}

#[test]
fn test_runs_sealed_creds_parses_and_refuses_bad_entries() {
    let manifest = PathBuf::from("/tmp/sealed-creds-pkg/hirsel.hcfg");
    let make = |grants: Vec<cfg::Grant>, sealed_creds: Option<Vec<(String, String)>>| cfg::Tests {
        dependencies: None,
        sources: Vec::new(),
        root_limit: None,
        grants,
        runs: vec![(
            "local/pkg@1/laws/with_cred".to_owned(),
            cfg::TestRun {
                root_limit: None,
                place_seed: None,
                open_places: None,
                sealed_creds,
                grant_change: None,
            },
        )],
        refusals: None,
    };
    let sealed_grant = cfg::Grant::Cred {
        parameter: "credential".to_owned(),
        source: "sealed:law".to_owned(),
        policy: "kdf".to_owned(),
    };
    let imds_grant = cfg::Grant::Cred {
        parameter: "credential".to_owned(),
        source: "imds:127.0.0.1:8123".to_owned(),
        policy: "kdf".to_owned(),
    };
    let test = DefPath::from_full("local/pkg@1/laws/with_cred").unwrap();
    let parsed = TestRuns::from_config(
        &make(
            vec![sealed_grant.clone()],
            Some(vec![(
                "credential".to_owned(),
                "fixtures/cred.json".to_owned(),
            )]),
        ),
        &manifest,
    )
    .expect("valid sealed_creds");
    assert_eq!(
        parsed
            .sealed_creds(&test)
            .and_then(|m| m.get("credential"))
            .map(PathBuf::as_path),
        Some(Path::new("/tmp/sealed-creds-pkg/fixtures/cred.json"))
    );
    assert!(
        TestRuns::from_config(
            &make(
                vec![imds_grant],
                Some(vec![(
                    "credential".to_owned(),
                    "fixtures/cred.json".to_owned(),
                )]),
            ),
            &manifest,
        )
        .is_err(),
        "non-sealed Cred grant must be refused"
    );
    assert!(
        TestRuns::from_config(
            &make(
                Vec::new(),
                Some(vec![(
                    "credential".to_owned(),
                    "fixtures/cred.json".to_owned(),
                )]),
            ),
            &manifest,
        )
        .is_err(),
        "missing Cred grant must be refused"
    );
    assert!(
        TestRuns::from_config(
            &make(
                vec![sealed_grant],
                Some(vec![("credential".to_owned(), String::new())]),
            ),
            &manifest,
        )
        .is_err(),
        "empty fixture path must be refused"
    );
}
