use super::*;
use crate::statements::authorize;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::signature::KeyPair as _;
use serde_json::json;

fn key(seed: u8) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
}

fn make_trust(root: &Ed25519KeyPair, signer: &Ed25519KeyPair, scope: &str) -> Trust {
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
    let root_pub: [u8; 32] = root.public_key().as_ref().try_into().unwrap();
    Trust::update(&root_pub, &authorized, 0).unwrap()
}

fn sample_manifest(tag: &str, compiler_seed: &[u8]) -> DocsManifest {
    DocsManifest {
        schema: 1,
        tag: Tag::try_from(tag.to_owned()).unwrap(),
        commit: "a".repeat(40),
        compiler_sha256: Digest::of(compiler_seed),
        index: DocsBlob {
            path: "index.zst".into(),
            sha256: Digest::of(b"index"),
            compressed_bytes: 128,
            uncompressed_bytes: 512,
        },
        sections: vec![DocsSection {
            id: "guides".into(),
            title: "Guides".into(),
            blob: DocsBlob {
                path: "sections/guides.zst".into(),
                sha256: Digest::of(b"guides"),
                compressed_bytes: 256,
                uncompressed_bytes: 1024,
            },
        }],
        max_entry_bytes: 4 * 1024 * 1024,
        max_total_bytes: 16 * 1024 * 1024,
    }
}

#[test]
fn signed_docs_manifest_verifies_and_distinguishes_mismatch_from_tamper() {
    let root = key(1);
    let signer = key(2);
    let rogue = key(3);
    let trust = make_trust(&root, &signer, "*");
    let manifest = sample_manifest("v0.4.6-pre", b"compiler-v0.4.6");
    let payload = serde_json::to_vec(&manifest).unwrap();
    let signed = sign_docs_manifest(&trust, &signer, &payload).unwrap();

    let (verified, digest) = trust
        .verify_docs_manifest(&signed, &manifest.tag, manifest.compiler_sha256)
        .unwrap();
    assert_eq!(verified, manifest);
    assert_eq!(digest, Digest::of(&payload));

    // Swapped release tag -> ReleaseMismatch (not IntegrityFailure).
    let other_tag = Tag::try_from("v0.4.7-pre".to_owned()).unwrap();
    let err = trust
        .verify_docs_manifest(&signed, &other_tag, manifest.compiler_sha256)
        .unwrap_err();
    assert_eq!(err.code, Code::ReleaseMismatch);

    // Swapped compiler binary digest -> ReleaseMismatch.
    let err = trust
        .verify_docs_manifest(&signed, &manifest.tag, Digest::of(b"other-compiler"))
        .unwrap_err();
    assert_eq!(err.code, Code::ReleaseMismatch);

    // Tampered envelope byte -> IntegrityFailure.
    let mut tampered = signed.clone();
    let last = tampered.len() - 4;
    tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
    let err = trust
        .verify_docs_manifest(&tampered, &manifest.tag, manifest.compiler_sha256)
        .unwrap_err();
    assert_eq!(err.code, Code::IntegrityFailure);

    // Untrusted signer -> IntegrityFailure.
    let rogue_signed = seal(DOCS_MANIFEST_DOMAIN, &rogue, &payload).unwrap();
    let err = trust
        .verify_docs_manifest(&rogue_signed, &manifest.tag, manifest.compiler_sha256)
        .unwrap_err();
    assert_eq!(err.code, Code::IntegrityFailure);
}

#[test]
fn docs_manifest_enforces_scope_domain_and_path_bounds() {
    let root = key(10);
    let canary_signer = key(11);
    let trust = make_trust(&root, &canary_signer, "canary");

    // A canary-scoped key cannot sign a pre-release docs manifest.
    let pre = sample_manifest("v0.4.6-pre", b"compiler");
    let payload = serde_json::to_vec(&pre).unwrap();
    let err = sign_docs_manifest(&trust, &canary_signer, &payload).unwrap_err();
    assert_eq!(err.code, Code::IntegrityFailure);

    // Domain separation: an envelope signed with RECORD domain fails docs verification.
    let wildcard_trust = make_trust(&root, &canary_signer, "*");
    let wrong_domain = seal(super::super::RECORD, &canary_signer, &payload).unwrap();
    let err = wildcard_trust
        .verify_docs_manifest(&wrong_domain, &pre.tag, pre.compiler_sha256)
        .unwrap_err();
    assert_eq!(err.code, Code::IntegrityFailure);

    // Path traversal and oversized bounds are rejected before reading any blob.
    let mut bad_path = pre.clone();
    bad_path.sections[0].blob.path = "../escape.zst".into();
    assert_eq!(
        bad_path.validate().unwrap_err().code,
        Code::IntegrityFailure
    );

    let mut oversize = pre.clone();
    oversize.max_total_bytes = DOCS_MAX_TOTAL_BYTES + 1;
    assert_eq!(
        oversize.validate().unwrap_err().code,
        Code::IntegrityFailure
    );
}
