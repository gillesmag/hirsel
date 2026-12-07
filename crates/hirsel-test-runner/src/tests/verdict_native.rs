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

#[test]
fn no_cache_write_never_mutates_stores_or_loads_write_auth() {
    use hirsel_core_net::key_wrap;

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
        "@test fn no_write_law() -> Result[(), ()] { Ok(()) }\n",
    );
    let (status, stdout, stderr) = driver.run(&law, &["lock", "app"]);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");

    let depot = law.path("depot");
    std::fs::create_dir_all(&depot).unwrap();
    let url = format!("file://{}", depot.display());
    let key_bytes = key_wrap::ed25519_generate();
    let key_path = law.path("tester.pk8");
    std::fs::write(&key_path, &key_bytes).unwrap();
    let pub_hex = hirsel_core_ids::hex::encode(&key_wrap::ed25519_public(&key_bytes).unwrap());

    // Writer publishes a signed Sentinel verdict to the file:// depot.
    let writer_cfg = law.path("writer-config/hirsel");
    std::fs::create_dir_all(&writer_cfg).unwrap();
    std::fs::write(
        writer_cfg.join("config.hcfg"),
        format!(
            r#"user_v1.Config(routes: [], cache: Some(Remote(url: {url:?}, trusted: [], trusted_checkers: [], trusted_testers: [Tester(key: {pub_hex:?}, tier: Sentinel)], verdict_epochs: [], signing_key: Some({key_path:?}), settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))"#
        ),
    )
    .unwrap();
    let writer_args = law.request_args(
        &[
            "test",
            "app",
            "--json",
            "--test-cache",
            law.path("writer-passes").to_str().unwrap(),
        ],
        "packages",
    );
    let out = std::process::Command::new(driver.executable())
        .args(&writer_args)
        .current_dir(law.path("."))
        .env("XDG_CACHE_HOME", law.path("writer-cache"))
        .env("XDG_CONFIG_HOME", law.path("writer-config"))
        .env("XDG_STATE_HOME", law.path("writer-state"))
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "writer: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // Reader has an unset write_auth env var and a non-existent pass cache dir.
    // `--no-cache-write` must not abort on missing write_auth, must still hit
    // the remote verdict in memory, and must write zero files into `--test-cache`
    // or the depot metadata cache in `XDG_CACHE_HOME`.
    let reader_cfg = law.path("reader-config/hirsel");
    std::fs::create_dir_all(&reader_cfg).unwrap();
    std::fs::write(
        reader_cfg.join("config.hcfg"),
        format!(
            r#"user_v1.Config(routes: [], cache: Some(Remote(url: {url:?}, trusted: [], trusted_checkers: [], trusted_testers: [Tester(key: {pub_hex:?}, tier: Sentinel)], verdict_epochs: [], write_auth: Some(Bearer(Environment("HIRSEL_MISSING_B3_WRITE_TOKEN"))), settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))"#
        ),
    )
    .unwrap();
    let reader_passes = law.path("reader-passes-absent");
    let reader_cache = law.path("reader-cache");
    let reader_args = law.request_args(
        &[
            "test",
            "app",
            "--json",
            "--no-cache-write",
            "--test-cache",
            reader_passes.to_str().unwrap(),
        ],
        "packages",
    );
    let out = std::process::Command::new(driver.executable())
        .args(&reader_args)
        .current_dir(law.path("."))
        .env("XDG_CACHE_HOME", &reader_cache)
        .env("XDG_CONFIG_HOME", law.path("reader-config"))
        .env("XDG_STATE_HOME", law.path("reader-state"))
        .env_remove("HIRSEL_MISSING_B3_WRITE_TOKEN")
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "reader failed: {stdout}\n{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(doc["result"]["tests"][0]["source"], "cached", "{doc}");
    assert!(
        !reader_passes.exists(),
        "--no-cache-write created --test-cache directory: {}",
        reader_passes.display()
    );
    let stats_out = std::process::Command::new(driver.executable())
        .args(["cache", "stats", "--json"])
        .current_dir(law.path("."))
        .env("XDG_CACHE_HOME", &reader_cache)
        .env("XDG_CONFIG_HOME", law.path("reader-config"))
        .env("XDG_STATE_HOME", law.path("reader-state"))
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .unwrap();
    assert!(
        stats_out.status.success(),
        "cache stats failed: {}",
        String::from_utf8_lossy(&stats_out.stderr)
    );
    let stats_json = String::from_utf8_lossy(&stats_out.stdout);
    assert!(
        !stats_json.contains("\"depot\""),
        "--no-cache-write persisted depot metadata into store: {stats_json}"
    );

    // An existing pass store with `--no-cache-write --rerun` must not write any
    // Failures packs, locks, or new pass records.
    let existing = law.path("existing-passes");
    let _ = super::TestCache::open(&existing).unwrap();
    let before: Vec<_> = std::fs::read_dir(&existing)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let rerun_args = law.request_args(
        &[
            "test",
            "app",
            "--json",
            "--no-cache-write",
            "--rerun",
            "--test-cache",
            existing.to_str().unwrap(),
        ],
        "packages",
    );
    let out = std::process::Command::new(driver.executable())
        .args(&rerun_args)
        .current_dir(law.path("."))
        .env("XDG_CACHE_HOME", law.path("rerun-cache"))
        .env("XDG_CONFIG_HOME", law.path("empty-config"))
        .env("XDG_STATE_HOME", law.path("rerun-state"))
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "rerun failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let after: Vec<_> = std::fs::read_dir(&existing)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        before, after,
        "--no-cache-write mutated existing --test-cache"
    );

    // An HTTP remote with an unset `write_auth` env var must not abort under
    // `--no-cache-write` (even when online so `Endpoint::new` actually runs).
    let https_cfg = law.path("https-config/hirsel");
    std::fs::create_dir_all(&https_cfg).unwrap();
    std::fs::write(
        https_cfg.join("config.hcfg"),
        format!(
            r#"user_v1.Config(routes: [], cache: Some(Remote(url: "http://127.0.0.1:1", trusted: [], trusted_checkers: [], trusted_testers: [Tester(key: {pub_hex:?}, tier: Sentinel)], verdict_epochs: [], write_auth: Some(Bearer(Environment("HIRSEL_MISSING_B3_WRITE_TOKEN"))), settings: Some(RemoteSettings(connect_s: Some(1), read_s: Some(1), record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))"#
        ),
    )
    .unwrap();
    let https_args = law.request_args(
        &[
            "test",
            "app",
            "--json",
            "--no-cache-write",
            "--test-cache",
            law.path("https-passes-absent").to_str().unwrap(),
        ],
        "packages",
    );
    let out = std::process::Command::new(driver.executable())
        .args(&https_args)
        .current_dir(law.path("."))
        .env("XDG_CACHE_HOME", law.path("https-cache"))
        .env("XDG_CONFIG_HOME", law.path("https-config"))
        .env("XDG_STATE_HOME", law.path("https-state"))
        .env_remove("HIRSEL_MISSING_B3_WRITE_TOKEN")
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "https --no-cache-write failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn ephemeral_cached_verdict_does_not_shadow_sentinel_verdict() {
    use hirsel_core_net::key_wrap;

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
        "@test fn tier_shadow_law() -> Result[(), ()] { Ok(()) }\n",
    );
    let (status, stdout, stderr) = driver.run(&law, &["lock", "app"]);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");

    let depot = law.path("depot");
    std::fs::create_dir_all(&depot).unwrap();
    let url = format!("file://{}", depot.display());
    let key_bytes = key_wrap::ed25519_generate();
    let key_path = law.path("tester.pk8");
    std::fs::write(&key_path, &key_bytes).unwrap();
    let pub_hex = hirsel_core_ids::hex::encode(&key_wrap::ed25519_public(&key_bytes).unwrap());

    let write_cfg = |dir: &Path, ns: Option<&str>, sign: bool| {
        let cfg = dir.join("hirsel");
        std::fs::create_dir_all(&cfg).unwrap();
        let ns_str = ns.map_or_else(|| "None".into(), |n| format!("Some({n:?})"));
        let sign_str = if sign {
            format!("Some({key_path:?})")
        } else {
            "None".into()
        };
        std::fs::write(
            cfg.join("config.hcfg"),
            format!(
                r#"user_v1.Config(routes: [], cache: Some(Remote(url: {url:?}, namespace: {ns_str}, trusted: [], trusted_checkers: [], trusted_testers: [Tester(key: {pub_hex:?}, tier: Sentinel)], verdict_epochs: [], signing_key: {sign_str}, settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))"#
            ),
        )
        .unwrap();
    };
    let run = |cfg: &Path, passes: &Path, cache: &Path| -> String {
        let args = law.request_args(
            &[
                "test",
                "app",
                "--json",
                "--test-cache",
                passes.to_str().unwrap(),
            ],
            "packages",
        );
        let out = std::process::Command::new(driver.executable())
            .args(&args)
            .current_dir(law.path("."))
            .env("XDG_CACHE_HOME", cache)
            .env("XDG_CONFIG_HOME", cfg)
            .env("XDG_STATE_HOME", law.path("state"))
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

    // Publish an Ephemeral verdict to e/pr-1/ and a Sentinel verdict to m/.
    let w_eph = law.path("w-eph-cfg");
    write_cfg(&w_eph, Some("pr-1"), true);
    assert_eq!(
        run(&w_eph, &law.path("w-eph-passes"), &law.path("w-eph-cache")),
        "executed"
    );
    let w_sent = law.path("w-sent-cfg");
    write_cfg(&w_sent, None, true);
    assert_eq!(
        run(
            &w_sent,
            &law.path("w-sent-passes"),
            &law.path("w-sent-cache")
        ),
        "executed"
    );

    // Reader first hits the Ephemeral verdict under pr-1 (caching it locally
    // under origin(T)), then switches to Sentinel (namespace: None) sharing the
    // same local passes dir: it must re-fetch and hit the Sentinel verdict in m/.
    let r_passes = law.path("r-passes");
    let r_cache = law.path("r-cache");
    let r_cfg = law.path("r-cfg");
    write_cfg(&r_cfg, Some("pr-1"), false);
    assert_eq!(run(&r_cfg, &r_passes, &r_cache), "cached");
    write_cfg(&r_cfg, None, false);
    assert_eq!(run(&r_cfg, &r_passes, &r_cache), "cached");
}

