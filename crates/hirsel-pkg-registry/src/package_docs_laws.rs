//! G-51 laws for the authenticated docs entry, at the `pack` and archive-reader boundaries.

use crate::package_content::PackageArchive;
use crate::package_content::Root;
use crate::package_resolve::Resolution;
use crate::package_sources::PackageSources;
use crate::package_workspace::Workspace;
use bytes::Bytes;
use hirsel_pkg::package_docs::*;
use hirsel_pkg::publication_closure::{Key, write_member_prefix};
use std::fs;

const MANIFEST: &str = r#"pkg_v1.Package(name: "fixture.test/demo", version: "1.0.0", min_hirsel: "0.5.0", charge: ChargeV1, sources: [("demo.hirsel", "demo")], dependencies: [])"#;

/// A one-package workspace with `docs` written beside it, packed by `make_archive`.
fn pack(docs: &[(&str, &[u8])]) -> Result<(Bytes, PackageArchive), String> {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("demo.hirsel"),
        "pub fn one() -> u64 { 1u64 }\n",
    )
    .unwrap();
    fs::write(dir.path().join(crate::package_dir::MANIFEST), MANIFEST).unwrap();
    for (name, bytes) in docs {
        fs::write(dir.path().join(name), bytes).unwrap();
    }
    let workspace = Workspace::discover(dir.path()).unwrap().unwrap();
    let id = workspace.member.clone().unwrap();
    let store = PackageSources::new(Some(dir.path().join("packages"))).unwrap();
    let mut resolution = Resolution::resolve(workspace, store, false).unwrap();
    resolution.make_archive(&id)
}

fn read(bytes: &[u8]) -> Result<PackageArchive, String> {
    PackageArchive::decode_as(Bytes::copy_from_slice(bytes), false)
}

fn root(byte: u8) -> Root {
    Root([byte; 32])
}

/// (a) README.md and USAGE.md edits change only the docs entry: the code root, every
/// canonical library byte and the embedded source identity stay fixed.
#[test]
fn g51_docs_edits_preserve_code_and_build_identity() {
    let (bare_bytes, bare) = pack(&[]).unwrap();
    let editions: [&[(&str, &[u8])]; 4] = [
        &[("README.md", b"# Demo\n")],
        &[("README.md", b"# Demo, edited\n")],
        &[("USAGE.md", b"demo.one()\n")],
        &[("README.md", b"# Demo\n"), ("USAGE.md", b"demo.one()\n")],
    ];
    let mut digests = Vec::new();
    for docs in editions {
        let (bytes, archive) = pack(docs).unwrap();
        assert_eq!(archive.head, bare.head);
        assert_eq!(
            archive.entries.keys().collect::<Vec<_>>(),
            bare.entries.keys().collect::<Vec<_>>()
        );
        for (root, library) in &archive.entries {
            assert_eq!(library.encoded, bare.entries[root].encoded);
        }
        assert_eq!(archive.embedded_bytes(), bare.embedded_bytes());
        assert_ne!(bytes, bare_bytes);
        let entry = archive.docs.expect("docs entry");
        assert_eq!(entry.root(), bare.head);
        for (name, text) in docs {
            let document = Document::from_name(name).unwrap();
            assert_eq!(entry.document(document).unwrap().as_bytes(), *text);
        }
        digests.push(entry.digest());
    }
    digests.sort();
    digests.dedup();
    assert_eq!(digests.len(), 4, "every edition has its own docs digest");
}

/// (b) The reader exposes documents only under the exact digest and the bound root.
#[test]
fn g51_docs_digest_must_match_exactly() {
    let docs = PackageDocs::new(root(7), Some(b"# R\n".to_vec()), Some(b"u\n".to_vec()))
        .unwrap()
        .unwrap();
    let digest = docs.digest();
    assert_eq!(digest, DocsDigest::of(docs.payload()));
    assert_eq!(DocsDigest::parse(&digest.to_string()), Some(digest));
    let verified = PackageDocs::verify(digest, root(7), docs.payload()).unwrap();
    assert_eq!(verified, docs);
    assert_eq!(
        PackageDocs::verify(digest, root(8), docs.payload()),
        Err(DocsRefusal::WrongRoot {
            expected: root(8),
            found: root(7),
        })
    );
    // Every single-bit flip of the payload, the bound root included, refuses on digest.
    for at in 0..docs.payload().len() {
        for bit in 0..8 {
            let mut tampered = docs.payload().to_vec();
            tampered[at] ^= 1 << bit;
            assert_eq!(
                PackageDocs::verify(digest, root(7), &tampered),
                Err(DocsRefusal::DigestMismatch {
                    expected: digest,
                    computed: DocsDigest::of(&tampered),
                }),
                "byte {at} bit {bit}"
            );
        }
    }
    // Truncation and extension refuse on digest too.
    let payload = docs.payload();
    for tampered in [
        &payload[..payload.len() - 1],
        &[payload, &b"x"[..]].concat()[..],
    ] {
        assert!(matches!(
            PackageDocs::verify(digest, root(7), tampered),
            Err(DocsRefusal::DigestMismatch { .. })
        ));
    }
}

