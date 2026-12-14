//! Bug laws for the CheckedPlan-driven dev session. Plans are built directly so each law
//! names the exact checked facts it depends on; expected values come from APP-4/APP-6 and
//! S&R's Catalog argument rules, not from this module.
use super::ready::{self, ReadyGate};
use super::*;
use hirsel_core_driver::app::{
    Binding, CheckedPlan, Command, Connect, Diagnostic, EndpointValue, Fact, Kind, Own, Protocol,
    Release, Room, Selection, Ship, Span,
};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;

fn fact(kind: Kind, key: &str, slot: &str, value: &str, peer: &str) -> Fact {
    Fact {
        address: String::new(),
        room: Room::Process,
        fork: false,
        program: true,
        kind,
        key: key.into(),
        package: format!("pkg/{key}"),
        slot: slot.into(),
        value: value.into(),
        peer: peer.into(),
        selector: String::new(),
        protocol: Protocol::Stream,
        required: true,
        amount: 0,
        memory: 0,
        publications: 0,
    }
}

fn bound(f: &Fact, source: Binding, argv_index: Option<u64>) -> EndpointValue {
    EndpointValue {
        consumer: f.key.clone(),
        argv_index,
        slot: f.slot.clone(),
        provider: f.peer.clone(),
        export: f.value.clone(),
        address: f.address.clone(),
        protocol: f.protocol,
        delivery: f.kind,
        required: f.required,
        source,
    }
}

/// `rows` in declaration order; Argument/ProgramInput rows are bound with `source`.
fn checked(rows: Vec<Fact>, source: Binding, selection: Selection) -> CheckedPlan {
    let span = Span {
        source: "app.hirsel".into(),
        line: 1,
        column: 1,
        start: 0,
        end: 0,
    };
    let mut connect = Connect::default();
    let mut own = Own::default();
    let mut selected = Vec::new();
    let mut positions = BTreeMap::<String, u64>::new();
    for f in &rows {
        match f.kind {
            // The checker numbers each consumer's arguments from 1 in declaration order.
            Kind::Argument => {
                let n = positions.entry(f.key.clone()).or_default();
                *n += 1;
                connect.bindings.push(bound(f, source, Some(*n)))
            }
            Kind::ProgramInput => connect.bindings.push(bound(f, source, None)),
            Kind::Export | Kind::ProgramExport => connect.exports.push(f.clone()),
            Kind::Readiness => own.readiness.push(f.clone()),
            Kind::Tool | Kind::RouteTool => own.tools.push(f.clone()),
            Kind::Entry => {
                own.foreground = Some(f.key.clone());
                selected.push(f.key.clone())
            }
            Kind::LocalProgram | Kind::Local => {
                own.providers.push(f.key.clone());
                selected.push(f.key.clone())
            }
            _ => {}
        }
    }
    // The checker's own canonical order, which is not declaration order.
    connect.bindings.sort();
    own.providers.sort();
    selected.sort();
    CheckedPlan {
        selection,
        key: "demo".into(),
        source: "app.hirsel".into(),
        selected,
        workspace: PathBuf::from("/work"),
        ship: Ship::default(),
        connect,
        own,
        release: Release::default(),
        explicit: false,
        capture_digest: String::new(),
        desired_state_digest: String::new(),
        operator_decision_digest: None,
        provenance: rows.into_iter().map(|f| (f, span.clone())).collect(),
        requested_grants: BTreeMap::new(),
        class_ceilings: BTreeMap::new(),
        effective_grants: BTreeMap::new(),
        root_limits: BTreeMap::new(),
        unresolved: Vec::new(),
        sources: hirsel_core_driver::app::StoredSources::new(
            hirsel_pkg_registry::package_sources::PackageSources::new(None).unwrap(),
        ),
    }
}

fn dev() -> Selection {
    Selection {
        command: Command::Dev,
        ..Selection::default()
    }
}

fn place(kind: Kind, key: &str) -> Fact {
    let mut f = fact(kind, key, "", "", "");
    f.program = false;
    f
}