#[test]
fn two_level_proxy_skips_reach_on_warm_hit_and_stays_prog4_stable() {
    use crate::test_run::{Runner, Source, TestCache};
    use hirsel_core_driver::meter::law_report;

    if std::env::var_os("LD_LIBRARY_PATH").is_some() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.env_remove("LD_LIBRARY_PATH");
        hirsel_test_platform::process::run_exactly(
            child,
            "test_run::tests::two_level_proxy_skips_reach_on_warm_hit_and_stays_prog4_stable",
        );
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let check = |src: &str| {
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(prog4_request(src, dir.path()), &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        product
    };
    let test = DefPath::from_full("app@1/main/proxy_law").unwrap();
    let base = native_options(Backend::Cranelift, dir.path());
    let cache = TestCache::open(&dir.path().join("passes")).unwrap();

    let run_measured = |product: &hirsel_core_driver::CheckProduct,
                        opts: &hirsel_core_driver::NativeOptions,
                        cache: &TestCache,
                        tag: &str|
     -> (Source, usize) {
        let log = dir.path().join(format!("meter-{tag}.jsonl"));
        std::fs::File::create(&log).unwrap();
        let report = law_report::Report::open(&log).unwrap();
        let (outcome, source) = {
            let _scope = law_report::enter(Some(report));
            TestProduct(product)
                .run_test_reusing(&test, opts, None, &Runner::Native, Some(cache), false)
                .unwrap()
        };
        assert!(outcome.passed(), "{tag}: {outcome:?}");
        let lines = std::fs::read_to_string(&log).unwrap();
        let reaches = lines
            .lines()
            .filter(|l| l.contains("\"compile_check\""))
            .count();
        (source, reaches)
    };

    // 1. Cold run compiles, executes, and records both the pass and its proxy.
    let p1 = check("@test fn proxy_law() -> Result[(), ()] { Ok(()) }\n");
    let (s1, r1) = run_measured(&p1, &base, &cache, "cold");
    assert_eq!(s1, Source::Executed);
    assert!(r1 > 0, "cold run should perform reach");

    // 2. Warm hit with unchanged snapshot must serve via proxy with zero reach.
    let (s2, r2) = run_measured(&p1, &base, &cache, "warm");
    assert_eq!(s2, Source::Cached);
    assert_eq!(r2, 0, "warm proxy hit must bypass checked_test_launch");

    // 3. PROG-4 edit to an unrelated function below `proxy_law` changes
    // snapshot without shifting `proxy_law`'s source positions -> proxy miss,
    // falls back to reach, STILL hits the pass cache, and refreshes the proxy.
    let p2 =
        check("@test fn proxy_law() -> Result[(), ()] { Ok(()) }\nfn unrelated() -> i64 { 42 }\n");
    assert_ne!(p1.snapshot, p2.snapshot);
    let (s3, r3) = run_measured(&p2, &base, &cache, "prog4-miss");
    assert_eq!(s3, Source::Cached);
    assert!(r3 > 0, "changed snapshot must fall back to reach");
    let (s4, r4) = run_measured(&p2, &base, &cache, "prog4-warm");
    assert_eq!(s4, Source::Cached);
    assert_eq!(r4, 0, "refreshed proxy must bypass reach on second hit");

    // 4. Epoch bump invalidates the pass even when the proxy matches.
    let mut bumped = base.clone();
    bumped.verdict_epochs.insert("host".into(), 1);
    let (s5, _) = run_measured(&p2, &bumped, &cache, "epoch-bump");
    assert_eq!(s5, Source::Executed);

    // 5. --no-cache-write reads through fallback without persisting a proxy.
    let p3 = check(
        "@test fn proxy_law() -> Result[(), ()] { Ok(()) }\nfn another_unrelated() -> i64 { 7 }\n",
    );
    let ro = cache.clone().without_writes();
    let (s6, r6) = run_measured(&p3, &base, &ro, "ro-1");
    assert_eq!(s6, Source::Cached);
    assert!(r6 > 0);
    let (s7, r7) = run_measured(&p3, &base, &ro, "ro-2");
    assert_eq!(s7, Source::Cached);
    assert!(r7 > 0, "--no-cache-write must not write a proxy entry");

    // 6. Changing the test body invalidates both proxy and pass.
    let p4 = check("@test fn proxy_law() -> Result[(), ()] {\n    assert(true)\n    Ok(())\n}\n");
    let (s8, _) = run_measured(&p4, &base, &cache, "body-edit");
    assert_eq!(s8, Source::Executed);
}