/// (b) In an archive the docs key is the digest: a tampered payload, a payload for another
/// root re-keyed under its own digest, and a second docs entry all refuse the archive.
#[test]
fn g51_archive_refuses_tampered_docs_entries() {
    let (bytes, archive) = pack(&[("README.md", b"# Demo\n")]).unwrap();
    let docs = archive.docs.clone().unwrap();
    let payload = docs.payload();
    let at = bytes.len() - payload.len();
    assert_eq!(
        &bytes[at..],
        payload,
        "the docs entry is last, stored verbatim"
    );
    assert_eq!(read(&bytes).unwrap().docs, Some(docs.clone()));

    let mut tampered = bytes.to_vec();
    *tampered.last_mut().unwrap() ^= 1;
    let error = read(&tampered).err().unwrap();
    assert!(
        error.starts_with("docs entry: docs entry hashes to "),
        "{error}"
    );

    let foreign = PackageDocs::new(root(9), Some(b"# Demo\n".to_vec()), None)
        .unwrap()
        .unwrap();
    let swapped = PackageArchive::encode(archive.head, &archive.entries, Some(&foreign));
    assert_eq!(
        swapped.unwrap_err(),
        format!("docs entry documents {}, not {}", root(9), archive.head)
    );
    let mut rekeyed = bytes[..at - 1 - 32 - 1].to_vec();
    write_member_prefix(
        &mut rekeyed,
        Key {
            kind: DOCS,
            digest: foreign.digest().0,
        },
        foreign.payload().len(),
    )
    .unwrap();
    rekeyed.extend_from_slice(foreign.payload());
    assert_eq!(
        read(&rekeyed).err().unwrap(),
        format!(
            "docs entry: docs entry documents {}, not {}",
            root(9),
            archive.head
        )
    );

    // Two docs entries: the count grows by one and a second, higher-keyed entry follows.
    let other = PackageDocs::new(archive.head, None, Some(b"u\n".to_vec()))
        .unwrap()
        .unwrap();
    let (first, second) = if docs.digest() < other.digest() {
        (&docs, &other)
    } else {
        (&other, &docs)
    };
    let prefix = &bytes[..at - 1 - 32 - 1];
    let count = 9 + 33;
    assert_eq!(prefix[count], 2, "one library and one docs entry");
    let mut doubled = prefix.to_vec();
    doubled[count] = 3;
    for entry in [first, second] {
        doubled.push(DOCS);
        doubled.extend_from_slice(&entry.digest().0);
        doubled.push(entry.payload().len() as u8);
        doubled.extend_from_slice(entry.payload());
    }
    assert_eq!(read(&doubled).err().unwrap(), "more than one docs entry");
}

