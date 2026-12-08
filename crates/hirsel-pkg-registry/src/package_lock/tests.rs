use super::*;
use crate::origin::Origin;
use crate::package_content::Root;
use hirsel_pkg::package_lock::{LockSource, parse_rows, pinned_roots, published_roots};
use hirsel_pkg::package_manifest::name::Version;

fn id(name: &str, major: u32) -> Id {
    Id {
        name: name.into(),
        major,
    }
}

fn root(byte: u8) -> Root {
    Root([byte; 32])
}

#[test]
fn canonical_hcfg_lock_round_trips_every_variant() {
    let r_a = root(0x11);
    let r_b = root(0x22);
    let r_c = root(0x33);
    let r_d = root(0x44);
    let r_e = root(0x55);
    let r_f = root(0x66);
    let r_g = root(0x77);
    let r_m = root(0x88);
    let rev = "0123456789abcdef0123456789abcdef01234567";
    let rows = BTreeMap::from([
        (
            id("fixture.test/a", 1),
            Row {
                kind: RowKind::Published {
                    version: Version::parse("1.2.3").unwrap(),
                    root: r_a,
                    source: LockSource::Archive("vendor/a.hpkg".into()),
                    tested: vec![TestedOverride {
                        edge: id("fixture.test/b", 1),
                        root: root(0x99),
                    }],
                },
                edges: BTreeSet::from([id("fixture.test/b", 1), id("std", 1)]),
            },
        ),
        (
            id("fixture.test/b", 1),
            Row {
                kind: RowKind::Published {
                    version: Version::parse("1.0.0").unwrap(),
                    root: r_b,
                    source: LockSource::Via(id("fixture.test/a", 1)),
                    tested: Vec::new(),
                },
                edges: BTreeSet::new(),
            },
        ),
        (
            id("fixture.test/c", 1),
            Row {
                kind: RowKind::Published {
                    version: Version::parse("1.0.0").unwrap(),
                    root: r_c,
                    source: LockSource::Registry(Origin::parse("https://pkg.hirsel.ai").unwrap()),
                    tested: Vec::new(),
                },
                edges: BTreeSet::new(),
            },
        ),
        (
            id("fixture.test/d", 1),
            Row {
                kind: RowKind::Published {
                    version: Version::parse("1.0.0").unwrap(),
                    root: r_d,
                    source: LockSource::Store,
                    tested: Vec::new(),
                },
                edges: BTreeSet::new(),
            },
        ),
        (
            id("fixture.test/e", 1),
            Row {
                kind: RowKind::Published {
                    version: Version::parse("1.0.0").unwrap(),
                    root: r_e,
                    source: LockSource::Url("https://example.test/e.hpkg".into()),
                    tested: Vec::new(),
                },
                edges: BTreeSet::new(),
            },
        ),
        (
            id("fixture.test/f", 1),
            Row {
                kind: RowKind::Published {
                    version: Version::parse("1.0.0").unwrap(),
                    root: r_f,
                    source: LockSource::Git {
                        url: "https://github.com/hirsel-lang/f".into(),
                        rev: rev.into(),
                        dir: Some("sub/pkg".into()),
                    },
                    tested: Vec::new(),
                },
                edges: BTreeSet::new(),
            },
        ),
        (
            id("fixture.test/g", 1),
            Row {
                kind: RowKind::Published {
                    version: Version::parse("1.0.0").unwrap(),
                    root: r_g,
                    source: LockSource::Git {
                        url: "https://github.com/hirsel-lang/g".into(),
                        rev: rev.into(),
                        dir: None,
                    },
                    tested: Vec::new(),
                },
                edges: BTreeSet::new(),
            },
        ),
        (
            id("fixture.test/member_exact", 1),
            Row {
                kind: RowKind::Member {
                    version: Version::parse("1.0.0").unwrap(),
                    dir: "member".into(),
                    exact_root: Some(r_m),
                },
                edges: BTreeSet::new(),
            },
        ),
        (
            id("local/app", 1),
            Row {
                kind: RowKind::Member {
                    version: Version::parse("1.0.0").unwrap(),
                    dir: ".".into(),
                    exact_root: None,
                },
                edges: BTreeSet::from([id("fixture.test/a", 1), id("std", 1)]),
            },
        ),
        (
            id("std", 1),
            Row {
                kind: RowKind::Toolchain,
                edges: BTreeSet::new(),
            },
        ),
    ]);
    let encoded = encode(&rows);
    let decoded = parse_rows(encoded.as_bytes()).unwrap();
    assert_eq!(decoded, rows);
    assert_eq!(encode(&decoded), encoded);

    let published = published_roots(encoded.as_bytes()).unwrap();
    assert_eq!(published.len(), 7);
    assert!(!published.contains_key(&r_m));

    let pinned = pinned_roots(encoded.as_bytes()).unwrap();
    assert_eq!(pinned.len(), 8);
    assert!(
        pinned
            .iter()
            .any(|(pkg, r, src)| *pkg == id("fixture.test/member_exact", 1)
                && *r == r_m
                && src == "member:member")
    );
    assert!(
        pinned
            .iter()
            .any(|(pkg, r, src)| *pkg == id("fixture.test/f", 1)
                && *r == r_f
                && src == &format!("git:https://github.com/hirsel-lang/f#{rev}/sub/pkg"))
    );

    let empty = encode(&BTreeMap::new());
    assert_eq!(parse_rows(empty.as_bytes()).unwrap(), BTreeMap::new());
}

