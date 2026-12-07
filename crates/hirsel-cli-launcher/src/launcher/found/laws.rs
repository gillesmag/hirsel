use super::{Controller, Readiness};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::sign::CertifiedKey;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;

#[test]
fn first_boot_publishes_and_preserves_a_matching_fleet_identity() {
    let state = tempfile::tempdir().unwrap();
    let poll = Readiness::new().unwrap();
    let _occupied = UnixListener::bind(state.path().join("fleet.sock")).unwrap();
    let start = || {
        let Err(error) = Controller::start(&poll, state.path(), "127.0.0.1:7443", true, None)
        else {
            panic!("a second controller started");
        };
        assert_eq!(
            error.to_string(),
            format!(
                "another controller owns {}",
                state.path().join("fleet.sock").display()
            )
        );
    };
    start();
    let identity = state.path().join("identity");
    let names = ["key.der", "cert.der", "assign.der", "assign.pub"];
    let snapshot = || {
        names.map(|name| {
            let file = identity.join(name);
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
            fs::read(file).unwrap()
        })
    };
    let first = snapshot();
    let [key, cert, assignment, assignment_public] = &first;
    let provider = rustls::crypto::ring::default_provider();
    let certified = CertifiedKey::from_der(
        vec![cert.clone().into()],
        PrivatePkcs8KeyDer::from(key.clone()).into(),
        &provider,
    )
    .unwrap();
    certified.keys_match().unwrap();
    let pair = Ed25519KeyPair::from_pkcs8(assignment).unwrap();
    assert_eq!(pair.public_key().as_ref(), assignment_public);

    start();
    assert_eq!(snapshot(), first);
}
