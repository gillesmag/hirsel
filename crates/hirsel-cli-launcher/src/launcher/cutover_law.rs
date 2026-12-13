use super::*;
use crate::launcher::session;

#[test]
fn cutover_reply_retained() {
    let cutover = |a: u64, digest: u8| {
        let mut id = a.to_le_bytes().to_vec();
        id.extend_from_slice(&a.to_le_bytes());
        HostCommand::Cutover(id, vec![digest], 2000, false, Vec::new(), None, [0; 32])
    };
    let mut frame = Vec::new();
    session::write_frame(&mut frame, &cutover(3, 0xbb)).unwrap();
    let mut reply = Vec::new();
    let ordinary = HostReply::Refused(String::from("unrelated command"));
    session::write_frame(&mut reply, &ordinary).unwrap();
    let stale = HostReply::Cutover(attempt(8).bytes().to_vec(), session::CutoverAnswer::Drift);
    session::write_frame(&mut reply, &stale).unwrap();
    let tagged = HostReply::Cutover(
        attempt(3).bytes().to_vec(),
        session::CutoverAnswer::Installed(4, true),
    );
    session::write_frame(&mut reply, &tagged).unwrap();
    let octal: String = reply.iter().map(|b| format!("\\{b:03o}")).collect();
    let n = frame.len();
    let answers = format!("head -c {n} <&4 > got-0\nprintf '{octal}' >&4\nexec cat <&4 >> got-0");
    let silent = format!("head -c {n} <&4 > got-1");
    let mut rig = rig(&[&answers, &silent]);
    let work = rig.work();
    rig.bind();
    let old = serving(1);
    assert_eq!(
        rig.ask(launch(0, Mode::Serving(1, serve(1, None)))),
        [Event::Launched(old.clone(), Phase::Started)]
    );
    let send = |c: &Child, a: u64, d: u8| Request::Command(c.clone(), cutover(a, d));
    let decided = Event::CutoverResult(old.clone(), attempt(3), HostReply::Installed(4, true));
    let mut seen = rig.ask(send(&old, 3, 0xbb));
    if seen.len() < 2 {
        let needed = 2 - seen.len();
        seen.extend(rig.until(|more| more.len() >= needed));
    }
    assert_eq!(
        seen,
        [Event::Placed(old.clone(), ordinary), decided.clone()]
    );

    let held = |rig: &mut Rig| match rig.ask(Request::Hello).as_slice() {
        [Event::Inventory(_, _, cutovers)] => cutovers.clone(),
        other => panic!("Hello answered {other:?}"),
    };
    assert_eq!(
        held(&mut rig),
        [(old.clone(), attempt(3))],
        "a new session still holds it"
    );
    assert_eq!(
        rig.ask(send(&old, 3, 0xbb)),
        [decided],
        "a re-send returns the kept reply"
    );
    assert!(matches!(
        rig.ask(send(&old, 3, 0xcc)).as_slice(),
        [Event::Placed(c, HostReply::Refused(_))] if *c == old
    ));
    rig.idle(Duration::from_millis(200));
    assert_eq!(
        fs::read(work.join("got-0")).unwrap(),
        frame,
        "OLD saw the cutover exactly once"
    );
    assert!(
        rig.ask(Request::CutoverAck(old.clone(), attempt(3)))
            .is_empty()
    );
    assert!(held(&mut rig).is_empty(), "the acknowledgement drops it");

    rig.ask(Request::Kill(old.clone()));
    rig.until(|seen| ended(seen, &old));
    rig.ask(Request::Acknowledge(old.clone()));
    let silent_old = serving(2);
    rig.ask(launch(1, Mode::Serving(2, serve(2, None))));
    rig.ask(send(&silent_old, 4, 0xbb));
    let seen = rig.until(|seen| ended(seen, &silent_old));
    let uncertain = Event::CutoverResult(silent_old.clone(), attempt(4), HostReply::Uncertain);
    assert!(seen.contains(&uncertain), "{seen:?}");
    assert_eq!(rig.ask(send(&silent_old, 4, 0xbb)), [uncertain]);
}

