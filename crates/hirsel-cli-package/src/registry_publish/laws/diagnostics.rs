use super::{Fixture, Peer, Root, fs, json, write_registry_dependency};
use hirsel_pkg::origin::Origin;
use hirsel_pkg::package_content::Id;
use hirsel_pkg::package_lock::{self, LockSource, Row, RowKind};
use hirsel_pkg::package_manifest::name::Version;
use serde_json::Value;

#[test]
fn publish_preflights_missing_and_unlogged_registry_roots() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    let origin = format!("https://{}", peer.authority);
    let base = fixture.publish("workspace/base", &["--dry-run", "--json"]);
    assert_eq!(base.0, Some(0), "{base:?}");
    let plan: Value = serde_json::from_str(&base.1).unwrap();
    let root = Root::parse(plan["result"]["root"].as_str().unwrap()).unwrap();
    write_registry_dependency(&fixture, &peer, root);
    let rows = [(
        Id {
            name: "fixture.test/base".into(),
            major: 1,
        },
        Row {
            kind: RowKind::Published {
                version: Version::parse("1.2.3").unwrap(),
                root,
                source: LockSource::Registry(Origin::parse(&origin).unwrap()),
                tested: vec![],
            },
            edges: Default::default(),
        },
    )]
    .into();
    fs::write(
        fixture.dir.path().join("external/hirsel.lock"),
        package_lock::encode(&rows),
    )
    .unwrap();
    let assert_missing = |posts: &[&str]| {
        for flags in [&[][..], &["--dry-run"][..]] {
            let failed = fixture.publish("external", flags);
            assert_eq!(failed.0, Some(3), "{failed:?}");
            for expected in [
                "fixture.test/base@1 1.2.3",
                &root.to_string(),
                &format!("Publish the dependency with this root to {origin} first."),
            ] {
                assert!(failed.2.contains(expected), "{failed:?}");
            }
            assert_eq!(peer.state.lock().unwrap().posts, posts);
            println!("{}", failed.2.trim());
        }
    };
    assert_missing(&[]);

    peer.state.lock().unwrap().hint_error = Some(503);
    for flags in [&[][..], &["--dry-run"][..]] {
        let failed = fixture.publish("external", flags);
        assert!(failed.0.is_some_and(|code| code != 0), "{failed:?}");
        assert!(
            failed.2.contains("could not verify dependency"),
            "{failed:?}"
        );
        assert!(failed.2.contains("HTTP 503"), "{failed:?}");
        assert!(!failed.2.contains("Publish the dependency"), "{failed:?}");
    }
    assert!(peer.state.lock().unwrap().posts.is_empty());
    peer.state.lock().unwrap().hint_error = None;

    fs::write(
        fixture.dir.path().join("workspace/base/lib.hirsel"),
        "pub fn one() -> u64 { 3u64 }\n",
    )
    .unwrap();
    let base = fixture.publish("workspace/base", &[]);
    assert_eq!(base.0, Some(0), "{base:?}");
    let (_, logged) = peer.state.lock().unwrap().committed["base"];
    assert_ne!(root, logged);
    assert_missing(&["base"]);

    write_registry_dependency(&fixture, &peer, logged);
    let dry = fixture.publish("external", &["--dry-run", "--json"]);
    assert_eq!(dry.0, Some(0), "{dry:?}");
    let plan: Value = serde_json::from_str(&dry.1).unwrap();
    assert_eq!(plan["result"]["child_roots"], json!([logged.to_string()]));
    assert_eq!(peer.state.lock().unwrap().posts, ["base"]);
    let real = fixture.publish("external", &[]);
    assert_eq!(real.0, Some(0), "{real:?}");
    assert_eq!(peer.state.lock().unwrap().posts, ["base", "left"]);
}

#[test]
fn publish_displays_bounded_single_line_422_details() {
    let fixture = Fixture::new();
    let peer = Peer::start();
    fixture.configure(&peer);
    let detail = "é".repeat(300);
    let tuple = json!(["check-failed", "tested root is absent"]);
    let cases = [
        (
            tuple.to_string(),
            "registry_check_failed",
            "tested root is absent".into(),
        ),
        (
            json!({"code":"invalid", "detail":"missing\r\nchild \u{202e}root"}).to_string(),
            "registry_invalid",
            "missing child root".into(),
        ),
        (
            json!({"error":"invalid", "message":"expected a release"}).to_string(),
            "registry_invalid",
            "expected a release".into(),
        ),
        (
            json!({"reason":"", "error":"release check refused"}).to_string(),
            "registry_invalid",
            "release check refused".into(),
        ),
        (
            "\r\nmissing \x1bchild\t root\n".into(),
            "registry_invalid",
            "missing child root".into(),
        ),
        (detail, "registry_invalid", format!("{}…", "é".repeat(254))),
        (
            String::new(),
            "registry_invalid",
            "the submission is malformed or inconsistent".into(),
        ),
    ];
    for (body, code, message) in cases {
        peer.state.lock().unwrap().refusal = Some((422, body.into_bytes()));
        let failed = fixture.publish("workspace/base", &[]);
        assert_eq!(failed.0, Some(3), "{failed:?}");
        assert!(
            failed.2.lines().any(|line| {
                line == format!("{code}: https://{}: {message} (HTTP 422)", peer.authority)
            }),
            "{failed:?}"
        );
        println!("{}", failed.2.trim());
    }
    assert!(peer.state.lock().unwrap().committed.is_empty());
}
