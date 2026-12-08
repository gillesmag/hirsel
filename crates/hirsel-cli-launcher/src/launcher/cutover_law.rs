use super::*;
use crate::launcher::session;

/// Cutover retention (RUNNER-SPEC §14.5): OLD's first answer to a cutover is kept by
/// (OLD, attempt) until `CutoverAck`, listed in the inventory, and returned to an identical
/// re-send without forwarding it again; a different command for the key is refused; an OLD
/// that ends unanswered leaves `Uncertain`, which a re-send after its end returns.
#[test]
fn cutover_reply_retained() {
    let cutover = |a: u64, digest: u8| {
        let mut id = a.to_le_bytes().to_vec();
        id.extend_from_slice(&a.to_le_bytes());
        HostCommand::Cutover(id, vec![digest], 2000, false, Vec::new(), None)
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
    // OLD 0 answers its first command and records every byte forwarded to it; OLD 1
    // reads its command and ends without answering.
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
        HostReply::HubAnswer(ticket(1), vec![24])
    )));
    assert!(!events.contains(&Event::Placed(
        target.clone(),
        HostReply::HubAnswer(ticket(1), vec![5])
    )));
    assert_eq!(
        rig.ask(Request::Command(target.clone(), command(2))),
        [Event::Placed(
            target,
            HostReply::HubAnswer(ticket(2), vec![5])
        )]
    );
}

#[test]
fn unavailable_fork_holder_preserves_each_attempt() {
    let mut rig = rig(&[]);
    let target = serving(1);
    for (command, attempt) in [
        (HostCommand::SettleForFork(1, 2, [7; 16]), [7; 16]),
        (
            HostCommand::CaptureForkDirectory(1, 2, [8; 16], 4096),
            [8; 16],
        ),
    ] {
        assert_eq!(
            rig.ask(Request::Command(target.clone(), command)),
            [Event::Placed(
                target.clone(),
                HostReply::ForkRefused(attempt, vec![5])
            )]
        );
    }
}
