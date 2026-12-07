#[test]
fn cache_verdict_cli_roundtrips_tool_domains_and_enforces_s3_s4() {
    use hirsel_core_driver::remote::{
        Basis,
        verdict::{Blob, Domain, Evidence, Metrics, Outcome, Record},
    };
    use hirsel_core_ids::encoding;
    use hirsel_core_net::key_wrap;
    use std::collections::{BTreeMap, BTreeSet};

    fn encode<T: serde::Serialize>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        encoding::write_fixed_vec(&mut out, value).unwrap();
        out
    }

    // --- S3: Record::parse semantic & canonicality checks ---
    let empty_blob = Blob::of(b"");
    let ev = Evidence {
        stdout: empty_blob,
        stderr: empty_blob,
        laws: empty_blob,
        coverage: empty_blob,
    };
    let good = Record::new(
        ContentHash::of_bytes(b"k"),
        ContentHash::of_bytes(b"c"),
        Domain::Tool {
            name: "tlc".into(),
            version: 1,
        },
        0,
        Basis::default(),
        Outcome::Proved {
            axioms: BTreeSet::from(["Quot.sound".into(), "propext".into()]),
        },
        Metrics {
            original_wall_ms: 42,
        },
        ev,
    );
    let good_bytes = encode(&good);
    assert!(
        Record::parse(&good_bytes).is_some(),
        "valid record must parse"
    );

    let mut bad_domain = good.clone();
    bad_domain.domain = Domain::Tool {
        name: "BAD_UPPER".into(),
        version: 1,
    };
    assert!(
        Record::parse(&encode(&bad_domain)).is_none(),
        "S3: invalid tool domain name must be rejected"
    );

    let mut bad_label = good.clone();
    bad_label.outcome = Outcome::RefutedExpected {
        label: String::new(),
        depth: None,
    };
    assert!(
        Record::parse(&encode(&bad_label)).is_none(),
        "S3: empty RefutedExpected label must be rejected"
    );

    let mut bad_sampled = good.clone();
    bad_sampled.outcome = Outcome::Sampled {
        seeds_lo: 10,
        seeds_hi: 5,
        law: ContentHash::of_bytes(b"law"),
    };
    assert!(
        Record::parse(&encode(&bad_sampled)).is_none(),
        "S3: Sampled with seeds_lo > seeds_hi must be rejected"
    );

    let needle = encode(&vec!["Quot.sound", "propext"]);
    let swapped = encode(&vec!["propext", "Quot.sound"]);
    let pos = good_bytes
        .windows(needle.len())
        .position(|w| w == needle.as_slice())
        .expect("canonical axiom bytes present");
    let mut non_canonical = good_bytes.clone();
    non_canonical[pos..pos + needle.len()].copy_from_slice(&swapped);
    assert!(
        Record::parse(&non_canonical).is_none(),
        "S3: non-canonical unsorted BTreeSet wire bytes must be rejected"
    );

    // --- S4: Ephemeral signer refused on m/ (namespace: None) ---
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    let depot = law.path("depot");
    std::fs::create_dir_all(&depot).unwrap();
    let url = format!("file://{}", depot.display());
    let key_bytes = key_wrap::ed25519_generate();
    let key_path = law.path("tester.pk8");
    std::fs::write(&key_path, &key_bytes).unwrap();
    let pub_hex = hirsel_core_ids::hex::encode(&key_wrap::ed25519_public(&key_bytes).unwrap());

    let run_cli = |args: &[&str], cfg: &Path, cache: &Path| {
        std::process::Command::new(driver.executable())
            .args(args)
            .current_dir(law.path("."))
            .env("XDG_CACHE_HOME", cache)
            .env("XDG_CONFIG_HOME", cfg)
            .env("XDG_STATE_HOME", law.path("state"))
            .env_remove("LD_LIBRARY_PATH")
            .output()
            .unwrap()
    };

    let bad_s4_cfg = law.path("bad-s4-cfg");
    std::fs::create_dir_all(bad_s4_cfg.join("hirsel")).unwrap();
    std::fs::write(
        bad_s4_cfg.join("hirsel/config.hcfg"),
        format!(
            r#"user_v1.Config(routes: [], cache: Some(Remote(url: {url:?}, namespace: None, trusted: [], trusted_checkers: [], trusted_testers: [Tester(key: {pub_hex:?}, tier: Ephemeral)], verdict_epochs: [], signing_key: Some({key_path:?}), settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))"#
        ),
    )
    .unwrap();
    let bad_s4_out = run_cli(
        &["cache", "info", "--json"],
        &bad_s4_cfg,
        &law.path("s4-cache"),
    );
    assert!(
        !bad_s4_out.status.success(),
        "S4: Ephemeral-listed signing_key must be refused when writing to m/ (namespace: None): {}\n{}",
        String::from_utf8_lossy(&bad_s4_out.stdout),
        String::from_utf8_lossy(&bad_s4_out.stderr)
    );

    // --- Item 7: `hirsel cache verdict put/get` CLI contract + S4 e/ export boundary ---

    let empty_cfg = law.path("empty-cfg");
    let local_cache = law.path("local-cache");
    let local_passes = law.path("local-passes");
    let key1 = ContentHash::of_bytes(b"tlc-cell-1").to_string();
    let cfg1 = ContentHash::of_bytes(b"tlc-cfg-1").to_string();
    let stdout_in = law.path("tlc.stdout");
    let stderr_in = law.path("tlc.stderr");
    std::fs::write(
        &stdout_in,
        b"Model checking completed. No error has been found.\n",
    )
    .unwrap();
    std::fs::write(&stderr_in, b"").unwrap();

    // 1. Local put + get for tool:tlc-v1 (Exhaustive)
    let mut witnesses = BTreeMap::new();
    witnesses.insert("quorum_reached".to_owned(), 12u64);
    let exhaustive_json = serde_json::to_string(&Outcome::Exhaustive {
        states: 4096,
        edges: 12288,
        depth: 19,
        witnesses,
    })
    .unwrap();
    let out = run_cli(
        &[
            "cache",
            "verdict",
            "put",
            "--domain",
            "tool:tlc-v1",
            "--key",
            &key1,
            "--config",
            &cfg1,
            "--outcome",
            &exhaustive_json,
            "--wall-ms",
            "4321",
            "--stdout",
            stdout_in.to_str().unwrap(),
            "--stderr",
            stderr_in.to_str().unwrap(),
            "--test-cache",
            local_passes.to_str().unwrap(),
            "--json",
        ],
        &empty_cfg,
        &local_cache,
    );
    assert!(
        out.status.success(),
        "local put failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let stdout_out = law.path("tlc.got.stdout");
    let stderr_out = law.path("tlc.got.stderr");
    let out = run_cli(
        &[
            "cache",
            "verdict",
            "get",
            "--domain",
            "tool:tlc-v1",
            "--key",
            &key1,
            "--config",
            &cfg1,
            "--stdout",
            stdout_out.to_str().unwrap(),
            "--stderr",
            stderr_out.to_str().unwrap(),
            "--test-cache",
            local_passes.to_str().unwrap(),
            "--json",
        ],
        &empty_cfg,
        &local_cache,
    );
    assert!(
        out.status.success(),
        "local get failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let reply: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["v"], 2);
    assert_eq!(reply["exit"], 0);
    let got = &reply["result"];
    assert_eq!(got["hit"], true);
    assert_eq!(got["domain"], "tool:tlc-v1");
    assert_eq!(got["tier"], "local");
    assert_eq!(got["metrics"]["original_wall_ms"], 4321);
    assert_eq!(
        std::fs::read(&stdout_out).unwrap(),
        b"Model checking completed. No error has been found.\n"
    );

    // 2. Local get with --tier sentinel must miss a local-only verdict (exit 1).
    let out = run_cli(
        &[
            "cache",
            "verdict",
            "get",
            "--domain",
            "tool:tlc-v1",
            "--key",
            &key1,
            "--tier",
            "sentinel",
            "--test-cache",
            local_passes.to_str().unwrap(),
            "--json",
        ],
        &empty_cfg,
        &local_cache,
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "local record must not satisfy --tier sentinel"
    );

    // 3. Positive-only refusal & tier refusal without remote signer.
    for bad_outcome in [
        r#"{"Failed":"boom"}"#,
        r#"{"ToDepth":12}"#,
        r#"{"RefutedExpected":{"label":"","depth":null}}"#,
    ] {
        let out = run_cli(
            &[
                "cache",
                "verdict",
                "put",
                "--domain",
                "tool:tlc-v1",
                "--key",
                &key1,
                "--outcome",
                bad_outcome,
                "--test-cache",
                local_passes.to_str().unwrap(),
            ],
            &empty_cfg,
            &local_cache,
        );
        assert!(
            !out.status.success(),
            "put must refuse non-positive/invalid outcome {bad_outcome}"
        );
    }
    let out = run_cli(
        &[
            "cache",
            "verdict",
            "put",
            "--domain",
            "tool:lean-v1",
            "--key",
            &key1,
            "--outcome",
            r#"{"Proved":{"axioms":["propext"]}}"#,
            "--tier",
            "sentinel",
            "--test-cache",
            local_passes.to_str().unwrap(),
        ],
        &empty_cfg,
        &local_cache,
    );
    assert!(
        !out.status.success(),
        "put --tier sentinel must fail without a configured signing tester remote"
    );

    // 4. Signed remote depot round-trip for tool:lean-v1 + epoch bump + demotion + --no-cache-write.
    let write_cfg = |dir: &Path, ns: Option<&str>, sign: bool, tier: &str, epoch: u64| {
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
                r#"user_v1.Config(routes: [], cache: Some(Remote(url: {url:?}, namespace: {ns_str}, trusted: [], trusted_checkers: [], trusted_testers: [Tester(key: {pub_hex:?}, tier: {tier})], verdict_epochs: [VerdictEpoch(domain: "tool:lean-v1", epoch: {epoch})], signing_key: {sign_str}, settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))"#
            ),
        )
        .unwrap();
    };
    let lean_key = ContentHash::of_bytes(b"lean-theorem-1").to_string();
    let lean_out_in = law.path("lean.stdout");
    std::fs::write(&lean_out_in, b"lean: proved 12 theorems\n").unwrap();
    let w_cfg = law.path("lean-w-cfg");
    write_cfg(&w_cfg, None, true, "Sentinel", 0);
    let out = run_cli(
        &[
            "cache",
            "verdict",
            "put",
            "--domain",
            "tool:lean-v1",
            "--key",
            &lean_key,
            "--outcome",
            r#"{"Proved":{"axioms":["Quot.sound","propext"]}}"#,
            "--wall-ms",
            "9876",
            "--stdout",
            lean_out_in.to_str().unwrap(),
            "--tier",
            "sentinel",
            "--test-cache",
            law.path("lean-w-passes").to_str().unwrap(),
            "--json",
        ],
        &w_cfg,
        &law.path("lean-w-cache"),
    );
    assert!(
        out.status.success(),
        "remote put failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let r_cfg = law.path("lean-r-cfg");
    write_cfg(&r_cfg, None, false, "Sentinel", 0);
    let absent_passes = law.path("lean-r-passes-absent");
    let lean_out_got = law.path("lean.got.stdout");
    let out = run_cli(
        &[
            "cache",
            "verdict",
            "get",
            "--domain",
            "tool:lean-v1",
            "--key",
            &lean_key,
            "--tier",
            "sentinel",
            "--no-cache-write",
            "--stdout",
            lean_out_got.to_str().unwrap(),
            "--test-cache",
            absent_passes.to_str().unwrap(),
            "--json",
        ],
        &r_cfg,
        &law.path("lean-r-cache"),
    );
    assert!(
        out.status.success(),
        "remote get failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !absent_passes.exists(),
        "--no-cache-write must not create --test-cache"
    );
    assert_eq!(
        std::fs::read(&lean_out_got).unwrap(),
        b"lean: proved 12 theorems\n"
    );
    let r_got: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r_got["result"]["tier"], "sentinel");

    write_cfg(&r_cfg, None, false, "Ephemeral", 0);
    let out = run_cli(
        &[
            "cache",
            "verdict",
            "get",
            "--domain",
            "tool:lean-v1",
            "--key",
            &lean_key,
            "--tier",
            "sentinel",
            "--no-cache-write",
            "--test-cache",
            absent_passes.to_str().unwrap(),
            "--json",
        ],
        &r_cfg,
        &law.path("lean-r-cache"),
    );
    assert_eq!(out.status.code(), Some(1), "demoted tester must miss");

    write_cfg(&r_cfg, None, false, "Sentinel", 1);
    let out = run_cli(
        &[
            "cache",
            "verdict",
            "get",
            "--domain",
            "tool:lean-v1",
            "--key",
            &lean_key,
            "--tier",
            "sentinel",
            "--no-cache-write",
            "--test-cache",
            absent_passes.to_str().unwrap(),
            "--json",
        ],
        &r_cfg,
        &law.path("lean-r-cache"),
    );
    assert_eq!(out.status.code(), Some(1), "bumped verdict_epoch must miss");

    // --- S4 part 2: e/<ns>/ upload must not omit blobs that already exist only in m/ ---
    let eph_key = ContentHash::of_bytes(b"lean-theorem-eph").to_string();
    let eph_w_cfg = law.path("lean-eph-w-cfg");
    write_cfg(&eph_w_cfg, Some("pr-s4"), true, "Sentinel", 0);
    let out = run_cli(
        &[
            "cache",
            "verdict",
            "put",
            "--domain",
            "tool:lean-v1",
            "--key",
            &eph_key,
            "--outcome",
            r#"{"RefutedExpected":{"label":"bad_inv","depth":3}}"#,
            "--stdout",
            lean_out_in.to_str().unwrap(),
            "--tier",
            "ephemeral",
            "--test-cache",
            law.path("lean-eph-w-passes").to_str().unwrap(),
            "--json",
        ],
        &eph_w_cfg,
        &law.path("lean-eph-w-cache"),
    );
    assert!(
        out.status.success(),
        "ephemeral put failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let isolated_depot = law.path("isolated-eph-depot");
    let src_e = depot.join("e/pr-s4");
    let dst_e = isolated_depot.join("e/pr-s4");
    fn copy_dir(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let from = entry.path();
            let to = dst.join(entry.file_name());
            if from.is_dir() {
                copy_dir(&from, &to);
            } else {
                std::fs::copy(&from, &to).unwrap();
            }
        }
    }
    copy_dir(&src_e, &dst_e);
    let iso_url = format!("file://{}", isolated_depot.display());
    let iso_cfg = law.path("iso-r-cfg");
    let iso_cfg_dir = iso_cfg.join("hirsel");
    std::fs::create_dir_all(&iso_cfg_dir).unwrap();
    std::fs::write(
        iso_cfg_dir.join("config.hcfg"),
        format!(
            r#"user_v1.Config(routes: [], cache: Some(Remote(url: {iso_url:?}, namespace: Some("pr-s4"), trusted: [], trusted_checkers: [], trusted_testers: [Tester(key: {pub_hex:?}, tier: Sentinel)], verdict_epochs: [], signing_key: None, settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))"#
        ),
    )
    .unwrap();
    let iso_out = law.path("iso.stdout");
    let out = run_cli(
        &[
            "cache",
            "verdict",
            "get",
            "--domain",
            "tool:lean-v1",
            "--key",
            &eph_key,
            "--tier",
            "ephemeral",
            "--no-cache-write",
            "--stdout",
            iso_out.to_str().unwrap(),
            "--test-cache",
            law.path("iso-passes-absent").to_str().unwrap(),
            "--json",
        ],
        &iso_cfg,
        &law.path("iso-cache"),
    );
    assert!(
        out.status.success(),
        "S4: e/pr-s4/ export without m/ must still hold shared evidence blobs: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read(&iso_out).unwrap(),
        b"lean: proved 12 theorems\n"
    );
}
