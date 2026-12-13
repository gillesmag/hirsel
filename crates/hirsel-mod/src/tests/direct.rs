use super::{image, sample};
use crate::{
    AdmissionMode, Backend, Density, Header, Malformed, Module, Refused, assemble_with_mode,
    named_historical,
};
use std::io::Cursor;

#[test]
fn direct_backend_byte_two_and_historical_vs_new_admission_distinction() {
    assert_eq!(Backend::Cranelift as u8, 0);
    assert_eq!(Backend::Llvm as u8, 1);
    assert_eq!(Backend::Direct as u8, 2);
    assert_eq!(Backend::of(0), Some(Backend::Cranelift));
    assert_eq!(Backend::of(1), Some(Backend::Llvm));
    assert_eq!(Backend::of(2), Some(Backend::Direct));
    for unknown in [3u8, 4, 0x7f, 0xff] {
        assert_eq!(Backend::of(unknown), None, "unknown byte {unknown}");
        let mut raw = sample();
        raw[12] = unknown;
        assert_eq!(Header::read(&raw), Err(Malformed::Header));
        assert_eq!(Module::parse(&raw).err(), Some(Malformed::Header));
    }

    assert!(Backend::Cranelift.is_retired());
    assert!(!Backend::Llvm.is_retired());
    assert!(!Backend::Direct.is_retired());

    let mut direct = image();
    direct.header.backend = Backend::Direct;
    direct.header.density = Density::Edit;
    let direct_bytes = direct.clone().encode();
    assert_eq!(direct_bytes[12], 2);
    assert_eq!(direct_bytes[13], Density::Edit as u8);
    let parsed = Module::parse_for_new_admission(&direct_bytes).unwrap();
    assert_eq!(parsed.header.backend, Backend::Direct);
    assert_eq!(parsed.header.density, Density::Edit);
    assert_eq!(parsed.header.check_new_admission(), Ok(()));
    let (hdr, digest) = crate::named(&direct_bytes[..]).unwrap();
    assert_eq!(hdr.backend, Backend::Direct);
    assert_eq!(digest, crate::digest(&direct_bytes));
    let assembled =
        assemble_with_mode(&direct_bytes[..], digest, None, AdmissionMode::NewAdmission).unwrap();
    assert_eq!(assembled.module.bytes(), &direct_bytes[..]);

    for density in [Density::Packed, Density::Edit] {
        let mut hist = image();
        hist.header.backend = Backend::Cranelift;
        hist.header.density = density;
        let hist_bytes = hist.encode();
        assert_eq!(hist_bytes[12], 0);
        let parsed = Module::parse_historical(&hist_bytes).unwrap();
        assert_eq!(parsed.header.backend, Backend::Cranelift);
        assert_ne!(parsed.header.backend, Backend::Direct);
        assert_eq!(parsed.header.check_new_admission(), Err(Malformed::Header));
        assert_eq!(
            Header::read_for_new_admission(&hist_bytes),
            Err(Malformed::Header)
        );
        assert_eq!(
            Module::parse_for_new_admission(&hist_bytes).err(),
            Some(Malformed::Header)
        );
        let (named_hdr, hist_digest) = named_historical(&hist_bytes[..]).unwrap();
        assert_eq!(named_hdr.backend, Backend::Cranelift);
        assert_eq!(hist_digest, crate::digest(&hist_bytes));
        assert_eq!(
            assemble_with_mode(
                &hist_bytes[..],
                hist_digest,
                None,
                AdmissionMode::NewAdmission
            )
            .err(),
            Some(Refused::Malformed(Malformed::Header))
        );
        let ok = assemble_with_mode(
            &hist_bytes[..],
            hist_digest,
            None,
            AdmissionMode::Historical,
        )
        .unwrap();
        assert_eq!(ok.module.digest(), hist_digest);
    }
}

#[test]
fn backend_and_density_matrix_is_enforced() {
    let matrix = [
        (Backend::Cranelift, Density::Edit, true, false),
        (Backend::Cranelift, Density::Packed, true, false),
        (Backend::Llvm, Density::Packed, true, true),
        (Backend::Llvm, Density::Edit, false, false),
        (Backend::Direct, Density::Edit, true, true),
        (Backend::Direct, Density::Packed, false, false),
    ];

    for (backend, density, historical_ok, new_admission_ok) in matrix {
        assert_eq!(backend.admits_density(density), historical_ok);

        let mut img = image();
        img.header.backend = backend;
        img.header.density = density;
        let mut out = Cursor::new(Vec::new());
        let write_result = img.clone().write_and_digest(&mut out);
        assert_eq!(
            write_result.is_ok(),
            historical_ok,
            "write ({backend:?}, {density:?})"
        );

        let mut raw_img = image();
        raw_img.header.backend = Backend::Cranelift;
        raw_img.header.density = density;
        let mut raw = raw_img.encode();
        raw[12] = backend as u8;
        raw[13] = density as u8;

        assert_eq!(
            Header::read_historical(&raw).is_ok(),
            historical_ok,
            "Header::read_historical ({backend:?}, {density:?})"
        );
        assert_eq!(
            Module::parse_historical(&raw).is_ok(),
            historical_ok,
            "Module::parse_historical ({backend:?}, {density:?})"
        );
        assert_eq!(
            Header::read_for_new_admission(&raw).is_ok(),
            new_admission_ok,
            "Header::read_for_new_admission ({backend:?}, {density:?})"
        );
        assert_eq!(
            Module::parse_for_new_admission(&raw).is_ok(),
            new_admission_ok,
            "Module::parse_for_new_admission ({backend:?}, {density:?})"
        );

        if !historical_ok {
            assert_eq!(Header::read(&raw), Err(Malformed::Header));
            assert_eq!(Module::parse(&raw).err(), Some(Malformed::Header));
            assert_eq!(
                assemble_with_mode(
                    &raw[..],
                    crate::digest(&raw),
                    None,
                    AdmissionMode::Historical
                )
                .err(),
                Some(Refused::Malformed(Malformed::Header))
            );
        }
    }
}

#[test]
fn fresh_admission_rejects_mutated_direct_payload_under_stale_digest() {
    let mut direct = image();
    direct.header.backend = Backend::Direct;
    direct.header.density = Density::Edit;
    let bytes = direct.encode();
    let (_, claimed_digest) = crate::named(&bytes[..]).unwrap();

    let fresh = assemble_with_mode(
        &bytes[..],
        claimed_digest,
        None,
        AdmissionMode::NewAdmission,
    )
    .unwrap();
    assert_eq!(fresh.module.digest(), claimed_digest);
    assert_eq!(fresh.reused, 0);
    let warm = assemble_with_mode(
        &bytes[..],
        claimed_digest,
        Some(fresh.module),
        AdmissionMode::NewAdmission,
    )
    .unwrap();
    assert_eq!(warm.read, 0);
    assert!(warm.reused > 0);

    let text_off = Module::parse_for_new_admission(&bytes)
        .unwrap()
        .geometry()
        .file()
        .sections[0]
        .0;
    let mut mutated = bytes.clone();
    mutated[text_off] ^= 0xff;
    assert_eq!(
        assemble_with_mode(
            &mutated[..],
            claimed_digest,
            None,
            AdmissionMode::NewAdmission
        )
        .err(),
        Some(Refused::Digest)
    );
    assert_ne!(crate::digest(&mutated), claimed_digest);
}
