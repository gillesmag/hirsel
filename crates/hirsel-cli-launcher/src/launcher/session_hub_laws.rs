use super::{
    CallExecution, CallScope, ChildCall, ClassCountKey, CountWant, HostCommand, HostReply, HubCall,
    HubLink, HubTicket, OwnerStamp, PinResult, RegistryCount, Wire, hex,
};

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
            HostCommand::HubLink(HubLink {
                ticket,
                source: None,
                end_ns: 8,
                packet: vec![12],
            }),
            "1d000000000102030405060708090a0b0c0d0e0f1100000000000000000000000800000000000000010000000c",
        ),
        (
            HostCommand::CallCancel(ticket),
            "17000000000102030405060708090a0b0c0d0e0f1100000000000000",
        ),
        (
            HostCommand::RegistryCounts(
                vec![],
                vec![ClassCountKey {
                    tag: vec![1, 2, 3, 4, 5],
                    fence: vec![6],
                }],
                Some(vec![
                    CountWant::Children(7),
                    CountWant::Vacant,
                    CountWant::PoolsAtMost(3),
                ]),
            ),
            "140000000000000001000000050000000102030405010000000601000000030000000000000007000000010000000200000003000000",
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
            HostReply::CallAnswer(ticket, vec![24]),
            "1e000000000102030405060708090a0b0c0d0e0f11000000000000000100000018",
        ),
        (
            HostReply::RegistryCounts(
                vec![],
                Some((
                    vec![RegistryCount {
                        live: 7,
                        owed: 2,
                        pools: 3,
                    }],
                    true,
                )),
            ),
            "1d00000000000000010000000100000007000000020000000300000001",
        ),
    ] {
        let bytes = hex(literal);
        assert_eq!(reply.encode(), bytes);
        assert_eq!(HostReply::decode(&bytes).unwrap(), reply);
    }
}

#[test]
fn child_call_lifecycle_literal_frames() {
    const TICKET: &str = "000102030405060708090a0b0c0d0e0f1100000000000000";
    let stamp_hex = concat!(
        "0100000068020000000000000003000000000000000400000000000000",
        "05000000000000000600000000000000",
        "0707070707070707070707070707070707070707070707070707070707070707",
        "0100000063010203040501000000660800000000000000",
        "010000006209000000aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    );
    let ticket = HubTicket {
        session: std::array::from_fn(|i| i as u8),
        sequence: 17,
    };
    let stamp = OwnerStamp {
        source: CallExecution {
            group: ("h".into(), 2),
            store: (3, 4),
            generation: 5,
            activation: 6,
            assembly: [7; 32],
        },
        class: CallScope {
            class_name: "c".into(),
            tag: [1, 2, 3, 4, 5],
            fence: b"f".to_vec(),
            incarnation: 8,
        },
        birth: "b".into(),
        slot: 9,
        catalog: [0xaa; 16],
    };
    let call = HostCommand::ChildCall(ChildCall {
        ticket,
        stamp: stamp.clone(),
        target: CallExecution {
            group: ("k".into(), 10),
            store: (11, 12),
            generation: 13,
            activation: 14,
            assembly: [15; 32],
        },
        template: None,
        row: 1,
        end_ns: 16,
        arg: b"ab".to_vec(),
    });
    let target_hex = concat!(
        "010000006b0a000000000000000b000000000000000c00000000000000",
        "0d000000000000000e00000000000000",
        "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f",
        "00000000010000001000000000000000020000006162",
    );
    for (command, literal) in [
        (
            HostCommand::PinOwned(ticket, stamp, 16),
            format!("1a000000{TICKET}{stamp_hex}1000000000000000"),
        ),
        (call, format!("1b000000{TICKET}{stamp_hex}{target_hex}")),
        (
            HostCommand::FinishOwned(ticket, true),
            format!("1c000000{TICKET}01"),
        ),
    ] {
        let mut bytes = hex(&literal);
        assert_eq!(command.encode(), bytes);
        assert_eq!(HostCommand::decode(&bytes).unwrap(), command);
        bytes.push(0);
        assert!(HostCommand::decode(&bytes).is_err());
    }
    for (reply, literal) in [
        (
            HostReply::OwnedPin(ticket, PinResult::Live(Some([0x22; 32]))),
            format!("23000000{TICKET}0100000001000000{}", "22".repeat(32)),
        ),
        (
            HostReply::OwnedPin(ticket, PinResult::No(4)),
            format!("23000000{TICKET}0000000004"),
        ),
        (HostReply::OwnedClosing(ticket), format!("24000000{TICKET}")),
        (
            HostReply::OwnedFinished(ticket, false),
            format!("25000000{TICKET}00"),
        ),
    ] {
        let bytes = hex(&literal);
        assert_eq!(reply.encode(), bytes);
        assert_eq!(HostReply::decode(&bytes).unwrap(), reply);
    }
}
