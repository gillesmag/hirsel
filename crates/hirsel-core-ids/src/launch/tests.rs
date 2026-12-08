use super::*;

#[test]
fn identity_unavailable() {
    let missing = std::env::temp_dir().join(format!("hirsel-no-image-{}", std::process::id()));
    let launch = Metadata::artifact(&missing, "aarch64-unknown-linux-gnu", 73, false);
    assert!(launch.digest().is_empty());
    assert!(launch.unavailable().is_some());
    assert_eq!(launch.n_place(), 73);
    assert_eq!(launch.target(), "aarch64-unknown-linux-gnu");
    assert!(Metadata::source("test", 1, true).digest().is_empty());
    assert!(
        Metadata::embedded(None, "test", 1, false)
            .digest()
            .is_empty()
    );
}

#[test]
fn artifact_identity_and_embedder_inputs_are_owned() {
    let path = std::env::temp_dir().join(format!("hirsel-launch-image-{}", std::process::id()));
    std::fs::write(&path, b"abc").unwrap();
    let launch = Metadata::artifact(&path, "target", 419, true);
    // FIPS 180-4 / NIST SHA-256 abc vector, no identity-domain framing.
    assert_eq!(
        launch.digest(),
        &[
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad
        ]
    );
    std::fs::write(&path, b"changed").unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(launch.digest()[0], 0xba);
    let mut digest = [7; 32];
    let mut target = "target".to_owned();
    let embedded = Metadata::embedded(Some(digest), &target, 419, true);
    digest.fill(8);
    target.clear();
    assert_eq!(embedded.digest(), &[7; 32]);
    assert_eq!(embedded.target(), "target");
    assert_eq!(embedded.word(0, 0), 419);
    assert_eq!(embedded.word(5, 0), 1);
}

#[test]
fn place_registry_and_retention_have_distinct_launch_words() {
    let mut launch = Metadata::source("test", 1, false).with_retention(vec![0x3c, 0xd2]);
    assert_eq!(launch.word(29, 0), 0);
    launch.set_has_places(true);
    assert_eq!(launch.word(29, 0), 1);
    assert_eq!(launch.word(30, 0), 2);
    assert_eq!(launch.word(31, 0), 0x3c);
    assert_eq!(launch.word(31, 1), 0xd2);
    assert_eq!(launch.word(31, 2), 0);
}

#[test]
fn serving_assignment_encodes_both_hub_binding_kinds() {
    let source = HubClassScope {
        class_name: "src".into(),
        tag: [1, 2, 3, 4, 5],
        fence: b"s".into(),
    };
    let entry = HubBinding {
        source: source.clone(),
        source_template: Some([9; 32]),
        parameter: "x".into(),
        position: 2,
        endpoint: HubEndpoint::HubEntry(HubEntryBinding {
            name: "e".into(),
            key: b"K".into(),
            args: b"A".into(),
            result: b"R".into(),
            bytes_max: 13,
            steps: 17,
            reply_max: 19,
        }),
    };
    let delegate = HubBinding {
        source,
        source_template: None,
        parameter: "y".into(),
        position: 3,
        endpoint: HubEndpoint::DelegatedPlaces(HubClassScope {
            class_name: "dst".into(),
            tag: [1, 2, 3, 4, 6],
            fence: b"t".into(),
        }),
    };
    let launch = Metadata::source("test", 16, false);
    let absent = launch.serving_fields();
    let prefix = absent.strip_suffix(&[0; 4]).expect("None tag");
    let installed = launch
        .with_hub_bindings(HubBindings {
            hub: "h".into(),
            activation: 7,
            catalog_instance: std::array::from_fn(|i| i as u8),
            rows: vec![entry, delegate],
        })
        .serving_fields();
    let bytes = installed
        .strip_prefix(prefix)
        .expect("unchanged serving fields");
    let fixture = "0100000001000000680700000000000000000102030405060708090a0b0c0d0e0f02000000030000007372630102030405010000007301000000090909090909090909090909090909090909090909090909090909090909090901000000780200000000000000000000000100000065010000004b010000004101000000520d000000000000001100000000000000130000000000000003000000737263010203040501000000730000000001000000790300000000000000010000000300000064737401020304060100000074";
    assert_eq!(
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        fixture
    );
}
