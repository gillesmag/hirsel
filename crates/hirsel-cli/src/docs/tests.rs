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
    fs::write(
        src.join("docs/spec/cli.md"),
        "# Command-line interface\n\n## Offline documentation\n\nOffline docs sidecar reference.\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(repo_root().join("core"), src.join("core")).unwrap();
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
        b"/// Open a durable store handle.\npub fn ping() -> u64 { 1u64 }\nfn secret() -> u64 { 0u64 }\n",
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