/// `client` (foreground program) takes `z` then `a` from `daemon` (local program) and a
/// Place `svc` takes the same two in the same order.
fn two_args() -> Vec<Fact> {
    let mut http = fact(Kind::ProgramExport, "daemon", "web", "", "");
    http.protocol = Protocol::Http;
    let mut rows = vec![
        fact(Kind::Entry, "client", "", "main", ""),
        fact(Kind::LocalProgram, "daemon", "", "serve", ""),
        place(Kind::Local, "svc"),
        fact(Kind::ProgramExport, "daemon", "rpc", "", ""),
        http,
    ];
    // An argument carries its endpoint's protocol, as `app.program_argument` builds it.
    for key in ["client", "svc"] {
        let mut z = fact(Kind::Argument, key, "z", "web", "daemon");
        z.protocol = Protocol::Http;
        rows.push(z);
        rows.push(fact(Kind::Argument, key, "a", "rpc", "daemon"));
    }
    rows
}

#[derive(Default)]
struct Calls(Vec<String>);

struct Fake<'a> {
    calls: &'a std::cell::RefCell<Calls>,
    places: Vec<u64>,
    launches: Vec<(String, Vec<ServiceArg>)>,
}

impl Catalog for Fake<'_> {
    type Child = u64;
    type Mode = ();
    fn register(&mut self, key: &str, listen: &str) -> io::Result<DevReply<u64>> {
        self.calls
            .borrow_mut()
            .0
            .push(format!("register {key} {listen}"));
        Ok(DevReply {
            child: None,
            error: String::new(),
            place: Some(self.places.remove(0)),
        })
    }
    fn launch(
        &mut self,
        key: &str,
        _: &[u8; 32],
        args: &[ServiceArg],
        _: &(),
    ) -> io::Result<DevReply<u64>> {
        self.calls.borrow_mut().0.push(format!("launch {key}"));
        self.launches.push((key.into(), args.to_vec()));
        Ok(DevReply {
            child: Some(1),
            error: String::new(),
            place: None,
        })
    }
}

struct Host<'a> {
    calls: &'a std::cell::RefCell<Calls>,
    port: u16,
    spawned: Vec<ProgramLaunch>,
}

impl Local for Host<'_> {
    fn reserve(&mut self, key: &str, export: &str, _: Protocol, _: &str) -> io::Result<String> {
        self.calls
            .borrow_mut()
            .0
            .push(format!("reserve {key}.{export}"));
        self.port += 1;
        Ok(format!("127.0.0.1:{}", self.port))
    }
    fn spawn(&mut self, launch: &ProgramLaunch) -> io::Result<()> {
        self.calls
            .borrow_mut()
            .0
            .push(format!("spawn {}", launch.key));
        self.spawned.push(launch.clone());
        Ok(())
    }
    fn wait(&mut self, key: &str, _: Predicate) -> io::Result<()> {
        self.calls.borrow_mut().0.push(format!("wait {key}"));
        Ok(())
    }
}

struct Fresh;
impl Review for Fresh {
    type Capture = ();
    fn revalidate(&self, _: &CheckedPlan) -> Result<(), Diagnostic> {
        Ok(())
    }
}

struct Stale;
impl Review for Stale {
    type Capture = ();
    fn revalidate(&self, _: &CheckedPlan) -> Result<(), Diagnostic> {
        Err(Diagnostic {
            category: "APP-STALE".into(),
            message: "reviewed inputs changed".into(),
            key: String::new(),
            slot: String::new(),
            sites: Vec::new(),
        })
    }
}

type Started<'a> = Result<(DevSession<Fake<'a>>, Option<ProgramLaunch>, Host<'a>), Error>;

fn run<'a>(
    review: &impl Review<Capture = ()>,
    plan: &CheckedPlan,
    calls: &'a std::cell::RefCell<Calls>,
    receipts: &[&str],
) -> Started<'a> {
    let mut host = Host {
        calls,
        port: 40000,
        spawned: Vec::new(),
    };
    let catalog = Fake {
        calls,
        places: vec![7, 3],
        launches: Vec::new(),
    };
    let options = Options {
        mode: (),
        receipts: receipts.iter().map(|s| s.to_string()).collect(),
    };
    let gate = ReadyGate::new("00".repeat(16), "127.0.0.1:1".into());
    let (s, fg) = DevSession::start(
        review,
        plan,
        &mut |_, _| Ok([0; 32]),
        &mut host,
        catalog,
        gate,
        options,
    )?;
    Ok((s, fg, host))
}

fn refused(r: Started<'_>) -> Diagnostic {
    match r {
        Err(Error::Refused(d)) => d,
        Err(Error::Io(e)) => panic!("io {e}"),
        Ok(_) => panic!("started"),
    }
}

