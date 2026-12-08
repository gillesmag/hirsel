//! Parser and editor-buffer laws. This target does not link the compiler.
mod documents;
mod file_uri;
mod semantic_tokens;

use documents::{Change, Document, Encoding, SourceOverlay, Text, file_path, file_uri};
use semantic_tokens::{Kind, provider, tokens};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

#[test]
fn token_deltas_use_crlf_lines_and_mark_resolved_constants_readonly() {
    let text = Text::new(bytes::Bytes::from_static(
        b"const threshold = 7u64\r\n// sample\r\nthreshold",
    ));
    let resolved = BTreeMap::from([(text.bytes.len() as u32, Kind::Constant)]);
    let result = tokens(&text, Encoding::Utf8, &resolved).unwrap();
    assert_eq!(
        result["data"],
        json!([
            0, 0, 5, 0, 0, 0, 6, 9, 3, 1, 0, 10, 1, 7, 0, 0, 2, 4, 4, 0, 1, 0, 9, 6, 0, 1, 0, 9, 3,
            1,
        ])
    );
}

#[test]
fn token_kinds_follow_the_advertised_legend() {
    let text = Text::new(bytes::Bytes::from_static(b"cap.port"));
    let resolved = BTreeMap::from([(3, Kind::Capability), (8, Kind::Property)]);
    let result = tokens(&text, Encoding::Utf16, &resolved).unwrap();
    let data = result["data"].as_array().unwrap();
    let legend = provider()["legend"]["tokenTypes"].clone();
    assert_eq!(legend[data[3].as_u64().unwrap() as usize], "capability");
    assert_eq!(legend[data[8].as_u64().unwrap() as usize], "property");
}

#[test]
fn utf16_edits_cannot_split_a_surrogate_pair_or_advance_the_version_on_refusal() {
    let encoding = Encoding::negotiate(&json!({
        "capabilities": {"general": {"positionEncodings": ["utf-16", "utf-8"]}},
    }));
    assert_eq!(encoding.name(), "utf-16");
    let path = Path::new("/workspace/test with spaces/main.hirsel");
    let uri = file_uri(path);
    assert_eq!(file_path(&uri).as_deref(), Some(path));
    let mut overlay = SourceOverlay::from([(
        path.to_owned(),
        Document::open(uri.clone(), 1, "a🚲\r\nnext".into()),
    )]);
    let document = overlay.get_mut(path).unwrap();
    let change = |start| {
        serde_json::from_value::<Change>(json!({
            "range": {
                "start": {"line": 0, "character": start},
                "end": {"line": 0, "character": 3},
            },
            "text": "b",
        }))
        .unwrap()
    };
    assert_eq!(
        document.text.position(5, encoding),
        Some(json!({"line": 0, "character": 3}))
    );
    assert!(document.change(2, vec![change(2)], encoding).is_none());
    assert_eq!(document.version, 1);
    assert_eq!(document.uri, uri);
    document.change(2, vec![change(1)], encoding).unwrap();
    assert_eq!(document.text.bytes.as_ref(), b"ab\r\nnext");
    assert_eq!(document.version, 2);
}
