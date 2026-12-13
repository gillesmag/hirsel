use super::*;

#[test]
fn numbered_exchange_literals_bind_direction_birth_and_reply() {
    let rows: std::collections::BTreeMap<_, _> =
        include_str!("../../../testdata/places-exchanges.tsv")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| line.split_once('\t').unwrap())
            .collect();
    assert_eq!(
        rows.keys().copied().collect::<Vec<_>>(),
        [
            "Answer",
            "Cancel",
            "ChildWake",
            "Hub",
            "Link",
            "LinkPublic",
            "LinkTier0",
            "LinkTier1",
            "Offer"
        ]
    );
    let birth = b"cbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let base = format!(
        "ws://h/place/{}/hirsel",
        std::str::from_utf8(birth).unwrap()
    );
    let tail = [&3u64.to_le_bytes()[..], &[0; 16], &[0]].concat();
    let token: [u8; 16] = std::array::from_fn(|i| i as u8);
    let tier0 = [&[0, 1, 7, 0, 0, 0, 0, 0, 0, 0][..], &token].concat();
    let id = NonZeroU64::new(0x0102030405060708).unwrap();
    for (name, bytes) in rows {
        let mut wire = crate::hex::decode(bytes).unwrap();
        let message = match name {
            "Hub" | "ChildWake" => Message::Issue {
                slot: 3,
                timeout_ms: 2500,
                target: if name == "Hub" {
                    Target::Hub
                } else {
                    Target::Child { wake: true, birth }
                },
                argument: &[0x34, 0x12],
            },
            "Cancel" => Message::Cancel,
            "Answer" => Message::Answer(&[0, 0x34, 0x12]),
            "Link" => Message::Link {
                policy: LinkPolicy::SamePack,
                timeout_ms: 2500,
                birth,
                base: base.as_bytes(),
                tail: &tail,
            },
            "LinkPublic" => Message::Answer(&[0, 0]),
            "LinkTier0" => Message::Answer(&tier0),
            "LinkTier1" => Message::Answer(&[0, 2, 7, 0, 0, 0, 0, 0, 0, 0]),
            "Offer" => Message::Offer {
                kind: LinkKind::Wire,
                carrier: Carrier::Tier0(token),
                registration: 7,
                source: LinkSource::Child(birth),
            },
            _ => panic!("unrecognized exchange fixture {name}"),
        };
        if let Message::Answer(reply) = &message {
            assert_eq!(valid_link_reply(reply), name.starts_with("Link"));
        }
        let expected = Exchange { id, message };
        assert_eq!(expected.encode().unwrap(), wire);
        assert_eq!(Exchange::decode(&wire[8..]), Some(expected));
        let op = wire[8];
        let mut old = wire[8..].to_vec();
        old.drain(1..9);
        if !name.starts_with("Link") || op != ANSWER {
            assert_eq!(Exchange::decode(&old), None);
        }
        match op {
            CHILD => {
                wire[30] = b'A';
                assert_eq!(Exchange::decode(&wire[8..]), None);
                wire[30] = b'c';
                wire[29] = 2;
            }
            ANSWER => wire[17] = 24,
            LINK => {
                wire[21] = b'A';
                assert_eq!(Exchange::decode(&wire[8..]), None);
                wire[21] = b'c';
                *wire.last_mut().unwrap() = 3;
                assert_eq!(Exchange::decode(&wire[8..]), None);
                *wire.last_mut().unwrap() = 1;
                wire.push(0);
            }
            OFFER => {
                wire[18] = 2;
                assert_eq!(Exchange::decode(&wire[8..]), None);
                wire[18] = 1;
                wire.push(0);
            }
            _ => wire.push(0),
        }
        assert_eq!(Exchange::decode(&wire[8..]), None);
        let mut zero = crate::hex::decode(bytes).unwrap();
        zero[9..17].fill(0);
        assert_eq!(Exchange::decode(&zero[8..]), None);
    }
}
