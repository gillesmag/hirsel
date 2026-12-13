use super::*;

#[test]
fn fleet_journal_start_wire() {
    let bytes = hex(concat!(
        "180000001100000000000000",
        "0900000068747470733a2f2f62",
        "040000006175746f",
        "05000000666c656574",
        "060000006e6f6465732f",
    ));
    let request = Request::decode(&bytes).expect("catalog journal startup must decode");
    assert_eq!(
        format!("{request:?}"),
        r#"StartJournal(17, "https://b", "auto", "fleet", "nodes/")"#
    );
    assert_eq!(request.encode(), bytes);
    let child = Child {
        group: Group {
            name: "web".into(),
            incarnation: 2,
        },
        role: Role::Serving(5),
    };
    let decision = Request::JournalDecision(9, child.clone(), Some("Full(Pins)".into()));
    assert_eq!(Request::decode(&decision.encode()).unwrap(), decision);
    for event in [
        Event::JournalConnected(4),
        Event::JournalOffered(9, child),
        Event::JournalEnded(
            17,
            End {
                status: Status::Code(75),
                report: None,
                readable: false,
                oom_kills: None,
                ordered_stop: false,
            },
        ),
    ] {
        assert_eq!(Event::decode(&event.encode()).unwrap(), event);
    }
}
