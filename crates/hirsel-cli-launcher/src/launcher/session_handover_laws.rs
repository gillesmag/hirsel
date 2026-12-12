use super::*;

#[test]
fn handover_session_vectors() {
    let successor = || Child {
        group: group(),
        role: Role::Serving(8),
    };
    let exit = || End {
        status: Status::Code(0),
        report: None,
        readable: false,
        oom_kills: None,
        ordered_stop: false,
    };
    let mut serve = serve_fixture(5, Some(7));
    serve.room = ServingRoom::Required(ResolvedRoom::Process);
    let Request::Start(start) = launch(Mode::Serving(8, serve)) else {
        unreachable!()
    };
    for (value, bytes) in [
        (
            Request::StartClaim(start),
            "320000000100000067030000000000000020000000000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f0100000001000000610100000008000000000000000500000000000000fa000000000000000100000007000000000000000000000000000000000000000100000001000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
        ),
        (
            Request::WarmOverlap(serving(), successor(), 8),
            "3300000001000000670300000000000000010000000700000000000000010000006703000000000000000100000008000000000000000800000000000000",
        ),
        (
            Request::ExportToEscrow(serving(), 8, [12; 32]),
            "340000000100000067030000000000000001000000070000000000000008000000000000000c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c",
        ),
        (
            Request::ClaimEscrow(successor(), 8),
            "35000000010000006703000000000000000100000008000000000000000800000000000000",
        ),
    ] {
        let bytes = hex(bytes);
        assert_eq!(value.encode(), bytes);
        assert_eq!(Request::decode(&bytes).unwrap(), value);
    }
    for (value, bytes) in [
        (
            Event::HandoverEnded(serving(), exit(), 8, HandoverDecision::Activated(2)),
            "380000000100000067030000000000000001000000070000000000000000000000000000000000000000000000000008000000000000000000000002000000",
        ),
        (
            Event::HandoverEnded(serving(), exit(), 8, HandoverDecision::Held(2)),
            "380000000100000067030000000000000001000000070000000000000000000000000000000000000000000000000008000000000000000100000002000000",
        ),
        (
            Event::HandoverEnded(serving(), exit(), 8, HandoverDecision::ActivationLost),
            "3800000001000000670300000000000000010000000700000000000000000000000000000000000000000000000000080000000000000002000000",
        ),
        (
            Event::HandoverClaimed(successor(), 8, 2),
            "3900000001000000670300000000000000010000000800000000000000080000000000000002000000",
        ),
        (
            Event::HandoverRefused(serving(), 8, HandoverRefusal::VersionMismatch),
            "3a00000001000000670300000000000000010000000700000000000000080000000000000002000000",
        ),
        (
            Event::HandoverCleanupFailed(
                serving(),
                8,
                HandoverDecision::Activated(2),
                CleanupFailure::MissingExit,
            ),
            "3b000000010000006703000000000000000100000007000000000000000800000000000000000000000200000002000000",
        ),
        (
            Event::HandoverClaimRetained(successor(), 8, HandoverRefusal::Rejected("no".into())),
            "3c00000001000000670300000000000000010000000800000000000000080000000000000001000000020000006e6f",
        ),
        (
            Event::HandoverClaimLost(successor(), 8),
            "3d000000010000006703000000000000000100000008000000000000000800000000000000",
        ),
    ] {
        let bytes = hex(bytes);
        assert_eq!(value.encode(), bytes);
        assert_eq!(Event::decode(&bytes).unwrap(), value);
    }
}
