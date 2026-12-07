#[test]
fn offline_http_remote_still_honors_verdict_epochs() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(16777216), grants: [], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        "@test fn offline_epoch_law() -> Result[(), ()] { Ok(()) }\n",
    );
    let (status, stdout, stderr) = driver.run(&law, &["lock", "app"]);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");

    let config_home = law.path("config");
    let cache_home = law.path("cache");
    let state_home = law.path("state");
    let write_cfg = |epoch: u64| {
        let dir = config_home.join("hirsel");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.hcfg"),
            format!(
                r#"user_v1.Config(routes: [], cache: Some(Remote(url: "https://cache.invalid", trusted: [], trusted_checkers: [], trusted_testers: [], verdict_epochs: [VerdictEpoch(domain: "host", epoch: {epoch})], signing_key: None, settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))"#
            ),
        )
        .unwrap();
    };
    let run_test = |extra: &[&str]| -> String {
        let mut raw = vec!["test", "app", "--json"];
        raw.extend(extra);
        let args = law.request_args(&raw, "packages");
        let out = std::process::Command::new(driver.executable())
            .args(&args)
            .current_dir(law.path("."))
            .env("XDG_CACHE_HOME", &cache_home)
            .env("XDG_CONFIG_HOME", &config_home)
            .env("XDG_STATE_HOME", &state_home)
            .env_remove("LD_LIBRARY_PATH")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stdout}\n{stderr}");
        let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        doc["result"]["tests"][0]["source"]
            .as_str()
            .unwrap()
            .to_owned()
    };

    write_cfg(0);
    assert_eq!(run_test(&["--offline"]), "executed");
    assert_eq!(run_test(&["--offline"]), "cached");

    // Bumping `host` epoch must invalidate the local pass cache even under
    // `--offline` / `--frozen` where the HTTP remote session is skipped.
    write_cfg(1);
    assert_eq!(run_test(&["--offline"]), "executed");
    assert_eq!(run_test(&["--frozen"]), "cached");

    write_cfg(2);
    assert_eq!(run_test(&["--frozen"]), "executed");
}
