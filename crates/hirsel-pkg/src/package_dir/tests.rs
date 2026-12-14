use super::*;

#[test]
fn comptime_policy_matches_workspace_and_packed_inputs() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.hirsel"), "pub fn f() {}\n").unwrap();
    let capture = |field: &str| {
        let text = format!(
            r#"pkg_v1.Package(name: "fixture.test/demo", version: "1.0.0", min_hirsel: "0.5.0", charge: ChargeV1, sources: [("a.hirsel", "a")], dependencies: []{field})"#
        );
        std::fs::write(dir.path().join(MANIFEST), text).unwrap();
        let workspace = crate::package_workspace::Workspace::discover(dir.path())
            .unwrap()
            .unwrap();
        let member = workspace.members.values().next().unwrap();
        let (root, bytes) = member.content.inventory().unwrap().encode().unwrap();
        let packed = Content::decode_as(&bytes.into(), false).unwrap();
        let input = PackageDir::manifest_from_content(
            &packed,
            None,
            Some(root),
            content_bindings(&packed),
            None,
        );
        assert_eq!(input.comptime, member.package.comptime);
        (root, input.comptime)
    };
    let default = capture("");
    assert_eq!(
        default,
        capture(
            ", comptime: Some(Comptime(steps: 16777216, bytes: 67108864, activations: 4096, package_steps: 33554432))"
        )
    );
    let mut roots = std::collections::BTreeSet::from([default.0]);
    for field in [
        "steps: 0",
        "bytes: 18446744073709551615",
        "activations: 4294967295",
        "package_steps: 1",
    ] {
        let (root, policy) = capture(&format!(", comptime: Some(Comptime({field}))"));
        assert!(roots.insert(root));
        assert_ne!(policy, default.1);
    }
}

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

#[test]
fn suite_grant_deltas_expand_loopback_after_applying_typed_changes() {
    let loopback = cfg::Grant::Net(cfg::NetRule::Loopback);
    let suite = cfg::Grant::Dir("fixtures".into());
    let run = |change| cfg::TestRun {
        root_limit: None,
        place_seed: None,
        open_places: None,
        sealed_creds: None,
        grant_change: Some(change),
    };
    let add = "local/pkg@1/laws/add";
    let remove = "local/pkg@1/laws/remove";
    let config = cfg::Tests {
        dependencies: None,
        sources: vec![],
        root_limit: None,
        grants: vec![suite.clone(), loopback.clone()],
        runs: vec![
            (
                add.into(),
                run(cfg::GrantChange::Add(vec![
                    suite,
                    loopback.clone(),
                    cfg::Grant::Dir("extra".into()),
                ])),
            ),
            (remove.into(), run(cfg::GrantChange::Remove(vec![loopback]))),
        ],
        refusals: None,
    };
    let runs = TestRuns::from_config(&config, Path::new("/tmp/pkg/hirsel.hcfg")).unwrap();
    let added = &runs.named[&DefPath::from_full(add).unwrap()].grants;
    let removed = &runs.named[&DefPath::from_full(remove).unwrap()].grants;
    let expected = hirsel_core_net::NetGrant::parse([
        "Listen 127.0.0.0/8 0-65535",
        "Connect 127.0.0.0/8 0-65535",
    ])
    .unwrap();
    assert_eq!(added.net_rules, expected.rules);
    assert_eq!(added.directories, ["fixtures", "extra"]);
    assert!(removed.net_rules.is_empty());
    assert_eq!(removed.directories, ["fixtures"]);
    assert_eq!(runs.package.grants.net_rules, expected.rules);
}

#[test]
fn run_reads_manifest_exec_policy_from_the_package_directory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("profiles.hcfg"),
        format!(
            r#"exec_v1.Policy(install: None, profiles: [("index", Profile(image: "/usr/bin/indexer", sha256: "{}", argv0: "indexer", args: [[]], env: [], dirs: [("work", "/tmp")]))])"#,
            "0".repeat(64)
        ),
    )
    .unwrap();
    // The invocation's working directory is elsewhere; only the package holds the policy.
    assert!(!Path::new("profiles.hcfg").exists());
    let bound = |command: &str, invocation: &[&str]| {
        let mut app = PackageDir::convention(dir.path()).unwrap();
        app.manifest = Some(dir.path().to_owned());
        app.program = Some(
            ProgramGrants::new(vec![cfg::Grant::Exec {
                policy: "profiles.hcfg".into(),
                profiles: vec!["index".into()],
            }])
            .unwrap(),
        );
        let mut grants = Grants::default();
        for grant in invocation {
            grants.grant(grant).unwrap();
        }
        app.program_grants(command, &mut grants).unwrap();
        grants.exec
    };
    let run = bound("run", &[]);
    assert_eq!(
        run[0].base,
        crate::exec_binding::PolicyBase::Workdir(dir.path().to_owned())
    );
    assert!(run[0].digest().is_ok(), "{:?}", run[0].digest());
    // A built image keeps the launch-relative base, and an invocation binding stays the
    // invoker's own.
    assert_eq!(
        bound("build", &[])[0].base,
        crate::exec_binding::PolicyBase::Cwd
    );
    let replaced = bound("run", &["Exec=other.hcfg index"]);
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].base, crate::exec_binding::PolicyBase::Cwd);
    assert_eq!(replaced[0].request.file, "other.hcfg");
}
