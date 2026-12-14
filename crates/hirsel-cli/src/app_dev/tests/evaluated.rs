use super::super::{EnvValue, Runtime, SessionPlan, attach, resolve};
use hirsel_core_driver::app::{
    Attachment, Binding, CheckedPlan, Command, Discovery, Evaluator, Protocol, Selection, discover,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

/// A foreground entry with one optional input from a program export, a headless local
/// program with no program facts at all, a development tool on that input, a route
/// tool on a published Place path, and a link to a second site the same Place publishes.
const COMPOSE: &str = r#"pub fn compose() -> app.App {
    let client = app.program("client", "apps/client")
    let worker = app.program("worker", "apps/worker")
    let daemon = app.program("daemon", "apps/daemon")
    let devtool = app.program("devtool", "tools/devtool")
    let ui = app.program("ui", "tools/ui")
    let web = app.place("web", "services/web")
    let api = app.program_endpoint(daemon, "api", app.Http)
    let site = http.site_path("demo.example", "/ui", web)
    let page = http.site("page.example", web)
    app.new("demo", [
        app.entry(client),
        app.local_program(worker),
        app.local_program(daemon),
        app.expose(api),
        app.program_input(client, "API_URL", api, false),
        app.tool(client, "API_URL", devtool),
        app.local(web),
        http.publish(site),
        app.route_tool(site, ui),
        http.publish(page),
        app.optional(client, "PAGE_URL", page),
    ])
}
"#;

fn evaluator() -> Evaluator {
    static STORE: OnceLock<tempfile::TempDir> = OnceLock::new();
    let store = STORE.get_or_init(|| tempfile::tempdir().unwrap());
    let compiler = hirsel_core_ids::CompilerIdentity::new(hirsel_core_ids::ContentHash::of_parts(
        "hirsel.app.dev.test.v1",
        [b"dev".as_slice()],
    ));
    Evaluator::new(compiler, store.path()).unwrap()
}

