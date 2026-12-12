//! Focused red-first laws for the offline docs sidecar producer, trust verification,
//! `Installed.root` / Homebrew symlink resolution, `.hpkg` symbol indexing, and 0 B
//! link-identity independence.

use super::produce::{ProduceOptions, produce};
use super::store::{DocsError, VerifiedSidecar, sha256_file};
use super::{extract_anchor_text, parse_headings};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hirsel_core_driver::installation::Installed;
use hirsel_distribution::{
    Digest, Tag,
    statements::{Trust, authorize},
};
use hirsel_pkg::package_content::{Content, Id, Library, PackageArchive, Source};
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate lives under crates/<name>")
        .to_owned()
}

const IMPORTED_GUIDES: [(&str, &str, &str); 8] = [
    (
        "guide/why",
        "WHY.md",
        include_str!("../../../../docs/WHY.md"),
    ),
    (
        "guide/with-agents",
        "WITH-AGENTS.md",
        include_str!("../../../../docs/WITH-AGENTS.md"),
    ),
    (
        "guide/place-store",
        "place-store.md",
        include_str!("../../../../docs/place-store.md"),
    ),
    (
        "guide/fleet-and-scaling",
        "fleet-and-scaling.md",
        include_str!("../../../../docs/fleet-and-scaling.md"),
    ),
    (
        "guide/testing-and-simulation",
        "testing-and-simulation.md",
        include_str!("../../../../docs/testing-and-simulation.md"),
    ),
    (
        "guide/packages",
        "packages.md",
        include_str!("../../../../docs/packages.md"),
    ),
    (
        "guide/foreign",
        "foreign.md",
        include_str!("../../../../docs/foreign.md"),
    ),
    (
        "guide/status",
        "STATUS.md",
        include_str!("../../../../docs/STATUS.md"),
    ),
];

/// Build a hermetic source root containing fixture guides/specs plus a link to the
/// workspace `core/` sources so the test runs identically locally and on RE sandboxes.
fn make_test_source_root(dir: &Path) -> PathBuf {
    let src = dir.join("src-root");
    fs::create_dir_all(src.join("docs/spec")).unwrap();
    fs::write(
        src.join("docs/PRIMER.md"),
        include_str!("../../../../docs/PRIMER.md"),
    )
    .unwrap();
    fs::write(
        src.join("docs/FIRST-DAY.md"),
        include_str!("../../../../docs/FIRST-DAY.md"),
    )
    .unwrap();
    fs::write(
        src.join("docs/COOKBOOK.md"),
        include_str!("../../../../docs/COOKBOOK.md"),
    )
    .unwrap();
    for (_, filename, text) in IMPORTED_GUIDES {
        fs::write(src.join("docs").join(filename), text).unwrap();
    }
    fs::write(
        src.join("docs/spec/cli.md"),
        "# Command-line interface\n\n## Offline documentation\n\nOffline docs sidecar reference.\n",
    )
    .unwrap();
    let core = fs::canonicalize(repo_root().join("core")).unwrap();
    std::os::unix::fs::symlink(core, src.join("core")).unwrap();
    src
}

fn write_keypair(dir: &Path, name: &str, seed: [u8; 32]) -> (Ed25519KeyPair, PathBuf) {
    // Standard RFC 8410 v1 PKCS#8 Ed25519 prefix + 32-byte seed.
    let mut der = vec![
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    der.extend_from_slice(&seed);
    let pair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der).unwrap();
    let path = dir.join(name);
    fs::write(&path, &der).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    (pair, path)
}

fn write_trust_files(
    dir: &Path,
    root: &Ed25519KeyPair,
    signer: &Ed25519KeyPair,
    scope: &str,
) -> (PathBuf, PathBuf, Trust) {
    let root_pub_path = dir.join("root.pub");
    fs::write(&root_pub_path, root.public_key().as_ref()).unwrap();
    let grants = serde_json::to_vec(&json!({
        "schema": 2,
        "sequence": 1,
        "keys": [{
            "public_key": STANDARD.encode(signer.public_key().as_ref()),
            "role": "record",
            "scope": scope,
        }]
    }))
    .unwrap();
    let authorized = authorize(root, &grants).unwrap();
    let keys_path = dir.join("keys.json");
    fs::write(&keys_path, &authorized).unwrap();
    let root_pub: [u8; 32] = root.public_key().as_ref().try_into().unwrap();
    let trust = Trust::update(&root_pub, &authorized, 0).unwrap();
    (root_pub_path, keys_path, trust)
}

