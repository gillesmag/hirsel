use super::*;
use std::io::BufReader;

#[test]
fn hcl2_sources_frame_exact_package_lengths_and_history() {
    let head_root = ContentHash([7; 32]);
    let child_root = ContentHash([9; 32]);
    let make = |root, len, source| PackageInput {
        root,
        len,
        source: BufReader::with_capacity(1, source),
    };
    let history = [HistoryRow {
        origin: "https://pkg.example".into(),
        identity: "acme.dev/child@1".into(),
        version: "1.2.3".into(),
        root: child_root,
    }];
    let caps = CheckLibraryCaps {
        max_raw_content_bytes: 5,
        max_total_content_bytes: 8,
        max_packages: 2,
        max_history_metadata_bytes: 4 + 44 + 19 + 16 + 5,
        ..CheckLibraryCaps::REGISTRY
    };
    for (head, child, expected) in [
        (
            b"abcdef".as_slice(),
            b"XYZ".as_slice(),
            Some(io::ErrorKind::InvalidData),
        ),
        (
            b"abcde".as_slice(),
            b"XYZ!".as_slice(),
            Some(io::ErrorKind::InvalidData),
        ),
        (
            b"abcde".as_slice(),
            b"XY".as_slice(),
            Some(io::ErrorKind::UnexpectedEof),
        ),
        (
            b"abcd".as_slice(),
            b"XYZ".as_slice(),
            Some(io::ErrorKind::UnexpectedEof),
        ),
        (b"abcde".as_slice(), b"XYZ".as_slice(), None),
    ] {
        let mut wire = Vec::new();
        let result = write_wire_packages(
            &mut wire,
            make(head_root, 5, head),
            [make(child_root, 3, child)].into_iter(),
            caps,
            |writer, package| package.write(writer, false),
        )
        .and_then(|()| write_wire_history(&mut wire, &history));
        if let Some(kind) = expected {
            assert_eq!(result.unwrap_err().kind(), kind);
            assert!(matches!(
                read_wire_request(wire.as_slice(), |_: [u8; 32], _| Ok(())),
                Err(Failure::Rejected(reason)) if reason.starts_with("truncated request")
            ));
            continue;
        }
        result.unwrap();
        let mut packages = Vec::new();
        let Ok((root, rows, output_bytes)) =
            read_wire_request(wire.as_slice(), |root: [u8; 32], bytes| {
                packages.push((root, bytes));
                Ok(())
            })
        else {
            panic!("exact-length source refused");
        };
        assert_eq!(root, head_root.0);
        assert_eq!(
            packages,
            [
                (head_root.0, b"abcde".to_vec()),
                (child_root.0, b"XYZ".to_vec())
            ]
        );
        let [row] = rows.as_slice() else {
            panic!("expected exactly one history row");
        };
        assert_eq!(
            (&*row.origin, &*row.identity, &*row.version, row.root),
            (
                "https://pkg.example",
                "acme.dev/child@1",
                "1.2.3",
                child_root.0
            )
        );
        assert_eq!(output_bytes as u64, caps.output_bytes);
        wire.push(0);
        assert!(
            matches!(read_wire_request(wire.as_slice(), |_: [u8; 32], _| Ok(())),
            Err(Failure::Rejected(reason)) if reason == "trailing bytes in check_library request")
        );
    }
}