#[test]
fn service_arguments_keep_declaration_order_after_argument_zero() {
    let calls = Default::default();
    let (s, fg, _) = run(
        &Fresh,
        &checked(two_args(), Binding::Session, dev()),
        &calls,
        &[],
    )
    .unwrap();
    // Reservations happen in declaration order: daemon.rpc = :40001, daemon.web = :40002.
    let fg = fg.unwrap();
    assert_eq!(fg.argv, ["http://127.0.0.1:40002", "127.0.0.1:40001"]);
    let (key, args) = &s.catalog.launches[0];
    assert_eq!(key, "svc");
    let slots: Vec<_> = args
        .iter()
        .map(|a| match a {
            ServiceArg::ArgEndpoint(e) => e.slot.as_str(),
            ServiceArg::ArgText(_) => panic!("injected text"),
        })
        .collect();
    assert_eq!(slots, ["z", "a"]);
}

#[test]
fn the_place_comes_from_the_catalog_reply() {
    let calls = Default::default();
    let mut rows = two_args();
    rows.push(place(Kind::Local, "aux"));
    let (s, _, _) = run(&Fresh, &checked(rows, Binding::Session, dev()), &calls, &[]).unwrap();
    // The fake answers 7 then 3 in registration order; neither is a position.
    assert_eq!(s.places["aux"], 7);
    assert_eq!(s.places["svc"], 3);
    assert_eq!(s.children["svc"], 1);
}

/// The invocation's reserved names, sorted, with their values.
fn reserved(l: &ProgramLaunch) -> Vec<(String, Option<String>)> {
    l.reserved
        .entries()
        .map(|(n, v)| (n.into(), v.map(|v| String::from_utf8(v.to_vec()).unwrap())))
        .collect()
}

#[test]
fn only_reserved_names_change_and_settings_pass_through_on_start_and_reload() {
    let mut input = fact(Kind::ProgramInput, "client", "NOTES_SYNC", "rpc", "daemon");
    input.required = false;
    let rows = vec![
        fact(Kind::Entry, "client", "", "main", ""),
        fact(Kind::LocalProgram, "daemon", "", "serve", ""),
        fact(Kind::ProgramExport, "daemon", "rpc", "", ""),
        input,
    ];
    let calls = Default::default();
    let plan = checked(rows.clone(), Binding::Session, dev());
    let (mut s, fg, host) = run(&Fresh, &plan, &calls, &[]).unwrap();
    // Every other inherited name and setting is left to inheritance, untouched.
    let set = vec![(
        "NOTES_SYNC".to_string(),
        Some("127.0.0.1:40001".to_string()),
    )];
    assert_eq!(reserved(&fg.unwrap()), set);
    assert!(reserved(&host.spawned[0]).is_empty());
    let reload = s.reload(&Fresh, &plan, &mut |_, _| Ok([0; 32])).unwrap();
    assert!(reload.restart_needed.is_empty());

    // Deliberately disconnected: the optional input is cleared, never left to the shell.
    let off = Selection {
        disconnected: true,
        ..dev()
    };
    let calls = Default::default();
    let (_, fg, _) = run(&Fresh, &checked(rows, Binding::Absent, off), &calls, &[]).unwrap();
    assert_eq!(reserved(&fg.unwrap()), [("NOTES_SYNC".to_string(), None)]);
}

#[test]
fn disconnected_dev_is_not_deploy_offline() {
    let calls = Default::default();
    let offline = Selection {
        offline: true,
        ..dev()
    };
    let d = refused(run(
        &Fresh,
        &checked(two_args(), Binding::Session, offline),
        &calls,
        &[],
    ));
    assert!(d.message.contains("offline"), "{d}");
    let disconnected = Selection {
        disconnected: true,
        ..dev()
    };
    let d = refused(run(
        &Fresh,
        &checked(two_args(), Binding::Session, disconnected),
        &calls,
        &[],
    ));
    assert!(d.message.contains("disconnected"), "{d}");
    let deploy = Selection {
        command: Command::Deploy,
        ..Selection::default()
    };
    refused(run(
        &Fresh,
        &checked(two_args(), Binding::Session, deploy),
        &calls,
        &[],
    ));
    assert!(calls.borrow().0.is_empty(), "{:?}", calls.borrow().0);
}

#[test]
fn completed_job_readiness_needs_a_receipt_and_never_starts_the_job() {
    let mut rows = two_args();
    rows.push(fact(
        Kind::Readiness,
        "svc",
        "migrate",
        "completed_job",
        "migrate",
    ));
    let plan = checked(rows, Binding::Session, dev());
    let calls = Default::default();
    let d = refused(run(&Fresh, &plan, &calls, &[]));
    assert!(d.message.contains("receipt"), "{d}");
    assert!(calls.borrow().0.is_empty(), "{:?}", calls.borrow().0);
    let calls = Default::default();
    run(&Fresh, &plan, &calls, &["migrate"]).unwrap();
    assert!(!calls.borrow().0.iter().any(|c| c.contains("migrate")));
}