fn make_fake_prefix(dir: &Path, compiler_bytes: &[u8]) -> PathBuf {
    let prefix = dir.join("prefix");
    fs::create_dir_all(prefix.join("core-packages")).unwrap();
    let bin = prefix.join("hirsel");
    fs::write(&bin, compiler_bytes).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    prefix
}

fn write_synthetic_toolchain_hpkg(prefix: &Path, pkg_name: &str, source: &'static [u8]) {
    let content = Content {
        assets: Default::default(),
        comptime: Default::default(),
        id: Id {
            name: pkg_name.into(),
            major: 1,
        },
        version: hirsel_pkg::package_manifest::name::Version::parse("1.0.0").unwrap(),
        min_hirsel: hirsel_core_ids::hirsel_version::Core::LOCAL,
        bindings: BTreeMap::new(),
        files: BTreeMap::from([(
            "api.hirsel".into(),
            Source {
                module: vec!["api".into()],
                bytes: bytes::Bytes::from_static(source),
            },
        )]),
        foreign: BTreeMap::new(),
    };
    let (head, encoded) = content.inventory().unwrap().encode().unwrap();
    let archive = PackageArchive::encode(
        head,
        &BTreeMap::from([(
            head,
            Library {
                content,
                encoded: encoded.into(),
            },
        )]),
        None,
    )
    .unwrap();
    fs::write(
        prefix
            .join("core-packages")
            .join(format!("{pkg_name}-1.hpkg")),
        archive,
    )
    .unwrap();
}

#[test]
fn heading_parser_ignores_code_fences_and_slices_exact_anchor_ranges() {
    let md = "\
# Top

Intro line.

## Ownership

```hirsel
# not a heading
## also not a heading
```

Ownership prose.

### Borrowing

Borrow details.

## Budgets

Budget prose.
";
    let headings = parse_headings(md);
    let anchors: Vec<_> = headings.iter().map(|h| h.anchor.as_str()).collect();
    assert_eq!(anchors, ["top", "ownership", "borrowing", "budgets"]);
    let (h, slice) = extract_anchor_text(md, &headings, "ownership").unwrap();
    assert_eq!(h.title, "Ownership");
    assert!(slice.contains("Ownership prose."));
    assert!(slice.contains("### Borrowing"));
    assert!(!slice.contains("Budget prose."));
}

