//! Receive slots return to the pool holding no decrypted byte.
use super::*;
use hirsel_rt_kernel::Joined;

pub(super) fn tls13_receive_slot_scrub(run: &mut Run) {
    const PAYLOAD: [u8; 128] = [0x5a; 128];
    const TAIL: u8 = 0xa5;
    for read in [PAYLOAD.len(), 1] {
        let mut config = certificate_config(&[]);
        config.send_tls13_tickets = 0;
        let (send, wait) = mpsc::channel();
        let (port, peer) = serve(listener(), config, move |mut server| {
            server_handshake(&mut server).unwrap();
            assert_eq!(
                server.conn.protocol_version(),
                Some(rustls::ProtocolVersion::TLSv1_3)
            );
            wait.recv().unwrap();
            server.write_all(&PAYLOAD).unwrap();
            assert_eq!(server.read(&mut [0]).unwrap(), 0);
        });
        let key = run.connect(port);
        assert_eq!(
            run.upgrade(key, b"alpha.test", Some(CA), &[]).outcome.error,
            IoError::OK
        );
        let address = hirsel_rt_host::os_tls::seed_test_slot(TAIL);
        send.send(()).unwrap();
        let mut bytes = [0; PAYLOAD.len()];
        let (out, n) = read_tls_law(run, key, &mut bytes[..read]);
        assert_eq!(
            (out.error, n, &bytes[..n]),
            (IoError::OK, read, &PAYLOAD[..read])
        );
        let assert_scrubbed = |slot: Option<&[u8]>| {
            let (tail, rest) = slot
                .expect("receive slot must be in the pool")
                .split_last()
                .unwrap();
            assert_eq!(*tail, TAIL);
            assert!(rest.iter().all(|&byte| byte == 0));
        };
        if read == PAYLOAD.len() {
            hirsel_rt_host::os_tls::inspect_test_slot(address, assert_scrubbed);
            run.release_halves(key);
        } else {
            hirsel_rt_host::os_tls::inspect_test_slot(address, |slot| assert!(slot.is_none()));
            run.release_halves(key);
            hirsel_rt_host::os_tls::inspect_test_slot(address, assert_scrubbed);
        }
        peer.joined();
    }
}

/// rustls decrypts a TLS 1.2 record in the receive slot and the stream copies
/// it to a second slot for the caller. Both return to the pool holding no byte
/// of it, once read to the end and when a half-read stream is dropped.
pub(super) fn tls12_receive_slot_scrub(run: &mut Run) {
    const PAYLOAD: [u8; 128] = [0x5a; 128];
    const TAIL: u8 = 0xa5;
    for read in [PAYLOAD.len(), 1] {
        let config = certificate_for_versions(ALPHA, ALPHA_KEY, &[], &[&rustls::version::TLS12]);
        let (send, wait) = mpsc::channel();
        let (port, peer) = serve(listener(), config, move |mut server| {
            server_handshake(&mut server).unwrap();
            wait.recv().unwrap();
            server.write_all(&PAYLOAD).unwrap();
            assert_eq!(server.read(&mut [0]).unwrap(), 0);
        });
        let key = run.connect(port);
        assert_eq!(
            run.upgrade(key, b"alpha.test", Some(CA), &[]).outcome.error,
            IoError::OK
        );
        let address = hirsel_rt_host::os_tls::seed_test_slot(TAIL);
        send.send(()).unwrap();
        let mut bytes = [0; PAYLOAD.len()];
        let (out, n) = read_tls_law(run, key, &mut bytes[..read]);
        assert_eq!(
            (out.error, n, &bytes[..n]),
            (IoError::OK, read, &PAYLOAD[..read])
        );
        if read != PAYLOAD.len() {
            run.release_halves(key);
        }
        hirsel_rt_host::os_tls::inspect_test_slots(|slots| {
            assert_eq!(slots.len(), 2, "the receive and plaintext slots");
            for slot in slots {
                let (tail, rest) = slot.split_last().unwrap();
                let seeded = slot.as_ptr().addr() == address;
                assert_eq!(*tail, if seeded { TAIL } else { 0 });
                assert!(rest.iter().all(|&byte| byte == 0));
            }
        });
        if read == PAYLOAD.len() {
            run.release_halves(key);
        }
        peer.joined();
    }
}