#[test]
fn stale_reviewed_inputs_refuse_before_any_effect() {
    let calls = Default::default();
    let d = refused(run(
        &Stale,
        &checked(two_args(), Binding::Session, dev()),
        &calls,
        &[],
    ));
    assert_eq!(d.category, "APP-STALE");
    assert!(calls.borrow().0.is_empty(), "{:?}", calls.borrow().0);

    // A stale reload leaves the live session as it was.
    let calls = Default::default();
    let plan = checked(two_args(), Binding::Session, dev());
    let (mut s, _, _) = run(&Fresh, &plan, &calls, &[]).unwrap();
    let before = calls.borrow().0.len();
    assert!(s.reload(&Stale, &plan, &mut |_, _| Ok([0; 32])).is_err());
    assert_eq!(calls.borrow().0.len(), before);
}

#[test]
fn route_tools_announce_readiness_on_the_app6_channel() {
    let mut rows = two_args();
    rows.push(fact(
        Kind::RouteTool,
        "svc",
        "app.example",
        "/ui",
        "frontend",
    ));
    let mut private = fact(Kind::Publish, "svc", "app.example", "/ui/secret", "");
    private.protocol = Protocol::Http;
    rows.push(private);
    let plan = checked(rows, Binding::Session, dev());
    let calls = Default::default();
    let (mut s, _, host) = run(&Fresh, &plan, &calls, &[]).unwrap();
    // The tool starts first with exactly the channel's four names.
    assert_eq!(calls.borrow().0[2], "spawn frontend");
    let env: BTreeMap<_, _> = reserved(&host.spawned[0]).into_iter().collect();
    assert_eq!(env.len(), 4);
    let input = env[ready::ENV_INPUT].clone().unwrap();
    assert_eq!(input, "route:app.example/ui");
    // The Front serves that same input for the site path, and the private path below it never.
    let front = proxy::Front::from_checked(&plan);
    let routed = |host: &str, target: &str| front.route(host, target).map(|r| r.input.clone());
    assert_eq!(routed("APP.example", "/ui/a"), Ok(input.clone()));
    assert_eq!(routed("app.example", "/uiextra"), Err(404));
    assert_eq!(routed("app.example", "/ui/secret/a"), Err(404));
    let session = env[ready::ENV_SESSION].clone().unwrap();
    let frame = |generation: u64, session: &str, endpoint: &str| {
        format!(
            "{{\"channel\":\"hirsel.dev.ready.v1\",\"session\":\"{session}\",\"generation\":{generation},\"input\":\"{input}\",\"endpoint\":\"{endpoint}\"}}\n"
        )
    };
    let accept = |gate: &mut ReadyGate, line: String| {
        ready::parse(line.as_bytes()).and_then(|a| gate.accept(&a))
    };
    let gate = &mut s.gate;
    assert!(accept(gate, frame(1, &"11".repeat(16), "http://127.0.0.1:5000")).is_err());
    assert!(accept(gate, frame(1, &session, "http://10.0.0.1:5000")).is_err());
    accept(gate, frame(1, &session, "http://127.0.0.1:5000")).unwrap();
    accept(gate, frame(1, &session, "http://127.0.0.1:5000")).unwrap();
    assert!(accept(gate, frame(1, &session, "http://127.0.0.1:5001")).is_err());
    // A restart takes the dead generation out of service and fences its announcements.
    gate.start(&input);
    assert_eq!(gate.upstream(&input), None);
    assert!(accept(gate, frame(1, &session, "http://127.0.0.1:5000")).is_err());

    // Over the wire: the tool's line and the session's answer.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut tool = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    tool.write_all(frame(2, &session, "http://127.0.0.1:5002").as_bytes())
        .unwrap();
    let (conn, _) = listener.accept().unwrap();
    ready::answer(conn, gate).unwrap().unwrap();
    let mut reply = String::new();
    BufReader::new(tool).read_line(&mut reply).unwrap();
    assert_eq!(reply, "ok\n");
    assert_eq!(gate.upstream(&input), Some("http://127.0.0.1:5002"));
}

