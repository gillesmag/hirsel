use super::*;

// Literal wire fixture: all gates, then three package identities in name/version order.
const SCOPED: &[u8] = b"\x7f\x01\x03\x03app\x011\x03app\x0220\x03dep\x011";

#[test]
fn scoped_options_round_trip_canonical_bytes() {
    let options = Options {
        closed_executable: true,
        external_call_sites: true,
        coverage: Some(BTreeSet::from([
            PackageId::v1("dep"),
            PackageId {
                name: "app".into(),
                version: "20".into(),
            },
            PackageId::v1("app"),
        ])),
        recording: true,
        capture: true,
        no_returnable: true,
        returnable_report: true,
        release_pass_hook: true,
    };
    assert_eq!(options.encode(), SCOPED);
    assert_eq!(Options::decode(SCOPED), Ok(options));
}

#[test]
fn every_gate_has_its_own_bit_and_empty_coverage_stays_enabled() {
    for flags in 0u8..=0x7f {
        let expected = Options {
            closed_executable: flags & 0x01 != 0,
            external_call_sites: flags & 0x02 != 0,
            recording: flags & 0x04 != 0,
            capture: flags & 0x08 != 0,
            no_returnable: flags & 0x10 != 0,
            returnable_report: flags & 0x20 != 0,
            release_pass_hook: flags & 0x40 != 0,
            coverage: None,
        };
        assert_eq!(expected.encode(), [flags, 0]);
        assert_eq!(Options::decode(&[flags, 0]).as_ref(), Ok(&expected));
        let scoped = Options {
            coverage: Some(BTreeSet::new()),
            ..expected
        };
        assert_eq!(scoped.encode(), [flags, 1, 0]);
        assert_eq!(Options::decode(&[flags, 1, 0]), Ok(scoped));
        assert_eq!(Options::decode(&[flags | 0x80, 0]), Err(Corrupt));
    }
}

#[test]
fn refuses_malformed_and_noncanonical_options() {
    for end in 0..SCOPED.len() {
        assert_eq!(
            Options::decode(&SCOPED[..end]),
            Err(Corrupt),
            "prefix {end}"
        );
    }
    let mut trailing = SCOPED.to_vec();
    trailing.push(0);
    for (reason, bytes) in [
        ("trailing bytes", trailing.as_slice()),
        ("unknown coverage tag", b"\x00\x02"),
        ("payload after disabled coverage", b"\x00\x00\x00"),
        ("overlong package count", b"\x00\x01\x80\x00"),
        (
            "overflowing package count",
            b"\x00\x01\xff\xff\xff\xff\xff\xff\xff\xff\xff\x02",
        ),
        ("overlong name length", b"\x00\x01\x01\x81\x00a\x011"),
        ("overlong version length", b"\x00\x01\x01\x01a\x81\x001"),
        ("invalid UTF-8 name", b"\x00\x01\x01\x01\xff\x011"),
        ("invalid UTF-8 version", b"\x00\x01\x01\x01a\x01\xff"),
        ("duplicate package", b"\x00\x01\x02\x01a\x011\x01a\x011"),
        ("descending packages", b"\x00\x01\x02\x01b\x011\x01a\x011"),
        ("descending versions", b"\x00\x01\x02\x01a\x012\x01a\x011"),
    ] {
        assert_eq!(Options::decode(bytes), Err(Corrupt), "{reason}");
    }
}