#[test]
fn legacy_toml_lockfiles_are_detected_and_refused_with_guidance() {
    for legacy in [
        "# hirsel.lock: written by hirsel; do not edit.\nversion = 2\n",
        "version = 2\n\n[[package]]\nid = \"std@1\"\nsource = \"toolchain\"\nedges = []\n",
        "version = 1\n",
        "[[package]]\nid = \"std@1\"\n",
        "[packages]\n",
    ] {
        assert!(is_legacy_toml(legacy.as_bytes()), "{legacy:?}");
        let err = parse_rows(legacy.as_bytes()).unwrap_err();
        assert!(err.contains("TOML") && err.contains("hirsel lock"), "{err}");
        assert!(pinned_roots(legacy.as_bytes()).is_err());
        assert!(published_roots(legacy.as_bytes()).is_err());
    }
    assert!(!is_legacy_toml(
        b"// hirsel.lock\npkg_v1.Lock(packages: [])\n"
    ));
    assert!(!is_legacy_toml(b"untouched lock\n"));
}

#[test]
fn invalid_lock_invariants_are_refused() {
    let valid_root = root(0xaa).to_string();
    let bad_cases = [
        // Toolchain with scoped name
        r#"pkg_v1.Lock(packages: [("fixture.test/std@1", LockRow(kind: Toolchain, edges: []))])"#
            .to_owned(),
        // Published with local name
        format!(
            r#"pkg_v1.Lock(packages: [("local/app@1", LockRow(kind: Published(version: "1.0.0", root: "{valid_root}", source: Store), edges: []))])"#
        ),
        // Published with empty tested: Some([])
        format!(
            r#"pkg_v1.Lock(packages: [("fixture.test/a@1", LockRow(kind: Published(version: "1.0.0", root: "{valid_root}", source: Store, tested: Some([])), edges: []))])"#
        ),
        // Major version mismatch
        format!(
            r#"pkg_v1.Lock(packages: [("fixture.test/a@1", LockRow(kind: Published(version: "2.0.0", root: "{valid_root}", source: Store), edges: []))])"#
        ),
        // Duplicate edges
        r#"pkg_v1.Lock(packages: [("std@1", LockRow(kind: Toolchain, edges: ["store@1", "store@1"]))])"#
            .to_owned(),
        // Distinct spellings that normalize to the same identity
        r#"pkg_v1.Lock(packages: [("std@1", LockRow(kind: Toolchain, edges: [])), ("std@01", LockRow(kind: Toolchain, edges: []))])"#
            .to_owned(),
        // Duplicate tested override edge
        format!(
            r#"pkg_v1.Lock(packages: [("fixture.test/a@1", LockRow(kind: Published(version: "1.0.0", root: "{valid_root}", source: Store, tested: Some([TestedOverride(edge: "fixture.test/b@1", root: "{valid_root}"), TestedOverride(edge: "fixture.test/b@1", root: "{valid_root}")])), edges: []))])"#
        ),
        // Invalid Via id
        format!(
            r#"pkg_v1.Lock(packages: [("fixture.test/a@1", LockRow(kind: Published(version: "1.0.0", root: "{valid_root}", source: Via("not-an-id")), edges: []))])"#
        ),
        // Non-https URL
        format!(
            r#"pkg_v1.Lock(packages: [("fixture.test/a@1", LockRow(kind: Published(version: "1.0.0", root: "{valid_root}", source: Url("http://example.test/a.hpkg")), edges: []))])"#
        ),
        // Unnormalized Archive path
        format!(
            r#"pkg_v1.Lock(packages: [("fixture.test/a@1", LockRow(kind: Published(version: "1.0.0", root: "{valid_root}", source: Archive("../escape.hpkg")), edges: []))])"#
        ),
        // Unnormalized Member dir
        r#"pkg_v1.Lock(packages: [("local/app@1", LockRow(kind: Member(version: "1.0.0", dir: "./app"), edges: []))])"#
            .to_owned(),
        // Invalid Git rev
        format!(
            r#"pkg_v1.Lock(packages: [("fixture.test/a@1", LockRow(kind: Published(version: "1.0.0", root: "{valid_root}", source: Git(url: "https://github.com/hirsel-lang/a", rev: "short")), edges: []))])"#
        ),
        // Invalid Registry origin
        format!(
            r#"pkg_v1.Lock(packages: [("fixture.test/a@1", LockRow(kind: Published(version: "1.0.0", root: "{valid_root}", source: Registry("not-an-origin")), edges: []))])"#
        ),
        // Unknown field in .hcfg
        r#"pkg_v1.Lock(packages: [], extra: 1)"#.to_owned(),
    ];
    for doc in bad_cases {
        assert!(
            parse_rows(doc.as_bytes()).is_err(),
            "accepted invalid lock: {doc}"
        );
    }
}
