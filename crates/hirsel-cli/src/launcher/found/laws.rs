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

#[test]
fn controller_command_passes_recover_days_for_directory_and_shared() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    fs::create_dir_all(state.join("identity")).unwrap();
    let helper = state.join("helper");
    fs::write(&helper, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();

    let (local_cmd, _) = super::command(
        &helper,
        state,
        "127.0.0.1:7443",
        None,
        None,
        &mut Default::default(),
    )
    .unwrap();
    let local_args: Vec<&str> = local_cmd
        .get_args()
        .map(|arg| arg.to_str().unwrap())
        .collect();
    // control_main's LocalControl layout: LISTEN, DNS steering, recovery recipient,
    // fleet.place.host_max, fleet.place.batch, fleet.control.head_clients,
    // fleet.control.background, fleet.control.cold_heads_per_s,
    // fleet.horizon.time_reserve_ms, fleet.place.host_retained_max, fleet.bucket.recover_days.
    assert_eq!(local_args.len(), 11, "LocalControl args: {local_args:?}");
    assert_eq!(local_args[0], "127.0.0.1:7443");
    assert_eq!(
        &local_args[3..],
        ["64", "64", "64", "1", "10", "10000", "64", "7"]
    );
}