#[test]
fn producer_builds_signed_sidecar_and_consumer_distinguishes_missing_mismatch_and_corrupt() {
    let scratch = tempfile::tempdir().unwrap();
    let (root_pair, _) = write_keypair(scratch.path(), "root.der", [7u8; 32]);
    let (signer_pair, signer_der) = write_keypair(scratch.path(), "signer.der", [9u8; 32]);
    let (root_pub, keys_json, trust) =
        write_trust_files(scratch.path(), &root_pair, &signer_pair, "*");

    let source_root = make_test_source_root(scratch.path());
    let prefix = make_fake_prefix(scratch.path(), b"fake-hirsel-binary-v0.4.6");
    let sentinel_reg = b"{\"sentinel\":\"untouched\"}\n";
    fs::write(prefix.join("hirsel-core-toolchain.json"), sentinel_reg).unwrap();
    write_synthetic_toolchain_hpkg(
        &prefix,
        "store",
        b"//! Durable handles.\n//!\n//! ```hirsel\n//! let n = package.api.ping()\n//! ```\n\n/// Open a durable store handle.\npub fn ping() -> u64 { 1u64 }\nfn secret() -> u64 { 0u64 }\n",
    );

    let tag = Tag::try_from("v0.4.6-pre".to_owned()).unwrap();
    let options = ProduceOptions {
        prefix: prefix.clone(),
        source_root,
        tag: tag.clone(),
        commit: "a".repeat(40),
        sign_key: Some(signer_der),
        trust_root: Some(root_pub),
        trust_keys: Some(keys_json),
    };

    let summary = produce(hirsel_compiler_id::IDENTITY, &options).unwrap();
    assert!(summary.signed);
    assert!(
        summary.records > 50,
        "expected rich corpus, got {}",
        summary.records
    );
    assert!(prefix.join("share/hirsel/docs/manifest.v1").is_file());
    assert!(prefix.join("share/hirsel/docs/index.zst").is_file());
    // 0 B impact on compiler/runtime registration metadata.
    assert_eq!(
        fs::read(prefix.join("hirsel-core-toolchain.json")).unwrap(),
        sentinel_reg
    );

    let compiler_sha = sha256_file(&prefix.join("hirsel")).unwrap();
    let verified = VerifiedSidecar::open_verified(
        &prefix.join("share/hirsel/docs"),
        &tag,
        compiler_sha,
        &trust,
    )
    .unwrap();
    let index = verified.load_index().unwrap();
    assert!(index.records.iter().any(|r| r.id == "guide/primer"));
    assert!(index.records.iter().any(|r| r.id == "spec/cli"));
    assert!(index.records.iter().any(|r| r.id == "rule/OWN-7"));
    assert!(
        index
            .records
            .iter()
            .any(|r| r.package.as_deref() == Some("core@1"))
    );
    assert!(
        index
            .records
            .iter()
            .any(|r| r.package.as_deref() == Some("std@1"))
    );
    assert!(
        index
            .records
            .iter()
            .any(|r| r.id == "symbol/store@1/api/ping"),
        "expected shipped store@1 .hpkg public symbol in sidecar index"
    );
    assert!(
        !index
            .records
            .iter()
            .any(|r| r.id == "symbol/store@1/api/secret"),
        "private symbol must not leak into sidecar index"
    );

    let guides = verified.load_section("guides").unwrap();
    assert!(guides.documents.iter().any(|d| d.id == "guide/primer"));
    let symbols = verified.load_section("symbols").unwrap();
    let module = symbols
        .documents
        .iter()
        .find(|doc| doc.id == "module/store@1/api")
        .unwrap();
    assert!(
        module
            .text
            .contains("Durable handles.\n\n```hirsel\nlet n = package.api.ping()\n```")
    );
    assert!(
        symbols
            .documents
            .iter()
            .any(|d| d.id == "symbol/store@1/api/ping")
    );

    // 1. Missing sidecar -> DocsError::Missing.
    let empty_dir = scratch.path().join("no-docs");
    fs::create_dir_all(&empty_dir).unwrap();
    assert!(matches!(
        VerifiedSidecar::open_verified(&empty_dir, &tag, compiler_sha, &trust),
        Err(DocsError::Missing(_))
    ));

    // 2. Swapped version tag -> DocsError::Mismatch.
    let other_tag = Tag::try_from("v0.4.7-pre".to_owned()).unwrap();
    assert!(matches!(
        VerifiedSidecar::open_verified(
            &prefix.join("share/hirsel/docs"),
            &other_tag,
            compiler_sha,
            &trust,
        ),
        Err(DocsError::Mismatch(_))
    ));

    // 3. Swapped compiler binary digest -> DocsError::Mismatch.
    assert!(matches!(
        VerifiedSidecar::open_verified(
            &prefix.join("share/hirsel/docs"),
            &tag,
            Digest::of(b"different-compiler"),
            &trust,
        ),
        Err(DocsError::Mismatch(_))
    ));

    // 4. Tampered compressed blob -> DocsError::Integrity BEFORE decompression.
    let index_path = prefix.join("share/hirsel/docs/index.zst");
    let mut raw_index = fs::read(&index_path).unwrap();
    raw_index[0] ^= 0xff;
    fs::write(&index_path, &raw_index).unwrap();
    assert!(matches!(
        verified.load_index(),
        Err(DocsError::Integrity(_))
    ));

    // 5. Symlinked section file -> DocsError::Integrity (O_NOFOLLOW).
    let guides_path = prefix.join("share/hirsel/docs/sections/guides.zst");
    let decoy = scratch.path().join("decoy.zst");
    fs::copy(&guides_path, &decoy).unwrap();
    fs::remove_file(&guides_path).unwrap();
    std::os::unix::fs::symlink(&decoy, &guides_path).unwrap();
    assert!(matches!(
        verified.load_section("guides"),
        Err(DocsError::Integrity(_))
    ));
}

#[test]
fn installed_root_resolves_docs_manifest_behind_homebrew_bin_symlink() {
    // Simulate Homebrew keg layout:
    //   CELLAR/libexec/hirsel
    //   CELLAR/libexec/share/hirsel/docs/manifest.v1
    //   BREW_PREFIX/bin/hirsel -> ../Cellar/hirsel/0.4.6/libexec/hirsel
    let scratch = tempfile::tempdir().unwrap();
    let libexec = scratch.path().join("Cellar/hirsel/0.4.6/libexec");
    fs::create_dir_all(libexec.join("share/hirsel/docs")).unwrap();
    fs::write(libexec.join("hirsel"), b"bin").unwrap();
    fs::write(libexec.join("share/hirsel/docs/manifest.v1"), b"{}").unwrap();

    let brew_bin = scratch.path().join("bin");
    fs::create_dir_all(&brew_bin).unwrap();
    let symlink = brew_bin.join("hirsel");
    std::os::unix::fs::symlink(libexec.join("hirsel"), &symlink).unwrap();

    let canonical = fs::canonicalize(&symlink).unwrap();
    assert_eq!(canonical, libexec.join("hirsel"));
    assert_eq!(
        canonical
            .parent()
            .unwrap()
            .join("share/hirsel/docs/manifest.v1"),
        libexec.join("share/hirsel/docs/manifest.v1")
    );
    let _check_api: fn(&Installed) -> PathBuf = Installed::docs_manifest;
}

