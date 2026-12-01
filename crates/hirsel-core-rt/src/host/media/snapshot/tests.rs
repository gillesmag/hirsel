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
