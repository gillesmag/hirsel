use hirsel_core_net::pq_exchange::*;
use hirsel_core_net::{
    packet_epoch::IssueError, packet_nonce::NonceFormat, packet_schedule::Schedule,
    secret_aead::AeadAlg, tls_kdf::Side,
};

const GROUPS: [(OwnedKex, usize, usize); 2] = [
    (OwnedKex::Hybrid, 1216, 1120),
    (OwnedKex::Level5, 1568, 1568),
];
const HELLO_HASH: [u8; 48] = [0x47; 48];

fn schedule(ikm: HandshakeIkm, side: Side) -> Schedule<()> {
    ikm.into_schedule(NonceFormat::Quic, AeadAlg::Aes256Gcm, side, &HELLO_HASH)
        .unwrap()
}

#[test]
fn refuses_bad_shapes_without_writing_shares() {
    for (group, offer_len, reply_len) in GROUPS {
        let mut offer = vec![0x5a; offer_len + 1];
        assert_eq!(
            offer_client(group, &mut offer[..offer_len - 1]).err(),
            Some(ExchangeError::Capacity {
                need: offer_len,
                available: offer_len - 1,
            })
        );
        assert!(offer.iter().all(|&b| b == 0x5a));
        let state = offer_client(group, &mut offer).unwrap();
        assert_eq!(offer[offer_len], 0x5a);

        let mut reply = vec![0x5a; reply_len + 1];
        let public = &offer[..offer_len];
        assert_eq!(
            answer_server(group, public, &mut reply[..reply_len - 1]).err(),
            Some(ExchangeError::Capacity {
                need: reply_len,
                available: reply_len - 1,
            })
        );
        for bad in [&offer[..offer_len - 1], &offer] {
            assert_eq!(
                answer_server(group, bad, &mut reply).err(),
                Some(ExchangeError::Invalid)
            );
        }
        // Encode 3329, the first noncanonical ML-KEM public coefficient.
        let mut noncanonical = public.to_vec();
        noncanonical[0] = 1;
        noncanonical[1] = (noncanonical[1] & 0xf0) | 0x0d;
        assert_eq!(
            answer_server(group, &noncanonical, &mut reply).err(),
            Some(ExchangeError::Invalid)
        );
        assert!(reply.iter().all(|&b| b == 0x5a));

        answer_server(group, public, &mut reply).unwrap();
        assert_eq!(reply[reply_len], 0x5a);
        assert_eq!(
            state.finish_client(&reply).err(),
            Some(ExchangeError::Invalid)
        );
    }
}

#[test]
fn hybrid_refuses_wrong_direction_and_low_order_x25519() {
    let group = OwnedKex::Hybrid;
    let mut offer = [0; 1216];
    let mut reply = [0x5a; 1120];
    let state = offer_client(group, &mut offer).unwrap();
    assert_eq!(
        answer_server(group, &[0; 1120], &mut reply).err(),
        Some(ExchangeError::Invalid)
    );
    assert_eq!(
        state.finish_client(&offer).err(),
        Some(ExchangeError::Invalid)
    );

    for low_order in [0, 1] {
        let state = offer_client(group, &mut offer).unwrap();
        let mut wrong = offer;
        wrong[1184..].fill(0);
        wrong[1184] = low_order;
        assert!(answer_server(group, &wrong, &mut reply).is_err());
        assert_eq!(reply, [0x5a; 1120]);

        let mut valid = [0; 1120];
        answer_server(group, &offer, &mut valid).unwrap();
        valid[1088..].fill(0);
        valid[1088] = low_order;
        assert!(state.finish_client(&valid).is_err());
    }
}

#[test]
fn fixed_width_ciphertext_tampering_fails_finished() {
    for (group, offer_len, reply_len) in GROUPS {
        let mut offer = vec![0; offer_len];
        let mut reply = vec![0; reply_len];
        for altered in [false, true] {
            let client = offer_client(group, &mut offer).unwrap();
            let server = answer_server(group, &offer, &mut reply).unwrap();
            if altered {
                reply[0] ^= 1;
            }
            let client = schedule(client.finish_client(&reply).unwrap(), Side::Client);
            let server = schedule(server, Side::Server);
            let mut verify = [0; 48];
            server.finished(Side::Server, &HELLO_HASH, &mut verify);
            assert_eq!(client.finished_size(&HELLO_HASH), Ok(48));
            assert_eq!(
                client.verify_finished(Side::Server, &HELLO_HASH, &verify, 48),
                !altered
            );
        }

        for (format, algorithm, side, hash) in [
            (
                NonceFormat::Quic,
                AeadAlg::Aes256Gcm,
                Side::Client,
                HELLO_HASH.as_slice(),
            ),
            (
                NonceFormat::Quic,
                AeadAlg::Aes128Gcm,
                Side::Server,
                &HELLO_HASH,
            ),
            (
                NonceFormat::Quic,
                AeadAlg::Aes256Gcm,
                Side::Server,
                &HELLO_HASH[..32],
            ),
            (
                NonceFormat::Dtls13,
                AeadAlg::Aes256Gcm,
                Side::Server,
                &HELLO_HASH,
            ),
        ] {
            let ikm = answer_server(group, &offer, &mut reply).unwrap();
            assert_eq!(
                ikm.into_schedule::<()>(format, algorithm, side, hash).err(),
                Some(IssueError::Invalid)
            );
        }
    }
}
