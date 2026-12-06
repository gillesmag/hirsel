use super::*;
use hirsel_core_net::{
    ImportUse,
    packet_epoch::{CIPHER_CHARGE, DOMAIN_CHARGE, SCHEDULE_CHARGE},
    packet_nonce::NonceFormat,
    packet_schedule::{self, ImportProfile, Space},
    secret_aead::AeadAlg,
    srtp_cipher::SrtpProfile,
    tls_kdf::Side,
};
use hirsel_rt_host::media::Resource;
use hirsel_rt_host::media::schedule::Schedule;
use hirsel_rt_host::media::{Charges, KEY_OBJECT, schedule::admit};
use hirsel_rt_kernel::Context;
use hirsel_rt_kernel::context;
use hirsel_tape_format::Value;
use std::sync::Arc;

// docs/recording.md fixes the Schedule layout and the packet space case order.
#[test]
fn schedule_snapshot_preserves_space_tags_and_retirement_bits() {
    let context = context::new(4096);
    let charges = Arc::new(Charges::default());
    let pay = |bytes| charges.track(admit(&context, bytes).unwrap(), KEY_OBJECT);
    let check = |state, profile, side, tail: &[u8]| {
        let schedule = Schedule::new(state, 1, true, pay(SCHEDULE_CHARGE), profile, side);
        // Empty prefix, one resource, Schedule of ordinal 1, born in stream/delivery 1.
        let prefix = [0, 1, 1, 9, 1, 1, 0, 0, 0, 1];
        let mut body = prefix.to_vec();
        schedule.write_snapshot(&mut body);

        // Profile, side, application present, and zero generations.
        let mut expected = prefix.to_vec();
        expected.extend(profile);
        expected.extend([side, 1]);
        expected.extend([0; 16]);
        expected.extend(tail);
        assert_eq!(body, expected);
        assert!(Value::decode(&body).is_ok());
    };

    let mut tls =
        packet_schedule::Schedule::tls13(NonceFormat::Quic, AeadAlg::Aes128Gcm, Side::Client, None);
    tls.application(&[0; 32]);
    tls.check_retire(Space::Handshake).unwrap();
    drop(tls.retire());
    tls.epoch(Space::Application)
        .unwrap()
        .sealer(0, 0, |bytes| {
            Ok((pay(bytes - DOMAIN_CHARGE), pay(DOMAIN_CHARGE)))
        })
        .unwrap();
    // Handshake bit, no export, one Application domain (zero).
    check(tls, [0, 0], 0, &[2, 0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0]);

    let mut srtp = ImportProfile::Srtp(SrtpProfile::Aes128CmHmacSha1_80)
        .import(ImportUse::SrtpSend, None)
        .unwrap();
    srtp.check_sealer_pair(Space::Rtcp, Space::Rtp, 7)
        .unwrap()
        .issue(
            [0, 0],
            std::array::from_fn(|_| (pay(CIPHER_CHARGE), pay(DOMAIN_CHARGE))),
        );
    // No retired spaces or export, two domains. RTP precedes RTCP on tape.
    check(
        srtp,
        [5, 0],
        2,
        &[
            0, 0, 2, 3, 7, 0, 0, 0, 0, 0, 0, 0, 4, 7, 0, 0, 0, 0, 0, 0, 0,
        ],
    );
}

// A sealer or opener that arrives as its snapshot has no expanded key. Run
// here rather than from tape, its entries answer Range (tag 2) before they
// change any state, never Tampered (4), which callers drop and continue past.
#[test]
fn restored_keyless_packet_entries_answer_range_and_spend_nothing() {
    use hirsel_rt_host::{
        host_file,
        media::{
            Origin, hirsel_core_media_drop,
            packet::{hirsel_core_packet_open, hirsel_core_packet_seal},
        },
    };
    use hirsel_rt_kernel::provider::{Buffer, IoError};
    use hirsel_tape_format::Cursor;
    const RANGE: IoError = IoError { tag: 2, code: 0 };
    const REUSED: IoError = IoError { tag: 1, code: 0 };

    let mut context = context::new(1 << 20);
    let mut files = host_file::Files::default();
    context.host_files = files.handle().into();
    hirsel_rt_kernel::causes::task_start(&mut context).unwrap();
    let context: *mut Context = &mut context;
    // TLS 1.3 QUIC, AES-128-GCM, Application space. The sealer's domain 0 and
    // floor 0 with no highest sequence; the opener carries no more state.
    let arrive = |tag, ordinal, body: &[u8]| {
        let origin = Origin::arrived((0, 1, 0), ordinal);
        restore(tag, origin, &mut Cursor::new(body)).unwrap()
    };
    let sealer = arrive(
        10,
        1,
        &[0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    );
    let opener = arrive(11, 2, &[0, 0, 2]);
    let empty = Buffer {
        data: std::ptr::null_mut(),
        len: 0,
        capacity: 0,
    };
    let mut bytes = [0u8; 64];
    // SAFETY: the context, both handles and every carrier outlive each call.
    unsafe {
        for _ in 0..2 {
            let mut buf = Buffer {
                data: bytes.as_mut_ptr(),
                len: 8,
                capacity: bytes.len(),
            };
            let sealed = hirsel_core_packet_seal(context, sealer, 0, &mut buf, 0, 0, &empty, 1);
            // A second seal of sequence 0 is Range again, not Reused: none was spent.
            assert_ne!(sealed.error, REUSED);
            assert_eq!((sealed.error, buf.len), (RANGE, 8));
        }
        let mut buf = Buffer {
            data: bytes.as_mut_ptr(),
            len: 24,
            capacity: bytes.len(),
        };
        let opened = hirsel_core_packet_open(context, opener, 0, 0, &mut buf, 0, 0, &empty, 2);
        assert_eq!((opened.error, buf.len), (RANGE, 24));
        hirsel_core_media_drop(context, opener);
        hirsel_core_media_drop(context, sealer);
    }
}
