use super::*;

/// Send `request` on the host's end and run the launcher until the next event arrives.
fn exchange(launcher: &mut Launcher<Scripts>, host: &mut UnixStream, request: Request) -> Event {
    exchanges(launcher, host, request, 1).remove(0)
}

/// The first `count` events the launcher sends after `request`.
fn exchanges(
    launcher: &mut Launcher<Scripts>,
    host: &mut UnixStream,
    request: Request,
    count: usize,
) -> Vec<Event> {
    write_frame(host, &request).unwrap();
    host.set_nonblocking(true).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    let mut bytes = Vec::new();
    let mut events = Vec::new();
    loop {
        launcher.turn(Duration::from_millis(20)).unwrap();
        let mut chunk = [0; 4096];
        if let Ok(n) = std::io::Read::read(host, &mut chunk) {
            bytes.extend_from_slice(&chunk[..n]);
        }
        while events.len() < count && bytes.len() >= 4 {
            let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
            if bytes.len() < 4 + size {
                break;
            }
            events.push(Event::decode(&bytes[4..4 + size]).unwrap());
            bytes.drain(..4 + size);
        }
        if events.len() == count {
            return events;
        }
        assert!(
            Instant::now() < end,
            "{} of {count} events after {request:?}",
            events.len()
        );
    }
}

/// `launcher_restart_stateless`, launcher half (RUNNER-SPEC §14.5): a host restart is a new
/// session whose `Hello` inventory names the launcher's children, live or ended and not yet
/// acknowledged; a lost launcher is fenced by the launcher lock, and its successor answers
/// `Hello` with no child and binds the address again. After the inventory the launcher
/// replays the last `Owed` reply of each serving child it still runs (§12.5 "Owed work to
/// the host"), and none for a child that ended.
#[test]
fn launcher_restart_stateless() {
    // `SINGLE`, after a length-prefixed `Owed([1, 2])` on its private control stream.
    let owing = r#"printf "\012\000\000\000\030\000\000\000\002\000\000\000\001\002" >&4
exec sleep 30"#;
    let owed = || Event::Placed(serving(1), HostReply::Owed(vec![1, 2]));
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().to_owned();
    let state = work.join("state");
    fs::create_dir_all(&state).unwrap();
    let socket = work.join("control");
    let mut launcher = Launcher::new(&state, Leader, || Ok(images(&work, &[owing]))).unwrap();
    launcher
        .listen(UnixListener::bind(&socket).unwrap())
        .unwrap();
    let connect = |launcher: &mut Launcher<Scripts>| {
        let host = UnixStream::connect(&socket).unwrap();
        launcher.turn(Duration::from_millis(20)).unwrap();
        host
    };
    let mut host = connect(&mut launcher);
    assert_eq!(
        exchange(&mut launcher, &mut host, Request::Hello),
        Event::Inventory(vec![], vec![], vec![])
    );
    let first_session = launcher.session.inventoried().unwrap();
    let bind = Request::Bind(group(), "127.0.0.1:0".into());
    let bound = exchange(&mut launcher, &mut host, bind);
    let address = launcher.listener_addr(&group()).unwrap();
    assert_eq!(bound, Event::Bound(group(), address.to_string()));
    let start = launch(0, Mode::Serving(1, serve(1, None)));
    assert_eq!(
        exchanges(&mut launcher, &mut host, start, 2),
        [Event::Launched(serving(1), Phase::Started), owed()]
    );

    // The host dies: the child keeps running and the next host adopts it.
    drop(host);
    for _ in 0..5 {
        launcher.turn(Duration::from_millis(20)).unwrap();
    }
    let mut host = connect(&mut launcher);
    assert!(launcher.session.inventoried().is_none());
    let live = ChildState {
        child: serving(1),
        phase: Phase::Started,
        selection: Some(Selection::new(1, vec![0; 32])),
        store_accepted: false,
        answer: None,
    };
    assert_eq!(
        exchanges(&mut launcher, &mut host, Request::Hello, 2),
        [Event::Inventory(vec![live], vec![], vec![]), owed()]
    );
    assert_ne!(launcher.session.inventoried().unwrap(), first_session);

    // An end no host saw stays in the inventory until a host acknowledges it.
    write_frame(&mut host, &Request::Kill(serving(1))).unwrap();
    drop(host);
    let end = Instant::now() + Duration::from_secs(10);
    while launcher.is_child_live(&serving(1)) {
        assert!(Instant::now() < end);
        launcher.turn(Duration::from_millis(20)).unwrap();
    }
    let mut host = connect(&mut launcher);
    let Event::Inventory(children, _, _) = exchange(&mut launcher, &mut host, Request::Hello)
    else {
        panic!("Hello answered with no inventory");
    };
    assert!(matches!(
        &children[..],
        [ChildState {
            child,
            phase: Phase::Exited(End { status: Status::Signal(9), report: None, .. }),
            ..
        }] if *child == serving(1)
    ));
    write_frame(&mut host, &Request::Acknowledge(serving(1))).unwrap();
    assert_eq!(
        exchange(&mut launcher, &mut host, Request::Hello),
        Event::Inventory(vec![], vec![], vec![])
    );

    // A second launcher on the same state is fenced by the lock while the first lives.
    assert!(Launcher::new(&state, Leader, || Ok(images(&work, &[SINGLE]))).is_err());
    drop(host);
    drop(launcher);
    let mut successor = Launcher::new(&state, Leader, || Ok(images(&work, &[SINGLE]))).unwrap();
    successor.handle(Request::Hello);
    successor.handle(Request::Bind(group(), address.to_string()));
    assert_eq!(
        successor.take_events(),
        [
            Event::Inventory(vec![], vec![], vec![]),
            Event::Bound(group(), address.to_string())
        ]
    );
}
