use super::{ClassCountKey, HostCommand, HostReply, HubCall, HubTicket, Wire, hex};

#[test]
fn hub_lifecycle_literal_frames() {
    let ticket = HubTicket {
        session: std::array::from_fn(|i| i as u8),
        sequence: 17,
    };
    let call = HostCommand::HubCall(HubCall {
        ticket,
        caller: "caaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        group_inc: 2,
        generation: 3,
        source_class: "src".into(),
        source_fence: b"x".to_vec(),
        store: (4, 5),
        activation: 6,
        binding: 7,
        end_ns: 8,
        arg: b"ab".to_vec(),
    });
    for (command, literal) in [
        (
            call,
            "16000000000102030405060708090a0b0c0d0e0f110000000000000029000000636161616161616161616161616161616161616161616161616161616161616161616161616161616102000000000000000300000000000000030000007372630100000078040000000000000005000000000000000600000000000000070000000800000000000000020000006162",
        ),
        (
            HostCommand::HubCancel(ticket),
            "17000000000102030405060708090a0b0c0d0e0f1100000000000000",
        ),
        (
            HostCommand::RegistryCounts(
                vec![],
                vec![ClassCountKey {
                    tag: vec![1, 2, 3, 4, 5],
                    fence: vec![6],
                }],
                Some(vec![7]),
            ),
            "1400000000000000010000000500000001020304050100000006010000000100000007000000",
        ),
        (
            HostCommand::RegistryCountsRelease(vec![1]),
            "150000000100000001",
        ),
    ] {
        let mut bytes = hex(literal);
        assert_eq!(command.encode(), bytes);
        assert_eq!(HostCommand::decode(&bytes).unwrap(), command);
        bytes.push(0);
        assert!(HostCommand::decode(&bytes).is_err());
    }
    for (reply, literal) in [
        (
            HostReply::HubAnswer(ticket, vec![24]),
            "1e000000000102030405060708090a0b0c0d0e0f11000000000000000100000018",
        ),
        (
            HostReply::RegistryCounts(vec![], Some((vec![7], true))),
            "1d0000000000000001000000010000000700000001",
        ),
    ] {
        let bytes = hex(literal);
        assert_eq!(reply.encode(), bytes);
        assert_eq!(HostReply::decode(&bytes).unwrap(), reply);
    }
}
