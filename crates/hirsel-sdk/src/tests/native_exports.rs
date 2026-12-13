use super::*;

#[test]
fn native_exports_keep_delimiter_and_escape_lookalikes_distinct() {
    let d = Describe {
        digest: vec![1],
        target: "t".into(),
        n_place: 16,
        revision: vec![],
        exported: [
            entry("a", "b"),
            entry("a/b", "c"),
            entry("a_b", "c"),
            entry("a__b", "c"),
            entry("a%2Eb", "a%2Fb"),
            entry("h_612e62", "h_612f62"),
        ]
        .into(),
        tables: vec![],
        bindings: vec![],
        hooks: vec![],
        host_entries: vec![],
        sizing: None,
    };
    let out = tempfile::tempdir().unwrap();
    let frame = include_bytes!("../../../../core/programs/runner/frame-schema.bin");
    let rust = out.path().join("native_place");
    write_rust_remote(&d, frame, &rust).unwrap();
    let rust = std::fs::read_to_string(rust.join("src/lib.rs")).unwrap();
    let swift = out.path().join("swift_place");
    write_swift_remote(&d, frame, &swift).unwrap();
    let swift = std::fs::read_to_string(swift.join("Sources/SwiftPlace/Place.swift")).unwrap();
    for module in ["a_b", "a__b", "h_612e62", "h_685f363132653632"] {
        assert!(rust.contains(&format!("pub mod {module} {{")), "{module}");
        assert!(
            swift.contains(&format!("public enum `{module}` {{")),
            "{module}"
        );
    }
    for leaf in ["b", "c", "h_612f62", "h_685f363132663632"] {
        assert!(rust.contains(&format!("pub const {leaf}:")), "{leaf}");
        assert!(
            swift.contains(&format!("public static let `{leaf}` =")),
            "{leaf}"
        );
    }
    let hirsel = hirsel::generate(&d, "native_place").unwrap();
    for scope in [
        "a__b",
        "a__b__c",
        "a_b__c",
        "h_615f5f62__c",
        "h_612e62__h_612f62",
        "h_685f363132653632__h_685f363132663632",
    ] {
        assert!(
            hirsel["live.hirsel"].contains(&format!("pub fn entry_{scope}__z(")),
            "{scope}"
        );
    }
}

#[test]
fn native_exports_gate_slot_reads_on_declared_disclosure() {
    let d = Describe {
        digest: vec![1],
        target: "t".into(),
        n_place: 16,
        revision: vec![],
        exported: board_entries(),
        tables: vec![],
        bindings: vec![],
        hooks: vec![],
        host_entries: vec![],
        sizing: None,
    };
    let out = tempfile::tempdir().unwrap();
    let frame = include_bytes!("../../../../core/programs/runner/frame-schema.bin");
    let rust = out.path().join("native_place");
    write_rust_remote(&d, frame, &rust).unwrap();
    let rust = std::fs::read_to_string(rust.join("src/lib.rs")).unwrap();
    let swift = out.path().join("swift_place");
    write_swift_remote(&d, frame, &swift).unwrap();
    let swift = std::fs::read_to_string(swift.join("Sources/SwiftPlace/Place.swift")).unwrap();
    for (slot, access) in [("0, \"cards\"", "Keyed"), ("1, \"comments\"", "Opaque")] {
        let declared = format!("access::{access}> = hirsel_client::bindings::Slot::new({slot})");
        assert!(rust.has(&declared), "{declared}");
    }
    assert!(rust.has("hirsel_client::bindings::Retention::Pinnable { max_bytes: 1048576 }"));
    for (slot, access) in [
        ("0, name: \"cards\"", "Keyed"),
        ("1, name: \"comments\"", "Opaque"),
    ] {
        let declared = format!("{access}Slot>(index: {slot})");
        assert!(swift.has(&declared), "{declared}");
    }
    assert!(swift.has("retention: .pinnable(maxBytes: 1048576)"));
}
