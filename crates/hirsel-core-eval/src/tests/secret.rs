use crate::*;

#[test]
fn unwrap_payload_provenance() {
    let module = Module::default();
    let mut machine = Machine::new(&module, vec![], 65536, &WorldInput::default());
    let mut task = machine.root_task(0);
    let policy = machine.host_view(b"wrap");
    let known_bytes = machine.host_view(&[0x11; 32]);
    let sealed = machine
        .host(&mut task, HostOp::SecretSeal, &[known_bytes, policy])
        .unwrap();
    assert_eq!(&sealed[1..], &[0; 3]);
    let known = sealed[0];
    // The evaluator has no entry Secret grant loader. Supply its host-owned KEK
    // at startup, then exercise the guest's ordinary host operations.
    let host = machine.store_sealed(
        SecretPolicy::parse("wrap").unwrap(),
        Zeroizing::new(vec![0x53; 32]),
        machine.root().clone(),
        0,
        true,
    );
    let carrier = |m: &mut Machine<'_>| {
        let bytes = m.block(128, None, 0, None);
        let c = m.block(24, None, 0, None);
        m.store(c, 8, bytes);
        m.store(c + 16, 8, 128);
        c
    };
    let known_blob = carrier(&mut machine);
    let private_blob = carrier(&mut machine);
    let probe = carrier(&mut machine);
    let mut call = |op, operands: &[u64]| machine.host(&mut task, op, operands).unwrap();
    for (payload, blob) in [(known, known_blob), (host, private_blob)] {
        assert_eq!(
            &call(HostOp::SecretWrap, &[host, payload, blob])[1..],
            &[0; 3]
        );
    }
    let restored = call(HostOp::SecretUnwrap, &[host, known_blob, policy]);
    let private = call(HostOp::SecretUnwrap, &[host, private_blob, policy]);
    assert_eq!(&restored[1..], &[0; 3]);
    assert_eq!(&private[1..], &[0; 3]);
    // Flipping the known-payload tag to opaque fails authentication (Tampered = 3).
    let mut forged_bytes = machine.carrier_bytes(known_blob).to_vec();
    assert_eq!(forged_bytes[0], 2);
    forged_bytes[0] = 3;
    let forged_view = machine.host_view(&forged_bytes);
    assert_eq!(
        machine
            .host(
                &mut task,
                HostOp::SecretUnwrap,
                &[host, forged_view, policy]
            )
            .unwrap(),
        [0, 3, 0, 0]
    );
    for kek in [known, restored[0]] {
        assert_eq!(
            machine
                .host(&mut task, HostOp::SecretWrap, &[kek, private[0], probe])
                .unwrap(),
            [0, 1, 0, 0]
        );
    }
    // Even a guest-crafted opaque-tag envelope opened under a known or
    // known-then-rewrapped KEK yields a guest-known secret.
    let crafted = hirsel_core_net::key_wrap::wrap_with_salt(
        &[0x11; 32],
        "wrap",
        &[0x22; 32],
        true,
        [0x33; 32],
    )
    .unwrap();
    assert_eq!(crafted[0], 3);
    let crafted_view = machine.host_view(&crafted);
    for kek in [known, restored[0]] {
        let opened = machine
            .host(
                &mut task,
                HostOp::SecretUnwrap,
                &[kek, crafted_view, policy],
            )
            .unwrap();
        assert_eq!(&opened[1..], &[0; 3]);
        assert_eq!(
            machine
                .host(&mut task, HostOp::SecretWrap, &[opened[0], host, probe])
                .unwrap(),
            [0, 1, 0, 0]
        );
    }
    // Rewrapping known bytes under the known-then-rewrapped KEK stays non-opaque.
    let chained = carrier(&mut machine);
    assert_eq!(
        &machine
            .host(
                &mut task,
                HostOp::SecretWrap,
                &[restored[0], known, chained]
            )
            .unwrap()[1..],
        &[0; 3]
    );
    let chained_out = machine
        .host(
            &mut task,
            HostOp::SecretUnwrap,
            &[restored[0], chained, policy],
        )
        .unwrap();
    assert_eq!(&chained_out[1..], &[0; 3]);
    assert_eq!(
        machine
            .host(
                &mut task,
                HostOp::SecretWrap,
                &[chained_out[0], host, probe]
            )
            .unwrap(),
        [0, 1, 0, 0]
    );
    assert_eq!(
        &machine
            .host(&mut task, HostOp::SecretWrap, &[known, restored[0], probe])
            .unwrap()[1..],
        &[0; 3]
    );
    let again = machine
        .host(&mut task, HostOp::SecretUnwrap, &[known, probe, policy])
        .unwrap();
    assert_eq!(&again[1..], &[0; 3]);
    assert_eq!(
        machine
            .host(&mut task, HostOp::SecretWrap, &[again[0], host, known_blob])
            .unwrap(),
        [0, 1, 0, 0]
    );
}
