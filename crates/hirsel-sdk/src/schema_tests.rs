use super::*;

#[test]
fn sdk_schema_nesting_refuses_deep_types() {
    let nested = |version: u8, prefix: &[u8], depth: usize, suffix: &[u8]| {
        let mut bytes = Vec::with_capacity(5 + prefix.len() * depth + 1 + suffix.len() * depth);
        bytes.extend_from_slice(&[version, 0, 0, 0, 0]);
        for _ in 0..depth {
            bytes.extend_from_slice(prefix);
        }
        bytes.push(0);
        for _ in 0..depth {
            bytes.extend_from_slice(suffix);
        }
        bytes
    };
    assert!(Schema::read(&nested(3, &[0x0e], MAX_SCHEMA_DEPTH, &[])).is_ok());

    let mut huge = vec![3, 0, 0, 0, 0];
    huge.resize(5 + 100 * 1024, 0x0e);
    huge.push(0);
    assert_eq!(
        Schema::read(&huge).unwrap_err().to_string(),
        "Malformed: schema nesting exceeds limit"
    );

    for (version, prefix, suffix) in [
        (3u8, &[14u8][..], &[][..]),
        (3, &[15], &[0]),
        (3, &[16], &[]),
        (3, &[17], &[0]),
        (3, &[18, 1, 0, 0, 0], &[]),
        (4, &[21], &[]),
    ] {
        assert_eq!(
            Schema::read(&nested(version, prefix, MAX_SCHEMA_DEPTH + 1, suffix))
                .unwrap_err()
                .to_string(),
            "Malformed: schema nesting exceeds limit"
        );
    }

    // Deep nesting inside a nominal definition body is bounded by the same cap.
    let mut def_deep = vec![3, 1, 0, 0, 0, 1, 0, 0, 0, b'D', 0, 0, 0, 0, 2];
    def_deep.resize(def_deep.len() + MAX_SCHEMA_DEPTH + 1, 0x0e);
    def_deep.extend_from_slice(&[0, 19, 0, 0, 0, 0]);
    assert_eq!(
        Schema::read(&def_deep).unwrap_err().to_string(),
        "Malformed: schema nesting exceeds limit"
    );
}

#[test]
fn sdk_schema_refuses_malformed_and_truncated_inputs() {
    for (bytes, expected) in [
        (&[][..], "Malformed: truncated"),
        (&[3, 0, 0, 0, 0, 14][..], "Malformed: truncated"),
        (&[3, 0, 0, 0, 0, 15, 6][..], "Malformed: truncated"),
        (
            &[3, 0, 0, 0, 0, 18, 2, 0, 0, 0, 6][..],
            "Malformed: truncated",
        ),
        // Huge tuple arity must refuse on truncation without pre-allocating.
        (
            &[3, 0, 0, 0, 0, 18, 0xff, 0xff, 0xff, 0xff][..],
            "Malformed: truncated",
        ),
        (&[99, 0, 0, 0, 0, 0][..], "Malformed: schema version"),
        (&[3, 0, 0, 0, 0, 255][..], "Malformed: schema opcode 255"),
        (&[3, 0, 0, 0, 0, 21, 0][..], "Malformed: schema opcode 21"),
        (&[3, 0, 0, 0, 0, 0, 0][..], "Malformed: trailing bytes"),
        (
            &[3, 1, 0, 0, 0, 1, 0, 0, 0, b'X', 0, 0, 0, 0, 9, 0][..],
            "Malformed: schema definition kind",
        ),
        (
            &[
                3, 1, 0, 0, 0, 1, 0, 0, 0, b'X', 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 1, 0, 0, 0, b'a', 0,
                0,
            ][..],
            "Malformed: schema tombstone",
        ),
        (
            &[3, 0, 0, 0, 0, 19, 0, 0, 0, 0][..],
            "Malformed: schema definition reference",
        ),
    ] {
        assert_eq!(Schema::read(bytes).unwrap_err().to_string(), expected);
    }
}