#[test]
fn attached_providers_are_never_registered() {
    let mut plan = checked(two_args(), Binding::Session, dev());
    plan.selected.retain(|k| k != "svc");
    let calls = Default::default();
    run(&Fresh, &plan, &calls, &[]).unwrap();
    assert!(!calls.borrow().0.iter().any(|c| c.contains("svc")));
}

// Session custody: real processes, the real ready channel and the Place Catalog adapter.

/// Each key runs `sh -c SCRIPT sh ARGS...`, so the session's arguments are `$1..`.
struct Sh(BTreeMap<String, String>);

impl Build for Sh {
    fn program(&mut self, key: &str) -> io::Result<Built> {
        let script = self
            .0
            .get(key)
            .ok_or_else(|| io::Error::other(key.to_owned()))?;
        Ok(Built {
            argv: ["/bin/sh", "-c", script, "sh"].map(Into::into).into(),
            env: Vec::new(),
            image: PathBuf::from("/bin/sh"),
        })
    }
}

/// Records what each Place was served with: its listener's address and its arguments.
#[derive(Default)]
struct Served(BTreeMap<String, (String, Vec<String>)>);

impl Places for Served {
    type Served = ();
    fn serve(
        &mut self,
        key: &str,
        listener: std::net::TcpListener,
        args: Vec<String>,
        _: &[u8; 32],
    ) -> io::Result<()> {
        let at = listener.local_addr()?.to_string();
        self.0.insert(key.into(), (at, args));
        Ok(())
    }
    fn stop_all(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only probes for the process.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

fn eventually<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

type Custody = (
    DevSession<PlaceCatalog<Served>>,
    Option<ProgramLaunch>,
    Processes<Sh>,
    Reservations,
    ReadyChannel,
);

fn custody(rows: Vec<Fact>, scripts: &[(&str, String)]) -> Custody {
    let shared = Reservations::default();
    let build = Sh(scripts
        .iter()
        .map(|(k, s)| (k.to_string(), s.clone()))
        .collect());
    let mut processes = Processes::new(build, shared.clone());
    let channel = ReadyChannel::bind().unwrap();
    let (s, fg) = start(
        &Fresh,
        &checked(rows, Binding::Session, dev()),
        &mut |_, _| Ok([0; 32]),
        &mut processes,
        PlaceCatalog::new(Served::default(), shared.clone()),
        Options {
            mode: (),
            receipts: Default::default(),
        },
        channel.address().unwrap(),
    )
    .unwrap();
    (s, fg, processes, shared, channel)
}

#[test]
fn programs_and_places_start_on_the_reserved_listeners_and_stop_with_their_groups() {
    let dir = tempfile::tempdir().unwrap();
    let grandchild = dir.path().join("grandchild");
    let mut rows = two_args();
    rows.push(fact(Kind::Export, "svc", "http", "", ""));
    let daemon = format!("sleep 30 & echo $! > {}; wait", grandchild.display());
    let (s, fg, mut processes, shared, _channel) = custody(rows, &[("daemon", daemon)]);
    let address = |key: &str, export: &str| {
        shared.lock().unwrap().addresses[&(key.to_owned(), export.to_owned())].clone()
    };
    let (rpc, web, http) = (
        address("daemon", "rpc"),
        address("daemon", "web"),
        address("svc", "http"),
    );
    // The Place serves on the listener peers learned before anything started, with its
    // endpoint arguments in declaration order (`z` is HTTP, `a` a stream).
    let (at, args) = &s.catalog.places.0["svc"];
    assert_eq!(at, &http);
    assert_eq!(args, &[format!("http://{web}"), rpc.clone()]);
    assert_eq!(fg.unwrap().argv, [format!("http://{web}"), rpc.clone()]);
    // The program owns its exports once it starts: the session holds none of them.
    std::net::TcpListener::bind(&rpc).unwrap();
    std::net::TcpListener::bind(&web).unwrap();

    processes.wait("daemon", Predicate::Started).unwrap();
    processes.wait("svc", Predicate::Healthy).unwrap();
    let e = processes.wait("daemon", Predicate::Healthy).unwrap_err();
    assert!(e.to_string().contains("no health"), "{e}");

    let pid = processes.pid("daemon").unwrap();
    let orphan: u32 = eventually("grandchild pid", || {
        std::fs::read_to_string(&grandchild)
            .ok()?
            .trim()
            .parse()
            .ok()
    });
    assert!(alive(pid) && alive(orphan));
    processes.stop_all();
    assert!(!alive(pid));
    // The whole group goes, not only the process the session started.
    eventually("grandchild stopped", || (!alive(orphan)).then_some(()));
}

#[test]
fn a_tool_announces_on_the_channel_and_a_dead_generation_is_fenced_and_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().display();
    let mut rows = two_args();
    rows.push(fact(Kind::Tool, "svc", "a", "", "fixture"));
    let tool = format!(
        "env > {d}/env.$HIRSEL_DEV_GENERATION; \
         while [ ! -e {d}/die.$HIRSEL_DEV_GENERATION ]; do sleep 0.02; done; exit 3"
    );
    let (mut s, _, mut processes, _, channel) = custody(
        rows.clone(),
        &[("fixture", tool), ("daemon", "sleep 30".into())],
    );
    let plan = checked(rows, Binding::Session, dev());
    let mut restarts = Restarts::default();
    let env = |generation: u64| -> BTreeMap<String, String> {
        let path = dir.path().join(format!("env.{generation}"));
        eventually("tool env", || {
            let text = std::fs::read_to_string(&path).ok()?;
            text.contains(ready::ENV_INPUT).then_some(text)
        })
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.into(), v.into()))
        .collect()
    };
    let first = env(1);
    let input = "input:svc/a";
    assert_eq!(first[ready::ENV_INPUT], input);
    assert_eq!(first[ready::ENV_GENERATION], "1");
    // The tool writes the frame APP-6 states and reads the session's one-line answer.
    let announce = |env: &BTreeMap<String, String>, generation: u64, endpoint: &str| {
        let mut tool = std::net::TcpStream::connect(&env[ready::ENV_CHANNEL]).unwrap();
        let session = &env[ready::ENV_SESSION];
        tool.write_all(
            format!(
                "{{\"channel\":\"hirsel.dev.ready.v1\",\"session\":\"{session}\",\"generation\":{generation},\"input\":\"{input}\",\"endpoint\":\"{endpoint}\"}}\n"
            )
            .as_bytes(),
        )
        .unwrap();
        tool
    };
    let mut turn_until = |s: &mut DevSession<PlaceCatalog<Served>>,
                          processes: &mut Processes<Sh>,
                          restarts: &mut Restarts| {
        eventually("an event", || {
            let events = turn(s, &plan, processes, &channel, restarts).unwrap();
            (!events.is_empty()).then_some(events)
        })
    };
    let answer = |tool: std::net::TcpStream| {
        let mut line = String::new();
        BufReader::new(tool).read_line(&mut line).unwrap();
        line
    };

    let tool = announce(&first, 1, "http://127.0.0.1:5000");
    let events = turn_until(&mut s, &mut processes, &mut restarts);
    assert_eq!(answer(tool), "ok\n");
    assert_eq!(
        events,
        [Event::Ready {
            input: input.into(),
            endpoint: "http://127.0.0.1:5000".into()
        }]
    );

    // The tool ends: its next generation starts and the dead one leaves service.
    std::fs::write(dir.path().join("die.1"), "").unwrap();
    let events = turn_until(&mut s, &mut processes, &mut restarts);
    assert!(
        matches!(&events[..], [Event::Restarted { input: i, .. }] if i == input),
        "{events:?}"
    );
    assert_eq!(s.gate.upstream(input), None);
    assert_eq!(env(2)[ready::ENV_GENERATION], "2");
    let stale = announce(&first, 1, "http://127.0.0.1:5000");
    let events = turn_until(&mut s, &mut processes, &mut restarts);
    assert_eq!(answer(stale), "refused stale tool generation\n");
    assert_eq!(events, [Event::Refused("stale tool generation".into())]);

    // A tool that keeps ending before it is ready stops the session with its cause.
    std::fs::write(dir.path().join("die.2"), "").unwrap();
    turn_until(&mut s, &mut processes, &mut restarts);
    env(3);
    std::fs::write(dir.path().join("die.3"), "").unwrap();
    let error = eventually("bounded restarts", || {
        turn(&mut s, &plan, &mut processes, &channel, &mut restarts).err()
    });
    let error = error.to_string();
    assert!(
        error.contains("fixture") && error.contains("exit status 3"),
        "{error}"
    );
    processes.stop_all();
}

/// Plans below come from a real `app.hirsel` through the checker, never from hand-built
/// facts: the checker's own row shapes (`Fact::program`, `peer`, `selector`) are what the
/// session must read correctly. Expected packages and addresses are the composition's own
/// declarations and the caller's flags.
mod evaluated;