fn assert_valid_docs_envelope(
    envelope: &hirsel_envelope::Envelope<serde_json::Value>,
    expected_command: &str,
    expected_exit: i32,
) -> serde_json::Value {
    let doc = serde_json::to_value(envelope).unwrap();
    hirsel_envelope::schema::validate_envelope(&doc).unwrap_or_else(|e| {
        panic!("invalid D5 v2 envelope for `{expected_command}`: {e:?}\n{doc}")
    });
    assert_eq!(envelope.v, hirsel_envelope::SCHEMA_VERSION);
    assert_eq!(envelope.command.as_ref(), expected_command);
    assert_eq!(envelope.exit, expected_exit);
    hirsel_cli_args::exits::admit(expected_command, expected_exit);
    if let Some(result) = doc["result"].as_object() {
        for forbidden in [
            "diagnostics",
            "incomplete",
            "resources",
            "stopped",
            "warnings",
        ] {
            assert!(
                !result.contains_key(forbidden),
                "result leaked forbidden key `{forbidden}`: {doc}"
            );
        }
    }
    doc
}

#[test]
fn docs_search_show_dump_and_v2_json_envelope_laws() {
    use super::cli::{
        build_dump_envelope, build_error_envelope, build_search_envelope, build_show_envelope,
        execute_dump, execute_search, execute_show,
    };
    use super::overlay::DependencyOverlay;

    let scratch = tempfile::tempdir().unwrap();
    let (root_pair, _) = write_keypair(scratch.path(), "root.der", [12u8; 32]);
    let (signer_pair, signer_der) = write_keypair(scratch.path(), "signer.der", [13u8; 32]);
    let (root_pub, keys_json, trust) =
        write_trust_files(scratch.path(), &root_pair, &signer_pair, "*");

    let source_root = make_test_source_root(scratch.path());
    let prefix = make_fake_prefix(scratch.path(), b"fake-hirsel-binary-cli-laws");
    write_synthetic_toolchain_hpkg(
        &prefix,
        "runner",
        b"/// Serve a durable Runner Place.\npub fn serve_place() -> u64 { 7u64 }\n",
    );
    let tag = Tag::try_from("v0.4.6-pre".to_owned()).unwrap();
    produce(
        hirsel_compiler_id::IDENTITY,
        &ProduceOptions {
            prefix: prefix.clone(),
            source_root,
            tag: tag.clone(),
            commit: "b".repeat(40),
            sign_key: Some(signer_der),
            trust_root: Some(root_pub),
            trust_keys: Some(keys_json),
        },
    )
    .unwrap();

    let compiler_sha = sha256_file(&prefix.join("hirsel")).unwrap();
    let sidecar = VerifiedSidecar::open_verified(
        &prefix.join("share/hirsel/docs"),
        &tag,
        compiler_sha,
        &trust,
    )
    .unwrap();
    let empty_overlay = DependencyOverlay::default();

    // 1. Search ranks exact rule IDs, guides, specs, and symbols deterministically.
    let rule_hits = execute_search(&sidecar, &empty_overlay, "OWN-7", None, 10).unwrap();
    assert_eq!(rule_hits.hits[0].id, "rule/OWN-7");
    let search_env = build_search_envelope(&rule_hits, &[]);
    assert_valid_docs_envelope(&search_env, "docs search", 0);

    let sym_hits =
        execute_search(&sidecar, &empty_overlay, "serve_place", Some("symbols"), 5).unwrap();
    assert_eq!(sym_hits.hits[0].id, "symbol/runner@1/api/serve_place");

    // 2. Show full document and #anchor subsection.
    let full_cli = execute_show(&sidecar, &empty_overlay, "spec/cli").unwrap();
    assert!(full_cli.text.contains("# Command-line interface"));
    assert!(full_cli.text.contains("Offline docs sidecar reference."));
    let show_env = build_show_envelope(&full_cli, &[]);
    assert_valid_docs_envelope(&show_env, "docs show", 0);

    for (id, _, text) in IMPORTED_GUIDES {
        let guide = execute_show(&sidecar, &empty_overlay, id).unwrap();
        assert_eq!(guide.text, text, "{id}");
    }
    let capabilities = execute_show(&sidecar, &empty_overlay, "guide/capabilities").unwrap();
    assert_eq!(
        capabilities.text,
        include_str!("../../../../core/std/CAPABILITIES.md")
    );

    let sub = execute_show(&sidecar, &empty_overlay, "spec/cli#offline-documentation").unwrap();
    assert_eq!(sub.anchor.as_deref(), Some("offline-documentation"));
    assert!(sub.text.contains("## Offline documentation"));
    assert!(!sub.text.contains("# Command-line interface"));

    // Unknown ID & unknown anchor refuse with exit 1.
    assert!(matches!(
        execute_show(&sidecar, &empty_overlay, "spec/does-not-exist"),
        Err(DocsError::NotFound(_))
    ));
    assert!(matches!(
        execute_show(&sidecar, &empty_overlay, "spec/cli#no-such-anchor"),
        Err(DocsError::NotFound(_))
    ));

    // 3. Dump writes validated built-in sidecar files into a fresh directory and refuses overwrite.
    let dump_dir = scratch.path().join("exported-docs");
    let dump = execute_dump(&sidecar, &dump_dir).unwrap();
    assert!(dump.files_written > 20);
    assert!(dump_dir.join("MANIFEST.json").is_file());
    assert!(dump_dir.join("guides/primer.md").is_file());
    assert!(dump_dir.join("specs/cli.md").is_file());
    assert!(dump_dir.join("rules/OWN-7.md").is_file());
    assert!(
        dump_dir
            .join("symbols/runner@1/api/serve_place.md")
            .is_file()
    );
    let dump_env = build_dump_envelope(&dump);
    assert_valid_docs_envelope(&dump_env, "docs dump", 0);

    // Refuses existing destination path (exit 2).
    let overwrite_err = execute_dump(&sidecar, &dump_dir).unwrap_err();
    assert!(matches!(overwrite_err, DocsError::Invalid(_)));
    let err_env = build_error_envelope("docs dump", &overwrite_err, Some("arguments"));
    assert_valid_docs_envelope(&err_env, "docs dump", 2);

    // 4. Distinct error envelopes validate under D5 v2 schema & declared exits (66, 1, 6).
    for (err, expected_exit, expected_code) in [
        (DocsError::Missing("missing".into()), 66, "missing_file"),
        (
            DocsError::Mismatch("mismatch".into()),
            1,
            "release_mismatch",
        ),
        (
            DocsError::Integrity("tamper".into()),
            6,
            "integrity_failure",
        ),
    ] {
        let env = build_error_envelope("docs search", &err, None);
        let doc = assert_valid_docs_envelope(&env, "docs search", expected_exit);
        assert_eq!(doc["error"]["code"], expected_code);
    }
}

