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
    assert_eq!(launch.word(33, 0), 0);
    let mut assets = [0; 32];
    assets[31] = 0xfe;
    let launch = launch.with_asset_generation(Some(assets));
    assert_eq!(launch.word(33, 0), 32);
    assert_eq!(launch.word(34, 31), 0xfe);
    assert_eq!(launch.word(34, 32), 0);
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
    let mut launch = Metadata::source("test", 16, false);
    for w in [0, 33, u32::MAX] {
        assert!(exchange::SourceWindow::from_installed(w).is_none());
    }
    for w in 1..=32 {
        launch.source_window = exchange::SourceWindow::from_installed(w).unwrap();
        assert!(
            launch
                .serving_fields()
                .ends_with(&[w as u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        );
    }
    let launch = Metadata::source("test", 16, false);
    let absent = launch.serving_fields();
    let prefix = absent
        .strip_suffix(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        .expect("source window and empty call tables");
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
    let fixture = "080000000100000001000000680700000000000000000102030405060708090a0b0c0d0e0f02000000030000007372630102030405010000007301000000090909090909090909090909090909090909090909090909090909090909090901000000780200000000000000000000000100000065010000004b010000004101000000520d0000000000000011000000000000001300000000000000030000007372630102030405010000007300000000010000007903000000000000000100000003000000647374010203040601000000740000000000000000";
    assert_eq!(
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        fixture
    );
    let decoded = Metadata::from_serving_fields(&installed).expect("installed fields decode");
    assert_eq!(decoded.serving_fields(), installed);
}

#[test]
fn serving_fields_decode_exactly_what_runner_reads() {
    let classes = vec![
        LaunchClass {
            param: 2,
            tag: [1, 2, 3, 4, 5],
            bound: 64,
            fence: b"f".into(),
            key_bytes: 128,
            seed_bytes: 4096,
            front_origin: "https://o".into(),
            name: "room".into(),
            incarnation: 7,
            room: LaunchRoom::Pool("p".into()),
            tenant: "t".into(),
            hub: ("h".into(), 3),
        },
        LaunchClass {
            param: 5,
            tag: [9; 5],
            bound: 1,
            fence: Vec::new(),
            key_bytes: 0,
            seed_bytes: 0,
            front_origin: String::new(),
            name: "solo".into(),
            incarnation: 0,
            room: LaunchRoom::ScopedPool(3),
            tenant: String::new(),
            hub: (String::new(), 0),
        },
    ];
    let mut launch = Metadata::embedded(Some([7; 32]), "x86_64-unknown-linux-gnu", 419, false)
        .with_launch_identity(Some([3; 32]), true)
        .with_wake(250)
        .with_store_id(Some((5, 6)))
        .with_witness(Some(11))
        .with_move_envelope(b"mv".into())
        .with_serving_generation(9)
        .with_asset_generation(Some([0xa5; 32]))
        .with_retention(vec![0x3c])
        .with_classes(classes.clone());
    launch.set_seated(true);
    launch.set_has_places(true);
    launch.source_window = exchange::SourceWindow::from_installed(4).unwrap();
    let bytes = launch.serving_fields();
    let d = Metadata::from_serving_fields(&bytes).expect("served fields decode");
    assert_eq!(
        (d.n_place(), d.n_place_explicit(), d.revision(), d.digest()),
        (419, true, Some([3; 32]), &[7; 32][..])
    );
    assert_eq!(d.asset_generation, Some([0xa5; 32]));
    assert_eq!(d.target(), "x86_64-unknown-linux-gnu");
    assert_eq!(
        (d.is_wake(), d.idle_ms(), d.store_id()),
        (true, 250, Some((5, 6)))
    );
    assert_eq!((d.witness(), d.serving_generation()), (Some(11), 9));
    assert_eq!((d.has_places(), d.source_window.get()), (true, 4));
    assert_eq!(d.classes(), &classes[..]);
    assert_eq!(d.serving_fields(), bytes);

    let plain = Metadata::source("t", 1, false).serving_fields();
    assert_eq!(plain.len(), 81);
    let d = Metadata::from_serving_fields(&plain).expect("plain fields decode");
    assert!(d.digest().is_empty() && d.revision().is_none() && d.witness().is_none());
    assert_eq!(d.serving_fields(), plain);
    let patched = |at: usize, with: &[u8]| {
        let mut b = plain.clone();
        b[at..at + with.len()].copy_from_slice(with);
        b
    };
    let refused = [
        ("short", plain[..80].to_vec()),
        ("trailing byte", [&plain[..], &[0]].concat()),
        ("explicit flag 2", patched(8, &[2])),
        (
            "revision of 31 bytes",
            [&plain[..9], &[31, 0, 0, 0], &[0; 31], &plain[13..]].concat(),
        ),
        (
            "digest of 31 bytes",
            [&plain[..13], &[31, 0, 0, 0], &[0; 31], &plain[17..]].concat(),
        ),
        ("target not UTF-8", patched(21, &[0xff])),
        ("wake flag 2", patched(22, &[2])),
        ("store flag 2", patched(31, &[2])),
        ("seated flag 2", patched(55, &[2])),
        ("has_places flag 2", patched(56, &[2])),
        ("a class count past the end", patched(57, &[1])),
        ("window 0", patched(65, &[0])),
        ("window 33", patched(65, &[33])),
        ("call tables with present word 2", patched(69, &[2])),
    ];
    for (case, bytes) in refused {
        assert!(Metadata::from_serving_fields(&bytes).is_none(), "{case}");
    }
}

#[test]
fn native_metadata_digest_is_lazy_offloaded_once_and_cached_across_clones() {
    use std::io::Read as _;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static OFFLOAD_CALLS: AtomicUsize = AtomicUsize::new(0);
    fn count_offload(resolve: Box<dyn FnOnce() + Send>) {
        OFFLOAD_CALLS.fetch_add(1, Ordering::AcqRel);
        resolve();
    }

    let launch =
        Metadata::native("x86_64-unknown-linux-gnu", 419, false).with_digest_offload(count_offload);
    assert_eq!(
        launch.digest_resolved(),
        !DEFERRED_NATIVE_DIGEST,
        "Metadata::native must keep MappedImage::digest lazy on Linux"
    );
    assert_eq!(launch.word(0, 0), 419);
    assert_eq!(launch.word(3, 0), "x86_64-unknown-linux-gnu".len() as u64);
    assert_eq!(launch.word(5, 0), 0);
    assert_eq!(launch.digest_resolved(), !DEFERRED_NATIVE_DIGEST);
    assert_eq!(OFFLOAD_CALLS.load(Ordering::Acquire), 0);

    let clone = launch.clone();
    assert_eq!(clone.digest_resolved(), !DEFERRED_NATIVE_DIGEST);

    let digest = launch.digest();
    assert_eq!(digest.len(), 32);
    assert!(launch.digest_resolved());
    assert!(clone.digest_resolved());
    assert_eq!(
        OFFLOAD_CALLS.load(Ordering::Acquire),
        usize::from(DEFERRED_NATIVE_DIGEST)
    );

    assert_eq!(clone.digest(), digest);
    assert_eq!(launch.word(1, 0), 32);
    assert_eq!(launch.word(2, 0), u64::from(digest[0]));
    assert_eq!(
        OFFLOAD_CALLS.load(Ordering::Acquire),
        usize::from(DEFERRED_NATIVE_DIGEST)
    );

    let mut image = Vec::new();
    running_image().unwrap().read_to_end(&mut image).unwrap();
    let expected = hash_bytes(&image);
    assert_eq!(digest, &expected[..]);
}
