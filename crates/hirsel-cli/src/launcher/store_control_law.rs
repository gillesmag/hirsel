use super::*;

#[test]
fn store_control_fences_wakes_without_resolving_the_old_image() {
    let mut rig = rig(&["touch old-ran
exec sleep 30"]);
    let addr = rig.bind();
    let work = rig.work();
    let control = role(Role::StoreControl(1));
    let attempt = vec![3; 16];
    let mut read = Writer(Vec::new());
    read.u64(11);
    read.u64(12);
    read.bytes(&[4; 32]);
    read.u32(1);
    read.u64(1 << 16);
    read.bytes(&[]);
    read.bool(false);
    read.u32(0);
    let mut opened = Vec::new();
    write_frame(
        &mut opened,
        &HostReply::Opened(PlaceReady {
            archive: None,
            version: 5,
            store_hi: 11,
            store_lo: 12,
            release: vec![5; 32],
            ready_ns: 1,
            ingress_sockets: 0,
            read: read.0,
            describe: Vec::new(),
        }),
    )
    .unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    let mut abort = Vec::new();
    write_frame(&mut abort, &HostCommand::Abort(attempt.clone(), None)).unwrap();
    fs::write(work.join("abort"), &abort).unwrap();
    let mut aborted = Vec::new();
    write_frame(&mut aborted, &HostReply::Aborted).unwrap();
    fs::write(work.join("aborted"), aborted).unwrap();
    let worker = work.join("store-control");
    fs::write(
        &worker,
        format!(
            "#!/bin/sh
set -eu
test -d /dev/fd/8
test -d /dev/fd/9
cat opened
dd bs=1 count={} of=command 2>/dev/null
cmp command abort
cat aborted
",
            abort.len()
        ),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervisor.store_control = Some(worker);
    let controlling = |assembly| {
        Request::Start(Launch {
            group: group(),
            assembly: vec![assembly; 32],
            args: Vec::new(),
            mode: Mode::StoreControl(
                1,
                StoreControl {
                    activation: 5,
                    store: (11, 12),
                    binding: [4; 32],
                    allowance: 32 << 20,
                    n_place: 1 << 16,
                    witness: None,
                    claim: Vec::new(),
                },
            ),
            recording: None,
            assets: None,
            place: None,
            seat: None,
        })
    };
    // Only assembly 0 is available. The control start must work even when the
    // launcher cannot resolve OLD, and must never start it when it is available.
    for assembly in [0, 255] {
        assert_eq!(
            rig.ask(controlling(assembly)),
            [Event::Launched(control.clone(), Phase::Started)]
        );
        rig.until(|events| {
            events
                .iter()
                .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &control))
        });
        let waiting = TcpStream::connect(addr).unwrap();
        rig.ask(Request::SelectServing(control.clone(), 1));
        assert_eq!(
            rig.ask(launch(0, Mode::Serving(2, serve(5, None)))),
            [Event::Refused(serving(2), Refusal::Held)]
        );
        let history = rig.ask(Request::Hello);
        assert!(
            history
                .iter()
                .any(|e| matches!(e, Event::Inventory(_, cold, _) if cold.is_empty()))
        );
        assert!(!work.join("old-ran").exists());
        drop(waiting);
        rig.ask(Request::Command(
            control.clone(),
            HostCommand::Abort(attempt.clone(), None),
        ));
        let end = rig.until(|events| ended(events, &control));
        assert!(
            end.iter()
                .any(|e| matches!(e, Event::Placed(c, HostReply::Aborted) if c == &control))
        );
        assert!(end.iter().any(
            |e| matches!(e, Event::Ended(c, End {status: Status::Code(0), ..}) if c == &control)
        ));
        rig.ask(Request::Acknowledge(control.clone()));
    }
    assert_eq!(
        rig.ask(launch(0, Mode::Serving(2, serve(5, None)))),
        [Event::Launched(serving(2), Phase::Started)]
    );
    rig.ask(Request::Kill(serving(2)));
    rig.until(|events| ended(events, &serving(2)));
}
