//! SCRAM's tls-server-end-point channel binding over each leaf signature
//! hash, from absent (Ed25519) to the widest, 64 bytes (SHA-512).
use super::*;
use hirsel_rt_kernel::Joined;

pub(super) fn scram_channel_binding(run: &mut Run) {
    const BINDING_CA: &[u8] = include_bytes!("../../../../testdata/tls/binding-ca.pem");
    const SHA384_LEAF: &[u8] = include_bytes!("../../../../testdata/tls/alpha-sha384.pem");
    const SHA384_KEY: &[u8] = include_bytes!("../../../../testdata/tls/alpha-sha384.key.pem");
    const ED25519_LEAF: &[u8] = include_bytes!("../../../../testdata/tls/alpha-ed25519.pem");
    const ED25519_KEY: &[u8] = include_bytes!("../../../../testdata/tls/alpha-ed25519.key.pem");
    // The widest binding: a SHA-512-signed leaf gives 64 bytes (RFC 5929).
    const SHA512_CA: &[u8] = include_bytes!("../../../../testdata/tls/binding-sha512-ca.pem");
    const SHA512_LEAF: &[u8] = include_bytes!("../../../../testdata/tls/alpha-sha512.pem");
    const SHA512_KEY: &[u8] = include_bytes!("../../../../testdata/tls/alpha-sha512.key.pem");
    let secret = run.seal_secret(b"pencil", b"tls_send(alpha.test)");
    let original = run.net;
    let new_ca = run.grant("Tls alpha.test 0-65535 Roots=sha256:4398b17f3dee153317fa713ea5d8e105037a1e4e212b6dce9732e60dda880c9b");
    let sha512_ca = run.grant("Tls alpha.test 0-65535 Roots=sha256:e63308adf10cbc47ed5de4582065b41a996a6114c26a06127ad89e508bf823f6");
    let connecting = run.grant("Connect 127.0.0.0/8 1-65535");
    let client = b"p=tls-server-end-point,,n=,r=abc";
    let server = b"r=abcd,s=c2FsdA==,i=4096";
    for (leaf, private, ca, cbind, len) in [
        (ALPHA, ALPHA_KEY, CA,
            b"cD10bHMtc2VydmVyLWVuZC1wb2ludCwsDNTzaSy63NwAkiwJE8efmIi+HGTUlwqVM47Ch/Mc1ps=".as_slice(),
            132),
        (SHA384_LEAF, SHA384_KEY, BINDING_CA,
            b"cD10bHMtc2VydmVyLWVuZC1wb2ludCwskQt2Yucxjnj1T8Vrz/+WSRZnZWWH5rd80WG14f8BGkyNOdBa8gHV6cokKzLpbOcU",
            152),
        // `openssl dgst -sha512` of the leaf's DER after the GS2 header.
        (SHA512_LEAF, SHA512_KEY, SHA512_CA,
            b"cD10bHMtc2VydmVyLWVuZC1wb2ludCwsMcHvr0eWMiDkszjQjv6gBZzsai2b2Ga3+1T4veWQ5FRRl3RtsSxFZigBpJXjSaxJWuRyd/JjN2GCepMw4D8PfA==".as_slice(),
            176),
        (ED25519_LEAF, ED25519_KEY, BINDING_CA, b"", 0),
    ] {
        let (port, peer) = serve(listener(), certificate_for(leaf, private, &[]), move |mut server| {
            server_handshake(&mut server).unwrap();
            let mut bytes = vec![0; len];
            server.read_exact(&mut bytes).unwrap();
            assert_eq!(server.read(&mut [0; 1]).unwrap(), 0);
            bytes
        });
        run.net = connecting;
        let key = run.connect(port);
        run.net = if ca == CA {
            original
        } else if ca == SHA512_CA {
            sha512_ca
        } else {
            new_ca
        };
        let secure = run.upgrade(key, b"alpha.test", Some(ca), &[]).outcome;
        assert_eq!(secure.error, IoError::OK);
        let key = secure.value;
        let unknown = b"p=tls-unique,,n=,r=abc";
        assert_eq!(run.scram_len(key, unknown, server).error.tag, 4);
        assert_eq!(run.scram_send(key, secret, unknown, server).error.tag, 4);
        let checked = run.scram_len(key, client, server);
        let sent = run.scram_send(key, secret, client, server);
        if len == 0 {
            assert_eq!((checked.error.tag, sent.error.tag), (4, 4));
        } else {
            assert_eq!((checked.error, checked.value), (IoError::OK, len as u64));
            assert_eq!(sent.error, IoError::OK);
            unsafe { host_file::hirsel_core_hostfile_drop(&raw mut *run.context, sent.value) };
        }
        run.release_halves(key);
        let received = peer.joined();
        if len != 0 {
            assert_eq!(&received[..2], b"c=");
            assert_eq!(&received[2..2 + cbind.len()], cbind);
            assert_eq!(&received[2 + cbind.len()..2 + cbind.len() + 10], b",r=abcd,p=");
        }
    }
    run.net = original;
}
