use super::*;

#[test]
fn two_concurrent_signed_versions_match_own_sidecar_across_archive_and_homebrew_keg() {
    use super::super::cli::{build_error_envelope, execute_dump, execute_search, execute_show};
    use super::super::overlay::DependencyOverlay;

    let scratch = tempfile::tempdir().unwrap();
    let (root_pair, _) = write_keypair(scratch.path(), "root.der", [31u8; 32]);
    let (signer_pair, signer_der) = write_keypair(scratch.path(), "signer.der", [32u8; 32]);
    let (root_pub, keys_json, trust) =
        write_trust_files(scratch.path(), &root_pair, &signer_pair, "*");
    let source_root = make_test_source_root(scratch.path());

    // Version A: extracted release archive layout (`releases/v0.4.6-pre/hirsel`).
    let prefix_a = scratch.path().join("releases/v0.4.6-pre");
    fs::create_dir_all(prefix_a.join("core-packages")).unwrap();
    fs::write(
        prefix_a.join("hirsel"),
        b"fake-hirsel-binary-v0.4.6-archive",
    )
    .unwrap();
    fs::set_permissions(prefix_a.join("hirsel"), fs::Permissions::from_mode(0o755)).unwrap();
    write_synthetic_toolchain_hpkg(
        &prefix_a,
        "store",
        b"/// Release A exclusive symbol.\npub fn alpha_only_v1() -> u64 { 1u64 }\n",
    );
    let tag_a = Tag::try_from("v0.4.6-pre".to_owned()).unwrap();
    produce(
        hirsel_compiler_id::IDENTITY,
        &ProduceOptions {
            prefix: prefix_a.clone(),
            source_root: source_root.clone(),
            tag: tag_a.clone(),
            commit: "a".repeat(40),
            sign_key: Some(signer_der.clone()),
            trust_root: Some(root_pub.clone()),
            trust_keys: Some(keys_json.clone()),
        },
    )
    .unwrap();

    // Version B: Homebrew keg layout (`Cellar/hirsel/0.4.7-pre/libexec/hirsel`)
    // invoked via symlink (`brew/bin/hirsel -> ../Cellar/hirsel/0.4.7-pre/libexec/hirsel`).
    let prefix_b = scratch.path().join("Cellar/hirsel/0.4.7-pre/libexec");
    fs::create_dir_all(prefix_b.join("core-packages")).unwrap();
    fs::write(
        prefix_b.join("hirsel"),
        b"fake-hirsel-binary-v0.4.7-homebrew",
    )
    .unwrap();
    fs::set_permissions(prefix_b.join("hirsel"), fs::Permissions::from_mode(0o755)).unwrap();
    write_synthetic_toolchain_hpkg(
        &prefix_b,
        "store",
        b"/// Release B exclusive symbol.\npub fn beta_only_v2() -> u64 { 2u64 }\n",
    );
    let tag_b = Tag::try_from("v0.4.7-pre".to_owned()).unwrap();
    produce(
        hirsel_compiler_id::IDENTITY,
        &ProduceOptions {
            prefix: prefix_b.clone(),
            source_root,
            tag: tag_b.clone(),
            commit: "b".repeat(40),
            sign_key: Some(signer_der),
            trust_root: Some(root_pub),
            trust_keys: Some(keys_json),
        },
    )
    .unwrap();

    let brew_bin = scratch.path().join("brew/bin");
    fs::create_dir_all(&brew_bin).unwrap();
    let brew_symlink = brew_bin.join("hirsel");
    std::os::unix::fs::symlink(prefix_b.join("hirsel"), &brew_symlink).unwrap();

    // Both binaries resolve to their own physical root (following the Homebrew symlink).
    let bin_a = fs::canonicalize(prefix_a.join("hirsel")).unwrap();
    let bin_b = fs::canonicalize(&brew_symlink).unwrap();
    assert_eq!(bin_a, prefix_a.join("hirsel"));
    assert_eq!(bin_b, prefix_b.join("hirsel"));

    let sidecar_a = VerifiedSidecar::open_verified(
        &bin_a.parent().unwrap().join("share/hirsel/docs"),
        &tag_a,
        sha256_file(&bin_a).unwrap(),
        &trust,
    )
    .unwrap();
    let sidecar_b = VerifiedSidecar::open_verified(
        &bin_b.parent().unwrap().join("share/hirsel/docs"),
        &tag_b,
        sha256_file(&bin_b).unwrap(),
        &trust,
    )
    .unwrap();

    let empty = DependencyOverlay::default();
    let hits_a = execute_search(&sidecar_a, &empty, "alpha_only_v1", Some("symbols"), 5).unwrap();
    assert_eq!(hits_a.release, "v0.4.6-pre");
    assert_eq!(hits_a.hits[0].id, "symbol/store@1/api/alpha_only_v1");
    assert!(
        execute_search(&sidecar_a, &empty, "beta_only_v2", Some("symbols"), 5)
            .unwrap()
            .hits
            .is_empty()
    );

    let hits_b = execute_search(&sidecar_b, &empty, "beta_only_v2", Some("symbols"), 5).unwrap();
    assert_eq!(hits_b.release, "v0.4.7-pre");
    assert_eq!(hits_b.hits[0].id, "symbol/store@1/api/beta_only_v2");
    assert!(
        execute_search(&sidecar_b, &empty, "alpha_only_v1", Some("symbols"), 5)
            .unwrap()
            .hits
            .is_empty()
    );

    let shown_a = execute_show(&sidecar_a, &empty, "symbol/store@1/api/alpha_only_v1").unwrap();
    assert_eq!(shown_a.release, "v0.4.6-pre");
    let shown_b = execute_show(&sidecar_b, &empty, "symbol/store@1/api/beta_only_v2").unwrap();
    assert_eq!(shown_b.release, "v0.4.7-pre");

    let dump_a = execute_dump(&sidecar_a, &scratch.path().join("dump-a")).unwrap();
    let dump_b = execute_dump(&sidecar_b, &scratch.path().join("dump-b")).unwrap();
    assert_eq!(dump_a.release, "v0.4.6-pre");
    assert_eq!(dump_b.release, "v0.4.7-pre");

    // Swapped-version sidecar (Version A's sidecar presented to Version B) -> release_mismatch (exit 1).
    let swapped = VerifiedSidecar::open_verified(
        &prefix_a.join("share/hirsel/docs"),
        &tag_b,
        sha256_file(&bin_b).unwrap(),
        &trust,
    )
    .err()
    .unwrap();
    assert!(matches!(swapped, DocsError::Mismatch(_)));
    let swapped_doc = assert_valid_docs_envelope(
        &build_error_envelope("docs search", &swapped, None),
        "docs search",
        1,
    );
    assert_eq!(swapped_doc["error"]["code"], "release_mismatch");

    // Tampered manifest signature -> integrity_failure (exit 6).
    let tampered_dir = scratch.path().join("tampered-docs");
    fs::create_dir_all(&tampered_dir).unwrap();
    let mut envelope: serde_json::Value =
        serde_json::from_slice(&fs::read(prefix_a.join("share/hirsel/docs/manifest.v1")).unwrap())
            .unwrap();
    let mut sig = STANDARD
        .decode(envelope["signature"].as_str().unwrap())
        .unwrap();
    sig[0] ^= 0xff;
    envelope["signature"] = json!(STANDARD.encode(sig));
    fs::write(
        tampered_dir.join("manifest.v1"),
        serde_json::to_vec(&envelope).unwrap(),
    )
    .unwrap();
    let tampered =
        VerifiedSidecar::open_verified(&tampered_dir, &tag_a, sha256_file(&bin_a).unwrap(), &trust)
            .err()
            .unwrap();
    assert!(matches!(tampered, DocsError::Integrity(_)));
    let tampered_doc = assert_valid_docs_envelope(
        &build_error_envelope("docs search", &tampered, None),
        "docs search",
        6,
    );
    assert_eq!(tampered_doc["error"]["code"], "integrity_failure");

    // Corrupt non-JSON manifest -> integrity_failure (exit 6).
    let corrupt_dir = scratch.path().join("corrupt-docs");
    fs::create_dir_all(&corrupt_dir).unwrap();
    fs::write(corrupt_dir.join("manifest.v1"), b"{corrupt-not-json").unwrap();
    let corrupt =
        VerifiedSidecar::open_verified(&corrupt_dir, &tag_a, sha256_file(&bin_a).unwrap(), &trust)
            .err()
            .unwrap();
    assert!(matches!(corrupt, DocsError::Integrity(_)));
    let corrupt_doc = assert_valid_docs_envelope(
        &build_error_envelope("docs search", &corrupt, None),
        "docs search",
        6,
    );
    assert_eq!(corrupt_doc["error"]["code"], "integrity_failure");

    // Missing sidecar -> missing_file (exit 66).
    let missing_dir = scratch.path().join("missing-docs");
    fs::create_dir_all(&missing_dir).unwrap();
    let missing =
        VerifiedSidecar::open_verified(&missing_dir, &tag_a, sha256_file(&bin_a).unwrap(), &trust)
            .err()
            .unwrap();
    assert!(matches!(missing, DocsError::Missing(_)));
    let missing_doc = assert_valid_docs_envelope(
        &build_error_envelope("docs search", &missing, None),
        "docs search",
        66,
    );
    assert_eq!(missing_doc["error"]["code"], "missing_file");
}