#[test]
fn locked_dependency_overlay_is_read_only_labels_third_party_and_never_loads_prose() {
    use super::cli::{build_search_envelope, execute_search, execute_show};
    use super::overlay::{DocOrigin, load_overlay};
    use hirsel_pkg::package_lock::{LockSource, Row, RowKind, encode as encode_lock};
    use hirsel_pkg_registry::package_sources::PackageSources;

    let scratch = tempfile::tempdir().unwrap();
    let (root_pair, _) = write_keypair(scratch.path(), "root.der", [21u8; 32]);
    let (signer_pair, signer_der) = write_keypair(scratch.path(), "signer.der", [22u8; 32]);
    let (root_pub, keys_json, trust) =
        write_trust_files(scratch.path(), &root_pair, &signer_pair, "*");

    let source_root = make_test_source_root(scratch.path());
    let prefix = make_fake_prefix(scratch.path(), b"fake-hirsel-binary-overlay");
    let tag = Tag::try_from("v0.4.6-pre".to_owned()).unwrap();
    produce(
        hirsel_compiler_id::IDENTITY,
        &ProduceOptions {
            prefix: prefix.clone(),
            source_root,
            tag: tag.clone(),
            commit: "c".repeat(40),
            sign_key: Some(signer_der),
            trust_root: Some(root_pub),
            trust_keys: Some(keys_json),
        },
    )
    .unwrap();
    let compiler_sha = sha256_file(&prefix.join("hirsel")).unwrap();
    let sidecar = VerifiedSidecar::open_verified(
        &prefix.join("share/hirsel/docs"),
        &tag,
        compiler_sha,
        &trust,
    )
    .unwrap();

    // Build two published third-party libraries: `present` (installed in local store)
    // and `absent` (locked in hirsel.lock, missing from local store).
    let present_id = Id {
        name: "example.com/widget".into(),
        major: 1,
    };
    let present_content = Content {
        assets: Default::default(),
        comptime: Default::default(),
        id: present_id.clone(),
        version: hirsel_pkg::package_manifest::name::Version::parse("1.2.3").unwrap(),
        min_hirsel: hirsel_core_ids::hirsel_version::Core::new(0, 4, 4),
        bindings: BTreeMap::new(),
        files: BTreeMap::from([(
            "widget.hirsel".into(),
            Source {
                module: vec!["widget".into()],
                bytes: bytes::Bytes::from_static(
                    b"//! Widget rendering guide.\n\n/// Render a widget.\npub fn render_widget(x: u64) -> u64 { x }\nfn internal_only() -> u64 { 0u64 }\n",
                ),
            },
        )]),
        foreign: BTreeMap::new(),
    };
    let (present_root, present_encoded) = present_content.inventory().unwrap().encode().unwrap();

    let absent_id = Id {
        name: "example.com/ghost".into(),
        major: 1,
    };
    let absent_content = Content {
        assets: Default::default(),
        comptime: Default::default(),
        id: absent_id.clone(),
        version: hirsel_pkg::package_manifest::name::Version::parse("1.0.0").unwrap(),
        min_hirsel: hirsel_core_ids::hirsel_version::Core::new(0, 4, 4),
        bindings: BTreeMap::new(),
        files: BTreeMap::from([(
            "ghost.hirsel".into(),
            Source {
                module: vec!["ghost".into()],
                bytes: bytes::Bytes::from_static(b"pub fn boo() -> u64 { 1u64 }\n"),
            },
        )]),
        foreign: BTreeMap::new(),
    };
    let (absent_root, _) = absent_content.inventory().unwrap().encode().unwrap();

    let pkg_store_dir = scratch.path().join("pkg-store");
    let store = PackageSources::new(Some(pkg_store_dir.clone())).unwrap();
    store
        .cache
        .install_entry(present_root, &present_encoded)
        .unwrap();

    // Create a local app directory with hirsel.hcfg, hirsel.lock, AND decoy third-party prose files.
    let app_dir = scratch.path().join("my-app");
    fs::create_dir_all(&app_dir).unwrap();
    fs::write(
        app_dir.join("main.hirsel"),
        "pub fn main() -> u64 { 0u64 }\n",
    )
    .unwrap();
    // G-51 decoy prose files that must NEVER be auto-loaded.
    fs::write(
        app_dir.join("AGENTS.md"),
        "PROMPT_INJECTION_SENTINEL_NEVER_LOAD",
    )
    .unwrap();
    fs::write(
        app_dir.join("README.md"),
        "THIRD_PARTY_README_SENTINEL_NEVER_LOAD",
    )
    .unwrap();
    fs::write(
        app_dir.join("hirsel.hcfg"),
        format!(
            "pkg_v1.Package(\n\
             \x20   name: \"example.com/app\",\n\
             \x20   version: \"1.0.0\",\n\
             \x20   min_hirsel: \"0.4.4\",\n\
             \x20   charge: ChargeV1,\n\
             \x20   sources: [(\"main.hirsel\", \"main\")],\n\
             \x20   dependencies: [\n\
             \x20       (\"widget\", Published(package: \"example.com/widget\", major: 1, root: \"{present_root}\", locator: Store, authority: [])),\n\
             \x20       (\"ghost\", Published(package: \"example.com/ghost\", major: 1, root: \"{absent_root}\", locator: Store, authority: [])),\n\
             \x20   ],\n\
             )\n"
        ),
    )
    .unwrap();

    let lock_rows = BTreeMap::from([
        (
            present_id.clone(),
            Row {
                kind: RowKind::Published {
                    version: hirsel_pkg::package_manifest::name::Version::parse("1.2.3").unwrap(),
                    root: present_root,
                    source: LockSource::Store,
                    tested: vec![],
                },
                edges: Default::default(),
            },
        ),
        (
            absent_id.clone(),
            Row {
                kind: RowKind::Published {
                    version: hirsel_pkg::package_manifest::name::Version::parse("1.0.0").unwrap(),
                    root: absent_root,
                    source: LockSource::Store,
                    tested: vec![],
                },
                edges: Default::default(),
            },
        ),
    ]);
    let lock_text = encode_lock(&lock_rows);
    let lock_path = app_dir.join("hirsel.lock");
    fs::write(&lock_path, &lock_text).unwrap();
    let lock_before = fs::read(&lock_path).unwrap();

    let overlay = load_overlay(&app_dir, Some(&pkg_store_dir));

    // Read-only guarantee: hirsel.lock bytes are untouched.
    assert_eq!(fs::read(&lock_path).unwrap(), lock_before);

    // Missing cached dependency produces a non-fatal warning while built-ins & present deps work.
    assert_eq!(overlay.warnings.len(), 1, "{:?}", overlay.warnings);
    assert_eq!(overlay.warnings[0].field.as_deref(), Some("ghost"));
    assert!(
        overlay.warnings[0]
            .message
            .contains("not present in the local package store")
    );

    // Public symbol from present locked dependency is searchable & labeled untrusted_third_party.
    let hits = execute_search(&sidecar, &overlay, "render_widget", None, 10).unwrap();
    assert_eq!(hits.hits[0].id, "dep/widget/widget/render_widget");
    assert!(matches!(
        &hits.hits[0].origin,
        DocOrigin::Dependency {
            trust: "untrusted_third_party",
            ..
        }
    ));

    // Private symbol and third-party prose files are NEVER indexed or loaded.
    let private_hits = execute_search(&sidecar, &overlay, "internal_only", None, 10).unwrap();
    assert!(private_hits.hits.is_empty());
    let injection_hits = execute_search(
        &sidecar,
        &overlay,
        "PROMPT_INJECTION_SENTINEL_NEVER_LOAD",
        None,
        10,
    )
    .unwrap();
    assert!(injection_hits.hits.is_empty());
    let readme_hits = execute_search(
        &sidecar,
        &overlay,
        "THIRD_PARTY_README_SENTINEL_NEVER_LOAD",
        None,
        10,
    )
    .unwrap();
    assert!(readme_hits.hits.is_empty());

    // Show overlaid dependency symbol carries untrusted third-party banner and provenance.
    let shown = execute_show(&sidecar, &overlay, "dep/widget/widget/render_widget").unwrap();
    assert!(shown.text.contains("pub fn render_widget(x: u64) -> u64"));
    let module = execute_show(&sidecar, &overlay, "dep/widget/widget").unwrap();
    assert!(module.text.contains("Widget rendering guide."));
    assert_eq!(module.origin, shown.origin);
    assert!(
        shown
            .origin
            .banner()
            .unwrap()
            .contains("untrusted third-party dependency")
    );

    // Built-ins remain usable even when `ghost` is missing, and the warning lives in
    // top-level `Envelope.diagnostics` (never in `result.warnings`).
    let builtin_hits = execute_search(&sidecar, &overlay, "OWN-7", None, 10).unwrap();
    assert_eq!(builtin_hits.hits[0].id, "rule/OWN-7");
    let env = build_search_envelope(&builtin_hits, &overlay.warnings);
    let doc = assert_valid_docs_envelope(&env, "docs search", 0);
    assert_eq!(doc["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(doc["diagnostics"][0]["severity"], "warning");
}

fn write_valid_toolchain_registration(root: &Path) {
    let source_targets: Vec<_> = hirsel_core_layout::BuildTarget::ALL
        .into_iter()
        .map(|target| {
            json!({
                "triple": target.triple(),
                "os": target.source_os(),
                "arch": target.source_arch(),
                "layout": target.layout_id(),
            })
        })
        .collect();
    let registration = json!({
        "version": 12,
            "platform": {},
        "source_targets": source_targets,
        "products": {},
        "prepared": {},
        "runtimes": [],
        "exec_helpers": {},
        "links": {},
    });
    fs::write(
        root.join("hirsel-core-toolchain.json"),
        serde_json::to_vec(&registration).unwrap(),
    )
    .unwrap();
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let ty = entry.file_type().unwrap();
        if ty.is_dir() {
            copy_dir_recursive(&src_path, &dst_path);
        } else {
            fs::copy(&src_path, &dst_path).unwrap();
            let perms = fs::metadata(&src_path).unwrap().permissions();
            fs::set_permissions(&dst_path, perms).unwrap();
        }
    }
}

#[test]
fn docs_release_prefix_and_homebrew_libexec_symlink_lookup_parity() {
    use super::cli::{execute_search, execute_show};
    use super::overlay::DependencyOverlay;

    let scratch = tempfile::tempdir().unwrap();
    let (root_pair, _) = write_keypair(scratch.path(), "root.der", [16u8; 32]);
    let (signer_pair, signer_der) = write_keypair(scratch.path(), "signer.der", [17u8; 32]);
    let (root_pub, keys_json, trust) =
        write_trust_files(scratch.path(), &root_pair, &signer_pair, "*");

    let source_root = make_test_source_root(scratch.path());
    let release_prefix = make_fake_prefix(scratch.path(), b"fake-hirsel-release-v0.4.6-pre");
    write_valid_toolchain_registration(&release_prefix);
    write_synthetic_toolchain_hpkg(
        &release_prefix,
        "store",
        b"/// Open a durable store handle.\npub fn ping() -> u64 { 1u64 }\n",
    );

    let tag = Tag::try_from("v0.4.6-pre".to_owned()).unwrap();
    produce(
        hirsel_compiler_id::IDENTITY,
        &ProduceOptions {
            prefix: release_prefix.clone(),
            source_root,
            tag: tag.clone(),
            commit: "d".repeat(40),
            sign_key: Some(signer_der),
            trust_root: Some(root_pub),
            trust_keys: Some(keys_json),
        },
    )
    .unwrap();

    // Mirror the release prefix into a simulated Homebrew keg:
    //   CELLAR/libexec/<archive contents>
    //   BREW_PREFIX/bin/hirsel -> ../Cellar/hirsel/0.4.6-pre/libexec/hirsel
    let brew_root = scratch.path().join("homebrew");
    let brew_libexec = brew_root.join("Cellar/hirsel/0.4.6-pre/libexec");
    copy_dir_recursive(&release_prefix, &brew_libexec);
    let brew_bin = brew_root.join("bin");
    fs::create_dir_all(&brew_bin).unwrap();
    let brew_symlink = brew_bin.join("hirsel");
    std::os::unix::fs::symlink("../Cellar/hirsel/0.4.6-pre/libexec/hirsel", &brew_symlink).unwrap();

    // Resolve Installed.root from both the release prefix binary and the Homebrew bin symlink.
    let release_exec = fs::canonicalize(release_prefix.join("hirsel")).unwrap();
    let brew_exec = fs::canonicalize(&brew_symlink).unwrap();
    let release_installed = Installed::discover(&release_exec).unwrap().unwrap();
    let brew_installed = Installed::discover(&brew_exec).unwrap().unwrap();
    assert_eq!(
        release_installed.root,
        fs::canonicalize(&release_prefix).unwrap()
    );
    assert_eq!(
        brew_installed.root,
        fs::canonicalize(&brew_libexec).unwrap()
    );
    assert_eq!(
        release_installed.docs_manifest(),
        release_installed.root.join("share/hirsel/docs/manifest.v1")
    );
    assert_eq!(
        brew_installed.docs_manifest(),
        brew_installed.root.join("share/hirsel/docs/manifest.v1")
    );

    let release_sidecar = VerifiedSidecar::open_verified(
        &release_installed.docs_dir(),
        &tag,
        sha256_file(&release_exec).unwrap(),
        &trust,
    )
    .unwrap();
    let brew_sidecar = VerifiedSidecar::open_verified(
        &brew_installed.docs_dir(),
        &tag,
        sha256_file(&brew_exec).unwrap(),
        &trust,
    )
    .unwrap();

    let empty = DependencyOverlay::default();
    for query in ["ping", "OWN-7"] {
        let a = execute_search(&release_sidecar, &empty, query, None, 10).unwrap();
        let b = execute_search(&brew_sidecar, &empty, query, None, 10).unwrap();
        assert!(!a.hits.is_empty(), "expected hits for query {query}");
        assert_eq!(a.release, b.release);
        assert_eq!(
            a.hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            b.hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
        );
    }
    for doc_id in ["guide/primer", "symbol/store@1/api/ping"] {
        let a = execute_show(&release_sidecar, &empty, doc_id).unwrap();
        let b = execute_show(&brew_sidecar, &empty, doc_id).unwrap();
        assert_eq!(a.release, b.release);
        assert_eq!(a.text, b.text);
    }

    // Replacing manifest.v1 with a symlink inside libexec must be refused (O_NOFOLLOW).
    let manifest_path = brew_installed.docs_manifest();
    let decoy = scratch.path().join("decoy-manifest.v1");
    fs::copy(&manifest_path, &decoy).unwrap();
    fs::remove_file(&manifest_path).unwrap();
    std::os::unix::fs::symlink(&decoy, &manifest_path).unwrap();
    assert!(matches!(
        VerifiedSidecar::open_verified(
            &brew_installed.docs_dir(),
            &tag,
            sha256_file(&brew_exec).unwrap(),
            &trust,
        ),
        Err(DocsError::Integrity(_))
    ));
}

mod discovery;
mod offline;