fn workspace() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let members = [
        ("apps/client", r#"Env(["API_URL", "PAGE_URL"])"#, "env: Env"),
        ("apps/worker", "", ""),
        ("apps/daemon", "", ""),
        ("tools/devtool", "", ""),
        ("tools/ui", "", ""),
        ("services/web", "", ""),
    ];
    let write = |file: &str, text: &str| {
        let path = root.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let names = members.iter().map(|m| m.0).collect::<Vec<_>>();
    write(
        "hirsel.hcfg",
        &format!("pkg_v1.Workspace(members: {names:?})"),
    );
    for (i, (path, grants, params)) in members.iter().enumerate() {
        write(
            &format!("{path}/hirsel.hcfg"),
            &format!(
                r#"pkg_v1.Package(name: "local/m{i}", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [], program: Some(Program(grants: Some([{grants}]))))"#
            ),
        );
        write(
            &format!("{path}/main.hirsel"),
            &format!("pub fn main({params}) -> Result[(), ()] {{ Ok(()) }}\n"),
        );
    }
    write("app.hirsel", COMPOSE);
    root
}

fn checked(root: &Path, selection: Selection) -> CheckedPlan {
    let Discovery::Composition(capture) = discover(root, Path::new(".")).unwrap() else {
        panic!("expected a composition")
    };
    evaluator().check(&capture, &selection).unwrap()
}

fn dev(attached: Vec<Attachment>, disconnected: bool) -> Selection {
    Selection {
        command: Command::Dev,
        members: ["client", "worker", "web"].map(String::from).to_vec(),
        attached,
        disconnected,
        offline: false,
    }
}

fn session(plan: &CheckedPlan) -> SessionPlan {
    SessionPlan::from_checked(plan, &BTreeSet::new()).unwrap()
}

fn client_input(s: &SessionPlan) -> EnvValue {
    let client = s.members.iter().find(|m| m.key == "client").unwrap();
    let (_, value) = client.env.iter().find(|(n, _)| n == "API_URL").unwrap();
    value.clone()
}

/// Bug: a program member or tool resolved by `Fact::program` or by the consumer's key
/// names no package (a plain entry, a headless local program and every tool), or the
/// consumer's package instead of the tool's.
#[test]
fn every_program_and_tool_builds_from_the_package_its_declaration_names() {
    let root = workspace();
    let s = session(&checked(root.path(), dev(Vec::new(), false)));
    let programs: BTreeMap<_, _> = s
        .members
        .iter()
        .filter(|m| m.runtime == Runtime::Program)
        .map(|m| (m.key.as_str(), m.package.as_str()))
        .collect();
    assert_eq!(
        programs,
        BTreeMap::from([
            ("client", "apps/client"),
            ("daemon", "apps/daemon"),
            ("worker", "apps/worker"),
        ])
    );
    let tools: BTreeMap<_, _> = s
        .tools
        .iter()
        .map(|t| (t.input.as_str(), (t.tool.as_str(), t.package.as_str())))
        .collect();
    assert_eq!(
        tools,
        BTreeMap::from([
            ("input:client/API_URL", ("devtool", "tools/devtool")),
            ("route:demo.example/ui", ("ui", "tools/ui")),
        ])
    );
}

/// Bug: with no `--member`, the session serves the entry and its providers but never
/// starts the headless local program the App declares beside them.
#[test]
fn default_dev_starts_the_headless_local_program() {
    let root = workspace();
    let plan = checked(
        root.path(),
        Selection {
            command: Command::Dev,
            ..Selection::default()
        },
    );
    let s = session(&plan);
    let worker = s.members.iter().find(|m| m.key == "worker").unwrap();
    assert_eq!(worker.runtime, Runtime::Program);
    let calls = std::cell::RefCell::new(super::Calls::default());
    let (_, fg, host) = super::run(&super::Fresh, &plan, &calls, &[]).unwrap();
    assert_eq!(fg.unwrap().key, "client");
    assert!(host.spawned.iter().any(|l| l.key == "worker"));
}

/// Bug: `--attach` validates but the consumer receives an empty address, or the
/// attached input's provider and tool still start under the session.
#[test]
fn an_attached_input_delivers_the_callers_address_and_starts_no_provider_or_tool() {
    let root = workspace();
    let (attachment, address) = attach::attachment("client/API_URL=http://127.0.0.1:7000").unwrap();
    assert_eq!(attachment.protocol, Protocol::Http);
    let mut plan = checked(root.path(), dev(vec![attachment], false));
    attach::deliver(
        &mut plan,
        &BTreeMap::from([(("client".into(), "API_URL".into()), address)]),
    );
    let s = session(&plan);
    assert!(s.members.iter().all(|m| m.key != "daemon"));
    assert!(s.tools.iter().all(|t| t.tool != "devtool"));
    let EnvValue::Endpoint(e) = client_input(&s) else {
        panic!("the attached input is delivered")
    };
    assert_eq!(e.source, Binding::External);
    assert_eq!(
        resolve(&BTreeMap::new(), "client", &e).unwrap().as_deref(),
        Some("http://127.0.0.1:7000")
    );
}

/// Bug: `--disconnected` still starts the local provider and its tools, or binds the
/// optional input to it.
#[test]
fn disconnected_dev_starts_no_provider_or_tool_and_clears_the_optional_input() {
    let root = workspace();
    let s = session(&checked(root.path(), dev(Vec::new(), true)));
    assert!(s.disconnected);
    assert!(s.members.iter().all(|m| m.key != "daemon"));
    assert!(s.tools.iter().all(|t| t.tool != "devtool"));
    assert_eq!(client_input(&s), EnvValue::Clear);
}

#[test]
fn attach_values_name_one_input_and_a_scheme_for_its_protocol() {
    let (a, delivered) = attach::attachment("client/RPC=tcp://127.0.0.1:9").unwrap();
    assert_eq!((a.key.as_str(), a.slot.as_str()), ("client", "RPC"));
    assert_eq!(
        (a.protocol, delivered.as_str()),
        (Protocol::Stream, "127.0.0.1:9")
    );
    let (a, delivered) = attach::attachment("c/S=udp://[::1]:9").unwrap();
    assert_eq!(
        (a.protocol, delivered.as_str()),
        (Protocol::Datagram, "[::1]:9")
    );
    for bad in [
        "client=http://127.0.0.1:1",
        "client/=http://127.0.0.1:1",
        "client/S",
        "client/S=127.0.0.1:1",
        "client/S=ws://127.0.0.1:1",
        "client/S=http://127.0.0.1:1/path",
    ] {
        assert!(attach::attachment(bad).is_err(), "{bad}");
    }
}

/// Bug: an `app.optional`/`app.require` link to a site a dev Place publishes is dropped
/// from the consumer's Env, or names a listener the Place never serves on. The oracle is
/// the listener the Catalog handed the Place: the consumer receives its origin and
/// connects to it.
#[test]
fn a_site_link_delivers_the_origin_of_the_listener_its_place_serves() {
    use super::super::{Options, PlaceCatalog, Processes, ReadyChannel, Reservations, start};
    let root = workspace();
    let plan = checked(root.path(), dev(Vec::new(), false));
    let shared = Reservations::default();
    let idle = ["worker", "daemon", "devtool", "ui"].map(|k| (k.to_owned(), "sleep 30".into()));
    let mut processes = Processes::new(super::Sh(idle.into()), shared.clone());
    let channel = ReadyChannel::bind().unwrap();
    let (s, fg) = start(
        &super::Fresh,
        &plan,
        &mut |_, _| Ok([0; 32]),
        &mut processes,
        PlaceCatalog::new(super::Served::default(), shared),
        Options {
            mode: (),
            receipts: BTreeSet::new(),
        },
        channel.address().unwrap(),
    )
    .unwrap();
    let (served, _) = &s.catalog.places.0["web"];
    let delivered = super::reserved(&fg.unwrap())
        .into_iter()
        .find(|(n, _)| n == "PAGE_URL")
        .and_then(|(_, v)| v);
    assert_eq!(delivered, Some(format!("http://{served}")));
    std::net::TcpStream::connect(served).unwrap();
    processes.stop_all();
}
