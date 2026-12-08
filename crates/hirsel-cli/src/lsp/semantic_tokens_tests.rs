use super::*;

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