#[test]
fn missing_hub_endpoint_refuses_only_the_unforwarded_ticket() {
    let target = serving(1);
    let ticket = |sequence| HubTicket {
        session: [7; 16],
        sequence,
    };
    let command = |sequence| {
        HostCommand::HubCall(HubCall {
            ticket: ticket(sequence),
            caller: format!("c{}", "a".repeat(40)),
            group_inc: 1,
            generation: 1,
            source_class: "source".into(),
            source_fence: vec![],
            store: (2, 3),
            activation: 4,
            binding: 0,
            end_ns: u64::MAX,
            arg: vec![],
        })
    };
    let mut frame = Vec::new();
    session::write_frame(&mut frame, &command(1)).unwrap();
    let script = format!("head -c {} <&4 > received", frame.len());
    let mut rig = rig(&[&script]);
    rig.bind();
    rig.ask(launch(0, Mode::Serving(1, serve(1, None))));
    let mut events = rig.ask(Request::Command(target.clone(), command(1)));
    if !ended(&events, &target) {
        events.extend(rig.until(|events| ended(events, &target)));
    }
    assert_eq!(fs::read(rig.work().join("received")).unwrap(), frame);
    assert!(events.contains(&Event::Placed(
        target.clone(),
        HostReply::CallAnswer(ticket(1), vec![24])
    )));
    assert!(!events.contains(&Event::Placed(
        target.clone(),
        HostReply::CallAnswer(ticket(1), vec![5])
    )));
    assert_eq!(
        rig.ask(Request::Command(target.clone(), command(2))),
        [Event::Placed(
            target,
            HostReply::CallAnswer(ticket(2), vec![5])
        )]
    );
}

#[test]
fn owned_child_call_lifecycle_is_forwarded() {
    let target = serving(1);
    let ticket = |sequence| HubTicket {
        session: [9; 16],
        sequence,
    };
    let execution = |name: &str| CallExecution {
        group: (name.into(), 1),
        store: (2, 3),
        generation: 1,
        activation: 4,
        assembly: [5; 32],
    };
    let stamp = OwnerStamp {
        source: execution("hub"),
        class: CallScope {
            class_name: "repos".into(),
            tag: [1, 2, 3, 4, 5],
            fence: b"f".to_vec(),
            incarnation: 1,
        },
        birth: format!("c{}", "b".repeat(40)),
        slot: 0,
        catalog: [6; 16],
    };
    let call = |sequence| {
        HostCommand::ChildCall(ChildCall {
            ticket: ticket(sequence),
            stamp: stamp.clone(),
            target: execution("g"),
            template: None,
            row: 1,
            end_ns: u64::MAX,
            arg: b"ab".to_vec(),
        })
    };
    let pin = ticket(1);
    let commands = [
        HostCommand::PinOwned(pin, stamp.clone(), u64::MAX),
        call(2),
        HostCommand::CallCancel(ticket(2)),
        HostCommand::FinishOwned(pin, false),
    ];
    let mut frames = Vec::new();
    for command in &commands {
        session::write_frame(&mut frames, command).unwrap();
    }
    let replies = [
        HostReply::OwnedPin(pin, PinResult::Live(None)),
        HostReply::OwnedClosing(pin),
        HostReply::CallAnswer(ticket(2), vec![24]),
        HostReply::OwnedFinished(pin, false),
    ];
    let mut reply = Vec::new();
    for answer in &replies {
        session::write_frame(&mut reply, answer).unwrap();
    }
    let octal: String = reply.iter().map(|b| format!("\\{b:03o}")).collect();
    let script = format!(
        "head -c {} <&4 > received\nprintf '{octal}' >&4",
        frames.len()
    );
    let mut rig = rig(&[&script]);
    rig.bind();
    rig.ask(launch(0, Mode::Serving(1, serve(1, None))));
    let mut events = Vec::new();
    for command in commands {
        events.extend(rig.ask(Request::Command(target.clone(), command)));
    }
    if !ended(&events, &target) {
        events.extend(rig.until(|events| ended(events, &target)));
    }
    assert_eq!(fs::read(rig.work().join("received")).unwrap(), frames);
    let placed: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Placed(c, r) if *c == target => Some(r.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(placed, replies);
    assert_eq!(
        rig.ask(Request::Command(target.clone(), call(3))),
        [Event::Placed(
            target,
            HostReply::CallAnswer(ticket(3), vec![5])
        )]
    );
}

#[test]
fn unavailable_fork_holder_preserves_each_attempt() {
    let mut rig = rig(&[]);
    let target = serving(1);
    for (command, reply) in [
        (
            HostCommand::SettleForFork(1, 2, [7; 16], 11),
            HostReply::ForkSettled([7; 16], 11, Err(vec![5])),
        ),
        (
            HostCommand::CaptureForkDirectory(1, 2, [8; 16], 4096),
            HostReply::ForkRefused([8; 16], vec![5]),
        ),
    ] {
        assert_eq!(
            rig.ask(Request::Command(target.clone(), command)),
            [Event::Placed(target.clone(), reply)]
        );
    }
}