/// (c) The 64 KiB cap covers the whole payload: the largest README fits exactly, one more
/// byte refuses at capture, construction, decoding, verification and in an archive.
#[test]
fn g51_docs_cap_and_utf8_refusals() {
    // 32-byte root, two tags and a three-byte LEB128 length.
    let largest = DOCS_LIMIT - 32 - 2 - 3;
    let fits = PackageDocs::new(root(1), Some(vec![b'a'; largest]), None)
        .unwrap()
        .unwrap();
    assert_eq!(fits.payload().len(), DOCS_LIMIT);
    assert_eq!(PackageDocs::decode(fits.payload()), Ok(fits.clone()));
    for (readme, usage) in [
        (Some(vec![b'a'; largest + 1]), None),
        (Some(vec![b'a'; largest / 2]), Some(vec![b'b'; largest / 2])),
        (None, Some(vec![b'b'; DOCS_LIMIT + 1])),
    ] {
        assert_eq!(
            PackageDocs::new(root(1), readme, usage),
            Err(DocsRefusal::TooLarge)
        );
    }
    let over = [fits.payload(), &[0u8][..]].concat();
    assert_eq!(PackageDocs::decode(&over), Err(DocsRefusal::TooLarge));
    assert_eq!(
        PackageDocs::verify(DocsDigest::of(&over), root(1), &over),
        Err(DocsRefusal::TooLarge)
    );
    let error = pack(&[("README.md", &vec![b'a'; largest + 1])])
        .err()
        .unwrap();
    assert!(
        error.ends_with(": docs entry exceeds 65536 bytes (README.md and USAGE.md together)"),
        "{error}"
    );
    let error = pack(&[("USAGE.md", &vec![b'a'; DOCS_LIMIT + 1])])
        .err()
        .unwrap();
    assert!(
        error.ends_with(": docs entry exceeds 65536 bytes (README.md and USAGE.md together)"),
        "{error}"
    );
    // An archive's oversized docs entry refuses on its declared length, before allocation.
    let (bytes, archive) = pack(&[("README.md", b"# Demo\n")]).unwrap();
    let docs = archive.docs.unwrap();
    let payload_len = docs.payload().len();
    let mut oversized = bytes[..bytes.len() - payload_len - 1 - 32 - 1].to_vec();
    write_member_prefix(
        &mut oversized,
        Key {
            kind: DOCS,
            digest: docs.digest().0,
        },
        over.len(),
    )
    .unwrap();
    oversized.extend_from_slice(&over);
    let error = read(&oversized).err().unwrap();
    assert_eq!(
        error,
        "docs entry: docs entry exceeds 65536 bytes (README.md and USAGE.md together)"
    );

    // Non-UTF-8 refuses with the document and the first invalid offset: a bare
    // continuation byte, an overlong encoding, a surrogate, a truncated sequence.
    for (bytes, offset) in [
        (&b"\x80"[..], 0),
        (&b"ok\xc0\xaf"[..], 2),
        (&b"a\xed\xa0\x80"[..], 1),
        (&b"abc\xe2\x82"[..], 3),
    ] {
        for document in Document::ALL {
            let (readme, usage) = match document {
                Document::Readme => (Some(bytes.to_vec()), Some(b"fine".to_vec())),
                Document::Usage => (Some(b"fine".to_vec()), Some(bytes.to_vec())),
            };
            let refusal = DocsRefusal::NotUtf8 { document, offset };
            assert_eq!(
                PackageDocs::new(root(1), readme.clone(), usage.clone()),
                Err(refusal.clone())
            );
            // A hand-built payload with the same bytes refuses on decode as well.
            let mut payload = root(1).0.to_vec();
            for text in [readme, usage] {
                let text = text.unwrap();
                payload.push(1);
                payload.push(text.len() as u8);
                payload.extend_from_slice(&text);
            }
            assert_eq!(PackageDocs::decode(&payload), Err(refusal.clone()));
            assert_eq!(
                PackageDocs::verify(DocsDigest::of(&payload), root(1), &payload),
                Err(refusal)
            );
            let error = pack(&[(document.name(), bytes)]).err().unwrap();
            assert!(
                error.ends_with(&format!(
                    ": {} is not UTF-8 (invalid byte at offset {offset})",
                    document.name()
                )),
                "{error}"
            );
        }
    }
}

/// Non-canonical payloads refuse: a padded length, an unknown tag, trailing bytes and a
/// truncated document.
#[test]
fn g51_docs_payload_is_canonical() {
    let mut padded = root(1).0.to_vec();
    padded.extend_from_slice(&[1, 0x81, 0x00, b'a', 0]);
    for (payload, reason) in [
        (padded, "bad number at byte 33"),
        ([&root(1).0[..], &[2, 0][..]].concat(), "bad document tag"),
        (
            [&root(1).0[..], &[1, 1, b'a', 0, 0][..]].concat(),
            "trailing bytes at 36",
        ),
        (
            [&root(1).0[..], &[1, 2, b'a'][..]].concat(),
            "truncated document",
        ),
        (
            [&root(1).0[..], &[1, 1, b'a'][..]].concat(),
            "missing document tag",
        ),
        (root(1).0[..31].to_vec(), "shorter than its root"),
    ] {
        assert_eq!(
            PackageDocs::decode(&payload),
            Err(DocsRefusal::Malformed(reason.into())),
            "{payload:?}"
        );
    }
}

/// (d) Absent documents: a package without either file packs no docs entry, an entry with
/// one document answers the other as missing, and an entry with neither refuses.
#[test]
fn g51_missing_docs_are_an_explicit_answer() {
    let (bytes, archive) = pack(&[]).unwrap();
    assert!(archive.docs.is_none());
    assert!(read(&bytes).unwrap().docs.is_none());
    assert_eq!(bytes[9 + 33], 1, "only the library entry");
    assert_eq!(PackageDocs::new(root(1), None, None), Ok(None));

    let (_, archive) = pack(&[("USAGE.md", b"")]).unwrap();
    let docs = archive.docs.unwrap();
    assert_eq!(docs.document(Document::Usage), Some(""));
    assert_eq!(docs.document(Document::Readme), None);
    assert_eq!(Document::from_name("AGENTS.md"), None);
    assert_eq!(Document::from_name("readme.md"), None);

    let neither = [&root(1).0[..], &[0, 0][..]].concat();
    assert_eq!(PackageDocs::decode(&neither), Err(DocsRefusal::Empty));
    assert_eq!(
        PackageDocs::verify(DocsDigest::of(&neither), root(1), &neither),
        Err(DocsRefusal::Empty)
    );

    // Only the two named files enter; a directory named README.md is refused, not skipped.
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("AGENTS.md"), "ignore me").unwrap();
    assert_eq!(PackageDocs::capture(dir.path(), root(1)), Ok(None));
    fs::create_dir(dir.path().join("README.md")).unwrap();
    assert!(matches!(
        PackageDocs::capture(dir.path(), root(1)),
        Err(DocsRefusal::Unreadable {
            document: Document::Readme,
            ..
        })
    ));
}
